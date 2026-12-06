//! Retained journal, diagnostic and replay evidence for the observer API.

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::response::Response;
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use society_sim::turn;

use super::{json_response, record_response_bytes, scan_diagnostics, AppState, JsonRows};

#[derive(Deserialize)]
pub(super) struct LogQuery {
    pub(super) since_turn: Option<u64>,
    pub(super) limit: Option<usize>,
    #[serde(flatten)]
    pub(super) filter: crate::diagnostics::Filter,
}

pub(super) async fn log_tail(State(s): State<AppState>, Query(q): Query<LogQuery>) -> Response {
    use crate::telemetry::OPERATION;

    let operation = OPERATION.try_with(Clone::clone).ok();
    let bytes = scan_diagnostics(move || {
        let read = || encode_log(&s, &q);
        operation.map_or_else(read, |operation| OPERATION.sync_scope(operation, read))
    })
    .await;
    json_response(bytes)
}

fn encode_log(s: &AppState, q: &LogQuery) -> Vec<u8> {
    let since = q.since_turn.unwrap_or(0);
    let limit = q.limit.unwrap_or(20);
    let evidence = crate::diagnostics::query_journal(&s.save_path, since, limit, &q.filter);
    let world = s.telemetry.context().world_id;
    // Only the current world's rows can have a live counterpart in `run`.
    // Membership, not the newest turn, decides what to merge: a sink that fails
    // for one turn and recovers leaves an interior gap, not a trailing one.
    let durable: Vec<u64> = evidence
        .entries
        .iter()
        .filter(|e| e.context.world_id == world)
        .map(|e| e.turn)
        .collect();
    let oldest_durable = durable.iter().min().copied();
    let crate::diagnostics::Evidence {
        entries,
        corrupt_lines,
        read_errors,
        head_missing,
        truncated: journal_truncated,
        files_read,
    } = evidence;
    let mut rows: Vec<_> = entries.iter().map(LogRow::Journal).collect();
    // Time and identity filters cannot be applied to a memory-only row, so they
    // exclude the merge rather than silently ignoring it.
    if q.filter.is_empty() {
        let run = s.run.blocking_lock();
        for record in run.iter() {
            if record.turn < since || durable.contains(&record.turn) {
                continue;
            }
            // Only a scan that clipped older matching rows makes its oldest row
            // the window's lower bound; otherwise `since` is that bound and a
            // memory-only turn above it belongs in the response.
            if journal_truncated && oldest_durable.is_some_and(|oldest| record.turn < oldest) {
                continue;
            }
            // Insert before the first later row of this incarnation, or append,
            // so both a boundary turn and an interior gap keep the read order.
            let at = rows
                .iter()
                .position(|row| row.belongs_to(&world) && row.record().turn > record.turn)
                .unwrap_or(rows.len());
            rows.insert(at, LogRow::Live(Arc::clone(record)));
        }
    }
    let dropped = rows.len().saturating_sub(limit);
    if dropped > 0 {
        rows.drain(..dropped);
    }
    let from_memory = rows.iter().filter(|r| matches!(r, LogRow::Live(_))).count();
    let from_journal = rows.len() - from_memory;
    let truncated = journal_truncated || dropped > 0;
    let reply = LogReply {
        turns: rows.len(),
        memory_cap: crate::TURN_LOG_CAP,
        from_memory,
        from_journal,
        rows: JsonRows(rows.iter().map(LogRow::record)),
        envelopes: JsonRows(rows.iter().map(LogRow::envelope)),
        envelope_scope: "one per row: the durable envelope, or null for a turn held only in memory",
        evidence: json!({
            "corrupt_lines": corrupt_lines, "read_errors": read_errors,
            "head_missing": head_missing, "truncated": truncated, "files_read": files_read,
        }),
        order: "append order; most recent matching tail",
        telemetry: s.telemetry.status(),
    };
    record_response_bytes(&reply)
}

enum LogRow<'a> {
    Journal(&'a crate::diagnostics::JournalEntry),
    Live(Arc<turn::TurnRecord>),
}

impl LogRow<'_> {
    fn belongs_to(&self, world: &str) -> bool {
        match self {
            Self::Journal(entry) => entry.context.world_id == world,
            Self::Live(_) => true,
        }
    }

    fn record(&self) -> &turn::TurnRecord {
        match self {
            Self::Journal(entry) => &entry.record,
            Self::Live(record) => record,
        }
    }

    fn envelope(&self) -> Value {
        match self {
            Self::Journal(entry) => journal_envelope(entry),
            Self::Live(_) => Value::Null,
        }
    }
}

#[derive(Serialize)]
struct LogReply<R, E> {
    turns: usize,
    memory_cap: usize,
    from_memory: usize,
    from_journal: usize,
    rows: R,
    envelopes: E,
    envelope_scope: &'static str,
    evidence: Value,
    order: &'static str,
    telemetry: Value,
}

/// The durable envelope around one turn record, without the record itself.
pub(super) fn journal_envelope(e: &crate::diagnostics::JournalEntry) -> Value {
    json!({
        "journal_version": e.journal_version,
        "build": e.build,
        "save_version": e.save_version,
        "seed": e.seed,
        "turn": e.turn,
        "day": e.day,
        "wall_time": e.wall_time,
        "context": e.context,
    })
}

#[derive(Deserialize)]
pub(super) struct DiagnosticsQuery {
    pub(super) limit: Option<usize>,
    #[serde(flatten)]
    pub(super) filter: crate::diagnostics::Filter,
}

pub(super) async fn diagnostics_tail(
    State(s): State<AppState>,
    Query(q): Query<DiagnosticsQuery>,
) -> Json<Value> {
    let save_path = s.save_path.clone();
    let evidence = scan_diagnostics(move || {
        crate::diagnostics::query_audit(&save_path, q.limit.unwrap_or(100), &q.filter)
    })
    .await;
    Json(
        json!({"entries": evidence.entries, "corrupt_lines": evidence.corrupt_lines,
        "read_errors": evidence.read_errors, "head_missing": evidence.head_missing, "truncated": evidence.truncated,
        "files_read": evidence.files_read, "telemetry": s.telemetry.status()}),
    )
}

#[derive(Deserialize)]
pub(super) struct VerifyQuery {
    pub(super) since_turn: Option<u64>,
    pub(super) limit: Option<usize>,
    #[serde(flatten)]
    pub(super) filter: crate::diagnostics::Filter,
}

/// Compare a bounded journal slice against the current pure founding engine.
/// Evidence quality and comparison scope accompany every result.
pub(super) async fn verify_replay(
    State(s): State<AppState>,
    Query(q): Query<VerifyQuery>,
) -> Json<Value> {
    let since = q.since_turn.unwrap_or(0);
    let unfiltered = q.filter.is_empty();
    let save_path = s.save_path.clone();
    let (evidence, incomplete, divergence) = scan_diagnostics(move || {
        let evidence =
            crate::diagnostics::query_journal(&save_path, since, q.limit.unwrap_or(200), &q.filter);
        let incomplete = evidence.corrupt_lines > 0
            || evidence.read_errors > 0
            || evidence.head_missing
            || evidence.truncated;
        let divergence = (!incomplete)
            .then(|| crate::diagnostics::verify_journal(&evidence.entries))
            .flatten();
        (evidence, incomplete, divergence)
    })
    .await;
    let checked = evidence.entries.len();
    // A journal that stops before the live world has committed a turn the
    // engine never retained; the compared prefix still matches, so say so.
    // Only this incarnation's rows count, and only for an unfiltered read.
    let world_turn = s.world.lock().await.turn;
    let world_id = s.telemetry.context().world_id;
    // A clipped window or a read that starts after turn 0 cannot witness a hole
    // outside it, so it declines the claim instead of answering `true`.
    let complete_window = since == 0 && !evidence.truncated;
    let journal_current = (unfiltered && complete_window).then(|| {
        let mut turns: Vec<u64> = evidence
            .entries
            .iter()
            .filter(|e| e.context.world_id == world_id)
            .map(|e| e.turn)
            .collect();
        turns.sort_unstable();
        turns.dedup();
        // Reaching the live turn is not enough: a sink that failed for one
        // turn and recovered leaves a hole a max-only check calls complete.
        turns.last().is_some_and(|newest| *newest + 1 == world_turn)
            && turns.windows(2).all(|pair| pair[1] == pair[0] + 1)
    });
    Json(
        json!({"checked": checked, "evidence": evidence, "divergence": divergence,
        "world_turn": world_turn, "journal_current": journal_current,
        "status": if checked == 0 {"no_evidence"} else if incomplete {"incomplete_evidence"} else if divergence.is_some() {"baseline_diverged"} else {"baseline_matches"},
        "scope": "comparison with founding seed under CURRENT pure engine; excludes observer interventions and desktop civic systems; matching records do not prove historical state equivalence"}),
    )
}
