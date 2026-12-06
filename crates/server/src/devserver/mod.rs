//! Dev-server control API. This is how an agent (or you, from a second
//! terminal) drives and inspects a running society without touching the window.
//!
//! Bound to `127.0.0.1` only. Read-only endpoints are safe to poll; the
//! mutating ones are explicit and each one returns the resulting state hash so
//! a caller can tell a no-op from a real change.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::header::CONTENT_TYPE;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use society_sim::{turn, Event, World};

mod evidence;
mod interventions;

use evidence::{diagnostics_tail, log_tail, verify_replay};
use interventions::inject;

pub const DEFAULT_PORT: u16 = 8100;

#[derive(Clone, Debug)]
pub struct AppState {
    pub world: Arc<tokio::sync::Mutex<World>>,
    /// In-memory observer cache generation, including same-turn mutations.
    pub observer_revision: Arc<std::sync::atomic::AtomicU64>,
    pub run: Arc<tokio::sync::Mutex<crate::TurnLog>>,
    /// Where this village lives on disk. The only path the server knows.
    pub save_path: std::path::PathBuf,
    pub save_writer: Arc<std::sync::Mutex<crate::persistence::SaveWriter>>,
    pub telemetry: Arc<crate::telemetry::Telemetry>,
    /// The last save failure, if any. Kept in memory for `/health`: the
    /// durable half of a save error lives in the audit log.
    pub save_error: Arc<tokio::sync::Mutex<Option<String>>>,
}

/// The pre-step marker shared by synchronous engine work and its durable commit.
#[derive(Debug)]
pub struct StartedStep {
    time: std::time::Instant,
    anchor: Option<society_sim::save_delta::SaveAnchor>,
}

type AuditRow = (&'static str, u64, Value);

/// A final step can share the response's audit append. If the request is
/// cancelled before it reaches that boundary, retain the committed step
/// under its original operation ID without marking the request finished.
struct PendingTurnAudit<'a> {
    state: &'a AppState,
    row: Option<AuditRow>,
    context: crate::telemetry::Context,
    started: TurnRequestStarted,
}

impl PendingTurnAudit<'_> {
    fn finish(mut self, committed: usize, telemetry: &Value) -> bool {
        let completed = self.row.take().expect("one completion for the final turn");
        let summary = (
            "turns",
            completed.1,
            json!({"committed": committed, "telemetry": telemetry}),
        );
        let finished = (
            "request_finished",
            0,
            request_finished_detail("turn", StatusCode::OK, self.started.0),
        );
        let result = crate::diagnostics::append_audit_batch(
            &self.state.save_path,
            [completed, summary, finished],
            &self.context,
        );
        self.state.telemetry.outcome("audit", &result);
        result.is_ok()
    }
}

impl Drop for PendingTurnAudit<'_> {
    fn drop(&mut self) {
        if let Some((action, turn, detail)) = self.row.take() {
            self.state.telemetry.outcome(
                "audit",
                &crate::diagnostics::append_audit_context(
                    &self.state.save_path,
                    action,
                    turn,
                    detail,
                    std::mem::take(&mut self.context),
                ),
            );
        }
    }
}

impl AppState {
    /// Persist after a mutation. A failed save is reported: the caller's
    /// response says the world did not reach disk.
    ///
    /// # Errors
    ///
    /// Returns a `SaveError` if the world fails validation or cannot be written.
    pub fn save(&self, world: &World) -> Result<(), crate::persistence::SaveError> {
        self.observer_revision
            .fetch_add(1, std::sync::atomic::Ordering::Release);
        self.save_writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .checkpoint(world, &self.save_path)
    }

    /// Append turn records, keeping the in-memory log bounded.
    pub async fn record(&self, recs: impl IntoIterator<Item = turn::TurnRecord>) {
        self.record_shared(recs.into_iter().map(Arc::new)).await;
    }

    async fn record_shared(&self, recs: impl IntoIterator<Item = Arc<turn::TurnRecord>>) {
        crate::retain_turns(&mut *self.run.lock().await, recs);
        self.observer_revision
            .fetch_add(1, std::sync::atomic::Ordering::Release);
    }

    /// The last save failure, if any, for `/health`.
    pub async fn last_save_error(&self) -> Option<String> {
        self.save_error.lock().await.clone()
    }

    async fn note_save_error(&self, err: Option<String>) {
        *self.save_error.lock().await = err;
    }

    /// Persist and remember the outcome for `/health`.
    ///
    /// A failure is also audited durably; the caller's response still
    /// carries the error.
    ///
    /// # Errors
    ///
    /// Returns the `SaveError` when the world cannot be written.
    pub async fn save_and_track(&self, world: &World) -> Result<(), crate::persistence::SaveError> {
        let started = std::time::Instant::now();
        self.track_save(world, started, self.save(world)).await
    }

    async fn track_save(
        &self,
        world: &World,
        started: std::time::Instant,
        result: Result<(), crate::persistence::SaveError>,
    ) -> Result<(), crate::persistence::SaveError> {
        match result {
            Ok(()) => {
                let recovered = self.last_save_error().await.is_some();
                self.note_save_error(None).await;
                self.audit_saved(world, started, Some(recovered));
                Ok(())
            },
            Err(e) => {
                let msg = e.to_string();
                self.note_save_error(Some(msg)).await;
                self.audit_save_error(world, started, &e);
                Err(e)
            },
        }
    }

    /// Durable half of a successful save, shared by the async API path and the
    /// native observer so a recovery always has a matching failure row.
    fn audit_saved(&self, world: &World, started: std::time::Instant, recovered: Option<bool>) {
        self.audit(
            "state_saved",
            world.turn,
            json!({"recovered": recovered, "save_us": started.elapsed().as_micros(),
                "state": crate::village_digest(world), "event_count": world.events.len(),
                "halted": world.halted.is_some()}),
        );
    }

    /// Durable half of a failed save: the failing stage, never the OS text.
    fn audit_save_error(
        &self,
        world: &World,
        started: std::time::Instant,
        error: &crate::persistence::SaveError,
    ) {
        self.audit(
            "save_error",
            world.turn,
            json!({"stage": save_stage(error), "state": crate::village_digest(world),
                "event_count": world.events.len(), "save_us": started.elapsed().as_micros()}),
        );
    }

    /// Durably journal committed turns: fsynced JSONL next to the save, so
    /// history survives restarts and outlives the in-memory cap.
    ///
    /// Failures are reported to the caller.
    ///
    /// # Errors
    ///
    /// Returns a string when the journal cannot be appended to.
    pub fn journal(&self, seed: u64, recs: &[turn::TurnRecord]) -> Result<(), String> {
        let mut failure: Option<String> = None;
        for r in recs {
            if let Err(error) = crate::diagnostics::append_turn_context(
                &self.save_path,
                seed,
                r,
                &crate::diagnostics::build_version(),
                crate::persistence::SAVE_VERSION,
                self.telemetry.context(),
            ) {
                self.telemetry.outcome("journal", &Err(error.clone()));
                failure.get_or_insert(error);
            }
        }
        failure.map_or(Ok(()), Err)
    }

    /// Durably audit one observer/shell event. The audit must never break a
    /// mutation, so it is best-effort: failures return as strings for the
    /// response body rather than failing the call.
    pub fn audit(&self, action: &str, turn: u64, detail: Value) {
        self.telemetry.outcome(
            "audit",
            &crate::diagnostics::append_audit_context(
                &self.save_path,
                action,
                turn,
                detail,
                self.audit_context(),
            ),
        );
    }

    fn audit_context(&self) -> crate::telemetry::Context {
        let mut context = self.telemetry.context();
        context
            .operation_id
            .get_or_insert_with(crate::telemetry::operation_id);
        context
    }

    fn audit_pair(&self, rows: [AuditRow; 2]) {
        self.telemetry.outcome(
            "audit",
            &crate::diagnostics::append_audit_batch(&self.save_path, rows, &self.audit_context()),
        );
    }
    /// Native observers already hold the world lock; persist without awaiting
    /// another lock. Prose remains only in the existing save, never audit detail.
    #[must_use]
    pub fn save_observer(&self, world: &World, action: &str, kind: &str) -> bool {
        let started = std::time::Instant::now();
        let outcome = self.save(world);
        // The latch is a tokio mutex shared with `/health`, and this runs on the
        // UI thread under the world lock, so only `try_lock` is safe here. When
        // it is momentarily held the latch keeps its previous value and the
        // recovery is recorded as unknown instead of as a false negative.
        let recovered = self.save_error.try_lock().map_or(None, |mut slot| {
            let recovered = slot.is_some();
            *slot = outcome.as_ref().err().map(ToString::to_string);
            Some(recovered)
        });
        if let Err(e) = &outcome {
            self.audit_save_error(world, started, e);
        } else {
            self.audit_saved(world, started, recovered);
        }
        self.audit(
            action,
            world.turn,
            json!({"kind": kind, "saved": outcome.is_ok(),
            "state": crate::village_digest(world), "event_count": world.events.len()}),
        );
        outcome.is_ok()
    }

    /// Mark the pre-state before synchronous engine work, including failed steps.
    #[must_use]
    pub fn start_step(&self, world: &World, source: &str) -> StartedStep {
        self.start_step_after_lock(world, source, None)
    }

    fn start_step_after_lock(
        &self,
        world: &World,
        source: &str,
        lock_wait: Option<Value>,
    ) -> StartedStep {
        let started = std::time::Instant::now();
        let detail = json!({"source": source, "state": crate::village_digest(world), "event_count": world.events.len()});
        if let Some(wait) = lock_wait {
            self.audit_pair([
                ("world_lock_acquired", world.turn, wait),
                ("turn_started", world.turn, detail),
            ]);
        } else {
            self.audit("turn_started", world.turn, detail);
        }
        let anchor = self
            .save_writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .capture(world);
        StartedStep {
            time: started,
            anchor,
        }
    }

    /// Save and journal each completed step while the caller still owns the
    /// world lock. Journal failure cannot undo a committed turn or fail gameplay.
    /// The two files are independent: neither implies the other succeeded.
    ///
    /// # Errors
    /// Returns the save failure after attempting both evidence sinks.
    pub async fn commit_turn(
        &self,
        world: &World,
        rec: &turn::TurnRecord,
        source: &str,
        started: StartedStep,
    ) -> Result<(), crate::persistence::SaveError> {
        let (save, (action, turn, detail)) =
            self.commit_turn_evidence(world, rec, source, started).await;
        self.audit(action, turn, detail);
        save
    }

    async fn commit_turn_evidence(
        &self,
        world: &World,
        rec: &turn::TurnRecord,
        source: &str,
        started: StartedStep,
    ) -> (Result<(), crate::persistence::SaveError>, AuditRow) {
        self.observer_revision
            .fetch_add(1, std::sync::atomic::Ordering::Release);
        let save_started = std::time::Instant::now();
        let result = self
            .save_writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .turn(world, &self.save_path, started.anchor.as_ref());
        let save = self.track_save(world, save_started, result).await;
        let journal = self.journal(world.seed, std::slice::from_ref(rec));
        // The row's `turn` is the world state turn after the step; `record_turn`
        // names the committed turn, and the runbook joins on that field.
        let detail = json!({"source": source, "record_turn": rec.turn,
            "saved": save.is_ok(), "journaled": journal.is_ok(), "elapsed_us": started.time.elapsed().as_micros(),
            "state": crate::village_digest(world), "summary": rec.summary, "event_count": world.events.len()});
        (save, ("turn_completed", world.turn, detail))
    }
}

/// The failing stage of a save, as a bounded audit category.
const fn save_stage(error: &crate::persistence::SaveError) -> &'static str {
    match error {
        crate::persistence::SaveError::Io { action, .. } => action,
        crate::persistence::SaveError::Corrupt { .. } => "corrupt",
        crate::persistence::SaveError::Version { .. } => "version",
        crate::persistence::SaveError::Unwritable { .. } => "validation",
    }
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/state", get(state_snapshot))
        .route("/social", get(social_snapshot))
        .route("/agent/{name}", get(agent_detail))
        .route("/places/{id}", get(place_detail))
        .route("/wards", get(ward_list))
        .route("/wards/{id}", get(ward_detail))
        .route("/residents/{id}", get(resident_detail))
        .route("/events", get(events))
        .route("/log", get(log_tail))
        .route("/diagnostics", get(diagnostics_tail))
        .route("/verify", get(verify_replay))
        .route("/turn", post(run_turns))
        .route("/reset", post(reset))
        .route("/inject", post(inject))
        .route("/halt", post(halt))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            observe_request,
        ))
        .with_state(state)
}

/// Bounded route categories for the audit. Known routes keep their own name so
/// the 404 of a missing villager or place is not confused with an unknown
/// endpoint; the raw path is never retained.
fn route_category(path: &str) -> &'static str {
    match path {
        "/turn" => "turn",
        "/reset" => "reset",
        "/inject" => "inject",
        "/halt" => "halt",
        "/health" | "/log" | "/diagnostics" | "/verify" | "/state" | "/events" | "/social" => {
            "read"
        },
        _ if path.starts_with("/agent/") => "agent",
        _ if path.starts_with("/places/") => "place",
        _ => "other",
    }
}

#[derive(Clone)]
struct TurnRequestAudit {
    turn: u64,
    detail: Value,
}

#[derive(Clone, Copy)]
struct TurnRequestStarted(std::time::Instant);

#[derive(Clone)]
struct TurnRequestAudited;

fn request_finished_detail(path: &str, status: StatusCode, started: std::time::Instant) -> Value {
    json!({"route": path, "status": status.as_u16(), "elapsed_us": started.elapsed().as_micros()})
}

/// Retain mutations and errors; reads are deliberately unsampled only on error.
async fn observe_request(
    State(s): State<AppState>,
    mut request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let id = crate::telemetry::operation_id();
    let path = route_category(request.uri().path());
    let mutation = request.method() != axum::http::Method::GET;
    let started = std::time::Instant::now();
    if path == "turn" && request.method() == axum::http::Method::POST {
        request.extensions_mut().insert(TurnRequestStarted(started));
    }
    crate::telemetry::OPERATION
        .scope(id.clone(), async {
            if mutation {
                s.audit("request_started", 0, json!({"route": path}));
            }
            let mut response = next.run(request).await;
            let status = response.status();
            let audited = response
                .extensions_mut()
                .remove::<TurnRequestAudited>()
                .is_some();
            if !audited && (mutation || status.is_client_error() || status.is_server_error()) {
                let detail = request_finished_detail(path, status, started);
                if let Some(summary) = response.extensions_mut().remove::<TurnRequestAudit>() {
                    s.audit_pair([
                        ("turns", summary.turn, summary.detail),
                        ("request_finished", 0, detail),
                    ]);
                } else {
                    s.audit("request_finished", 0, detail);
                }
            }
            if let Ok(value) = id.parse() {
                response
                    .headers_mut()
                    .insert("x-society-operation-id", value);
            }
            response
        })
        .await
}

// A queued observer request should neither occupy a runtime worker during a
// scan nor allocate another blocking thread while the preceding scan runs.
static DIAGNOSTIC_SCAN: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

async fn scan_diagnostics<T: Send + 'static>(scan: impl FnOnce() -> T + Send + 'static) -> T {
    let permit = DIAGNOSTIC_SCAN
        .acquire()
        .await
        .expect("scan gate stays open");
    tokio::task::spawn_blocking(move || {
        // A disconnected client must not admit another scan early.
        let _permit = permit;
        scan()
    })
    .await
    .expect("diagnostic scan task completes")
}

/// Nothing here is a simulation fact; it reports that the server answers. The
/// cap and the save path are static configuration, so this is where an
/// observer tells "growth is slow" from "growth is blocked". The engine is
/// code in the process: there is no external dependency to probe, so `ok`
/// means the router is answering and nothing else.
async fn health(State(s): State<AppState>) -> impl IntoResponse {
    let world = s.world.lock().await;
    let halted = world.halted.clone();
    let turn = world.turn;
    let population = world.population();
    let completed_buildings = world.completed_buildings();
    drop(world);
    let save_path = s.save_path.clone();
    let (depth, journal_bytes) = scan_diagnostics(move || {
        crate::diagnostics::journal_growth_with_bytes(
            &save_path,
            crate::diagnostics::MAX_QUERY_ENTRIES,
        )
    })
    .await;
    let journal_oldest = depth.oldest_turn;
    let journal_turns = depth.turns;
    Json(json!({
        "ok": halted.is_none(),
        "engine": "code",
        "halted": halted,
        "population_cap": society_sim::POPULATION_CAP,
        "core_population_cap": society_sim::POPULATION_CAP,
        "population": population,
        "completed_buildings": completed_buildings,
        "birth_cost": society_sim::BIRTH_COST,
        "build": crate::diagnostics::build_version(),
        "telemetry": s.telemetry.status(),
        "retention": {"segments": crate::diagnostics::RETAINED_SEGMENTS + 1, "journal_segment_bytes": crate::diagnostics::JOURNAL_ROTATE_BYTES, "audit_segment_bytes": crate::diagnostics::AUDIT_ROTATE_BYTES, "age_guarantee": false},
        "save_version": crate::persistence::SAVE_VERSION,
        "journal_version": crate::diagnostics::JOURNAL_VERSION,
        "save_path": s.save_path.display().to_string(),
        "log_cap": crate::TURN_LOG_CAP,
        // The reader caps at MAX_QUERY_ENTRIES, so a capped window reports the
        // oldest turn it kept; `journal_depth_limited` says the store is older.
        "journal_window_oldest_turn": journal_oldest,
        "journal_turns": journal_turns,
        "journal_bytes": journal_bytes,
        "journal_depth_limited": depth.truncated,
        "journal_quality": {"corrupt_lines": depth.corrupt_lines, "read_errors": depth.read_errors, "head_missing": depth.head_missing, "files_read": depth.files_read},
        "last_save_error": s.last_save_error().await,
        "turn": turn,
    }))
}

#[derive(Deserialize)]
struct WardPage {
    offset: Option<usize>,
    limit: Option<usize>,
}

async fn ward_list(State(s): State<AppState>, Query(q): Query<WardPage>) -> Json<Value> {
    let w = s.world.lock().await;
    let wards = w.town.wards();
    let offset = q.offset.unwrap_or(0).min(wards.len());
    let limit = q.limit.unwrap_or(100).clamp(1, 200);
    let end = (offset + limit).min(wards.len());
    let page: Vec<_> = wards[offset..end]
        .iter()
        .map(society_sim::Ward::summary)
        .collect();
    let total = wards.len();
    drop(w);
    Json(json!({ "total": total, "next_offset": (end < total).then_some(end), "wards": page }))
}

async fn ward_detail(
    State(s): State<AppState>,
    Path(id): Path<usize>,
) -> (StatusCode, Json<Value>) {
    let w = s.world.lock().await;
    let Some(ward) = id
        .checked_sub(1)
        .and_then(|index| w.town.wards().get(index))
    else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error": "unknown ward", "ward": id})),
        );
    };
    (
        StatusCode::OK,
        Json(json!({"ward": ward.summary(), "buildings": ward.buildings})),
    )
}

async fn resident_detail(
    State(s): State<AppState>,
    Path(id): Path<u64>,
) -> (StatusCode, Json<Value>) {
    let w = s.world.lock().await;
    w.town.resident(id).map_or_else(
        || {
            (
                StatusCode::NOT_FOUND,
                Json(json!({"error": "no living resident with this id", "resident": id})),
            )
        },
        |resident| (StatusCode::OK, Json(json!(resident))),
    )
}

async fn state_snapshot(State(s): State<AppState>) -> Response {
    let w = s.world.lock().await;
    json_response(crate::observer::encode(&w))
}

#[allow(
    clippy::significant_drop_tightening,
    reason = "the world lock is held for the whole request on purpose"
)]
async fn social_snapshot(State(s): State<AppState>) -> Response {
    let w = s.world.lock().await;
    let bytes =
        serde_json::to_vec(&crate::observer::social_fabric(&w)).expect("the social serialises");
    json_response(bytes)
}

/// The bytes of a payload, as a JSON response.
///
/// The payload is written straight to the bytes by
/// [`crate::observer::encode`], so the response never holds a second copy of
/// the village.
fn json_response(bytes: Vec<u8>) -> Response {
    Response::builder()
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(bytes))
        .expect("the response builds")
}

#[allow(
    clippy::significant_drop_tightening,
    reason = "the world lock is held for the whole request on purpose"
)]
async fn place_detail(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    let w = s.world.lock().await;
    let Some((place, st)) = w
        .places
        .iter()
        .find(|(p, _)| p.id().eq_ignore_ascii_case(&id))
    else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error": "unknown place", "place": id})),
        )
            .into_response();
    };
    let view = crate::observer::place_view(
        st,
        *place,
        w.living()
            .filter(|a| a.place == *place)
            .map(crate::observer::AgentView::living)
            .collect(),
        crate::observer::recent_place_dialogue(&w, *place, 10),
        w.buildings.at(*place),
    );
    let bytes = serde_json::to_vec(&view).expect("the place serializes");
    json_response(bytes)
}

#[allow(
    clippy::significant_drop_tightening,
    reason = "the world lock is held for the whole request on purpose"
)]
async fn agent_detail(State(s): State<AppState>, Path(name): Path<String>) -> Response {
    let w = s.world.lock().await;
    let Some(a) = w.agent(&name) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error": "unknown villager", "name": name})),
        )
            .into_response();
    };
    // The policy's decision factors for this villager's last recorded turn:
    // what the inspector's factors panel shows, and the observable answer to
    // "why did she do that".
    let run = s.run.lock().await;
    let extra = [(
        "factors",
        find_factors(run.iter().rev().map(Arc::as_ref), &a.name),
    )];
    let bytes = serde_json::to_vec(&crate::observer::AgentView::complete(a).with_extra(&extra))
        .expect("the agent serializes");
    json_response(bytes)
}

/// The recorded term contributions from the villager's last turn, or `null`
/// when she has not spoken a decision into the retained log yet.
#[must_use]
pub fn last_factors(run: &[turn::TurnRecord], name: &str) -> Value {
    find_factors(run.iter().rev(), name)
}

fn find_factors<'a>(
    mut newest_first: impl Iterator<Item = &'a turn::TurnRecord>,
    name: &str,
) -> Value {
    newest_first
        .find_map(|r| r.agents.iter().find(|at| at.name == name))
        .map_or(Value::Null, |at| json!(at.factors))
}

#[derive(Deserialize)]
struct EventQuery {
    since: Option<usize>,
    limit: Option<usize>,
}

#[derive(serde::Serialize)]
struct EventPage<'a> {
    total: usize,
    since: usize,
    events: EventPageRows<'a>,
}

struct EventPageRows<'a> {
    history: &'a society_sim::EventHistory,
    range: std::ops::Range<usize>,
}

impl Serialize for EventPageRows<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // Preserve the numeric representation of the previous JSON Value
        // response without retaining all those values in memory together.
        serializer.collect_seq(
            self.history
                .range(self.range.clone())
                .map(|event| serde_json::to_value(event).expect("an event serializes")),
        )
    }
}

#[allow(
    clippy::significant_drop_tightening,
    reason = "the world lock is held for the whole request on purpose"
)]
async fn events(State(s): State<AppState>, Query(q): Query<EventQuery>) -> Response {
    let w = s.world.lock().await;
    let total = w.events.len();
    let since = q.since.unwrap_or(0).min(total);
    let limit = q.limit.unwrap_or(200);
    let page = EventPage {
        total,
        since,
        events: EventPageRows {
            history: &w.events,
            range: since..since.saturating_add(limit).min(total),
        },
    };
    json_response(serde_json::to_vec(&page).expect("the event page serializes"))
}

#[derive(Deserialize)]
struct TurnRequest {
    turns: Option<usize>,
}

#[derive(Serialize)]
struct TurnReply<'a> {
    turns: usize,
    turn: u64,
    saved: bool,
    telemetry: &'a Value,
    #[serde(serialize_with = "serialize_turn_records")]
    records: &'a [Arc<turn::TurnRecord>],
}

impl<'a> TurnReply<'a> {
    const fn new(records: &'a [Arc<turn::TurnRecord>], turn: u64, telemetry: &'a Value) -> Self {
        Self {
            turns: records.len(),
            turn,
            saved: !records.is_empty(),
            telemetry,
            records,
        }
    }
}

fn serialize_turn_records<S: serde::Serializer>(
    records: &[Arc<turn::TurnRecord>],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    JsonRows(records.iter().map(Arc::as_ref)).serialize(serializer)
}

struct JsonRows<I>(I);

impl<I: Clone + Iterator> Serialize for JsonRows<I>
where
    I::Item: Serialize,
{
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.clone())
    }
}

fn record_response_bytes(reply: &impl Serialize) -> Vec<u8> {
    struct RecordFormatter;

    impl serde_json::ser::Formatter for RecordFormatter {
        fn write_f32<W: std::io::Write + ?Sized>(
            &mut self,
            writer: &mut W,
            value: f32,
        ) -> std::io::Result<()> {
            // Existing responses widened f32 through serde_json::Value.
            self.write_f64(writer, f64::from(value))
        }
    }

    let mut bytes = Vec::with_capacity(128);
    let mut serializer = serde_json::Serializer::with_formatter(&mut bytes, RecordFormatter);
    reply
        .serialize(&mut serializer)
        .expect("the record reply serializes");
    bytes
}

#[allow(
    clippy::significant_drop_tightening,
    reason = "the world lock is held for the whole request on purpose"
)]
async fn run_turns(
    State(s): State<AppState>,
    request: Option<Extension<TurnRequestStarted>>,
    Json(req): Json<TurnRequest>,
) -> Response {
    let request = request.map(|Extension(started)| started);
    let n = req.turns.unwrap_or(1).min(200);
    let waiting = std::time::Instant::now();
    let mut world = s.world.lock().await;
    let mut lock_audit = Some(json!({"wait_us": waiting.elapsed().as_micros()}));
    if n == 0 || world.halted.is_some() {
        if let Some(detail) = lock_audit.take() {
            s.audit("world_lock_acquired", world.turn, detail);
        }
    }
    if let Some(reason) = &world.halted {
        return (
            StatusCode::CONFLICT,
            Json(json!({ "error": "halted", "reason": reason })),
        )
            .into_response();
    }
    // The engine is synchronous, in-process code, so a turn either completes
    // or reports its error. There is no hung daemon to fence with a budget.
    let mut records = Vec::new();
    let mut error = None;
    let mut final_audit = None;
    for index in 0..n {
        let started = s.start_step_after_lock(&world, "api", lock_audit.take());
        match turn::step(&mut world) {
            Ok(rec) => {
                // The turn function is pure, so the shell owns the save and the
                // journal. Per turn, the way the engine always did it: an
                // unwritten world is a reset waiting to happen.
                let (save, row) = s.commit_turn_evidence(&world, &rec, "api", started).await;
                let record_turn = rec.turn;
                records.push(Arc::new(rec));
                if let (true, Some(started)) = (save.is_ok() && index + 1 == n, request) {
                    final_audit = Some(PendingTurnAudit {
                        state: &s,
                        row: Some(row),
                        context: s.audit_context(),
                        started,
                    });
                } else {
                    let (action, turn, detail) = row;
                    s.audit(action, turn, detail);
                }
                if let Err(e) = save {
                    error = Some(format!("turn {record_turn} committed but not saved: {e}"));
                    break;
                }
            },
            Err(reason) => {
                s.audit("turn_failed", world.turn, json!({"source": "api", "halted": world.halted.is_some(), "elapsed_us": started.time.elapsed().as_micros()}));
                error = Some(reason);
                break;
            },
        }
    }
    let committed = records.len();
    let world_turn = world.turn;
    let mut telemetry = s.telemetry.status();
    if !records.is_empty() {
        s.record_shared(records.iter().cloned()).await;
    }
    let batched = final_audit.is_some();
    if let Some(audit) = final_audit {
        // Hold the world lock through the completion batch so the next
        // mutation cannot record its commit ahead of this turn's evidence.
        if !audit.finish(committed, &telemetry) {
            telemetry = s.telemetry.status();
        }
    }
    drop(world);
    if let Some(reason) = error {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({
                "error": reason,
                "committed": committed,
                "telemetry": telemetry,
                "turn": world_turn,
            })),
        )
            .into_response();
    }
    let reply = TurnReply::new(&records, world_turn, &telemetry);
    let mut response = json_response(record_response_bytes(&reply));
    if batched {
        response.extensions_mut().insert(TurnRequestAudited);
    } else {
        // A successful zero-turn request has a summary without a completion.
        response.extensions_mut().insert(TurnRequestAudit {
            turn: world_turn,
            detail: json!({"committed": committed, "telemetry": telemetry}),
        });
    }
    response
}

#[derive(Deserialize)]
struct ResetRequest {
    seed: Option<u64>,
}

#[allow(
    clippy::significant_drop_tightening,
    reason = "the world lock is held for the whole request on purpose"
)]
async fn reset(
    State(s): State<AppState>,
    Json(req): Json<ResetRequest>,
) -> (StatusCode, Json<Value>) {
    let mut world = s.world.lock().await;
    // The API and the flag mean the same thing by "reset": the world and its
    // save go together, so a restart cannot resurrect what was discarded.
    let cleared = match crate::persistence::clear(&s.save_path) {
        Ok(c) => c,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": e.to_string() })),
            )
        },
    };
    s.save_writer
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .reset();
    s.telemetry.reset(&s.save_path);
    *world = World::founding(req.seed.unwrap_or(7));
    crate::persistence::mark_reset(&mut world, "the observer reset the village");
    let world_turn = world.turn;
    let seed = world.seed;
    let saved = s.save_and_track(&world).await;
    s.run.lock().await.clear();
    s.audit(
        "reset",
        world_turn,
        json!({"seed": seed, "save_cleared": cleared, "saved": saved.is_ok()}),
    );
    let ok = saved.is_ok();
    let body = json!({
        "ok": ok,
        "seed": seed,
        "save_cleared": cleared,
        "saved": ok,
        "save_error": saved.err().map(|e| e.to_string()),
    });
    let status = if ok {
        StatusCode::OK
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    };
    (status, Json(body))
}

#[allow(
    clippy::significant_drop_tightening,
    reason = "the world lock is held for the whole request on purpose"
)]
async fn halt(State(s): State<AppState>, Json(req): Json<Value>) -> (StatusCode, Json<Value>) {
    let reason = req
        .get("reason")
        .and_then(|r| r.as_str())
        .unwrap_or("halted by observer")
        .to_owned();
    let mut w = s.world.lock().await;
    w.halt(&reason);
    let halted = w.halted.clone();
    let world_turn = w.turn;
    match s.save_and_track(&w).await {
        Ok(()) => {
            s.audit("halt", world_turn, json!({"observer_requested": true}));
            (
                StatusCode::OK,
                Json(json!({ "ok": true, "halted": halted })),
            )
        },
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "halted": halted, "save_error": e.to_string() })),
        ),
    }
}

/// Convenience for `main`: bind loopback only and report the real address.
///
/// # Errors
///
/// Returns an I/O error if the port cannot be bound or the server stops abnormally.
pub async fn serve(state: AppState, port: u16) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    axum::serve(listener, router(state)).await
}

#[must_use]
pub fn record_of(e: &Event) -> Value {
    serde_json::to_value(e).unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests;
