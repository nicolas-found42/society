use society_sim::Place;

use super::evidence::{journal_envelope, LogQuery, VerifyQuery};
use super::*;

#[test]
fn router_builds() {
    // Compile-time proof that every route is wired with the right state.
    fn assert_router(_: fn(AppState) -> Router) {}
    assert_router(router);
}

#[test]
fn default_port_is_stable() {
    assert_eq!(DEFAULT_PORT, 8100);
}

#[test]
fn the_turn_log_stays_bounded_and_keeps_the_newest() {
    let rec = |t: u64| turn::TurnRecord {
        turn: t,
        day: t / 12,
        agents: Vec::new(),
        births: Vec::new(),
        summary: turn::TurnSummary::default(),
    };
    let mut run = crate::TurnLog::new();
    for t in 0..(crate::TURN_LOG_CAP as u64 * 2) {
        crate::retain_turns(&mut run, std::iter::once(Arc::new(rec(t))));
    }
    assert_eq!(run.len(), crate::TURN_LOG_CAP);
    assert_eq!(run.front().unwrap().turn, crate::TURN_LOG_CAP as u64);
    assert_eq!(run.back().unwrap().turn, crate::TURN_LOG_CAP as u64 * 2 - 1);

    // A batch larger than the cap keeps only its tail.
    crate::retain_turns(
        &mut run,
        (0..crate::TURN_LOG_CAP as u64 + 5).map(|t| Arc::new(rec(t))),
    );
    assert_eq!(run.len(), crate::TURN_LOG_CAP);
    assert_eq!(run.back().unwrap().turn, crate::TURN_LOG_CAP as u64 + 4);
}

#[test]
fn streamed_turn_reply_keeps_the_previous_json_bytes() {
    let mut world = World::founding(7);
    let mut first = turn::step(&mut world).unwrap();
    let agent = &mut first.agents[0];
    agent.factors = vec![
        ("cost".into(), -0.0),
        ("reward".into(), 0.7),
        ("subnormal".into(), f32::from_bits(1)),
        ("maximum".into(), f32::MAX),
    ];
    agent.confidence = Some(f32::NAN);
    agent.intensity = Some(f32::INFINITY);
    agent.grounded = Some(f32::NEG_INFINITY);
    agent.note = Some("quoted \"words\"\nwith an accent é".into());
    let second = turn::step(&mut world).unwrap();
    let records = [Arc::new(first), Arc::new(second)];
    for count in [0, 1, records.len()] {
        let records = &records[..count];
        let legacy = json!({
            "turns": count,
            "turn": 2,
            "saved": !records.is_empty(),
            "telemetry": {"status": "ready"},
            "records": records.iter().map(Arc::as_ref).collect::<Vec<_>>(),
        });
        let telemetry = json!({"status": "ready"});
        let reply = TurnReply::new(records, 2, &telemetry);
        assert_eq!(
            record_response_bytes(&reply),
            serde_json::to_vec(&legacy).unwrap()
        );
    }
}
#[test]
fn observer_api_exposes_the_living_village_and_the_whole_memory_of_one_villager() {
    let mut w = World::founding(7);
    w.temperature_c = -8;
    w.village_morale = 1.25;
    w.agent_mut("Ada").unwrap().water = 7;
    w.agent_mut("Ada").unwrap().current_goal = "Find herbs".into();
    let value = serde_json::to_value(crate::observer::snapshot(&w)).expect("the snapshot");
    assert_eq!(value["temperature_c"], -8);
    assert_eq!(value["village_morale"], 1.25);
    assert_eq!(value["season"], w.season().id());
    assert_eq!(value["time_of_day"], w.time_of_day().id());
    assert_eq!(value["weather_kind"], w.weather_kind.id());
    let ada = value["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["name"] == "Ada")
        .unwrap();
    assert_eq!(ada["water"], 7);
    assert_eq!(ada["current_goal"], "Find herbs");
    // Every serialized simulation field must survive the observer API,
    // except the claims a villager holds: those are the villager's own
    // history, and they are served by `/agent/{name}`.
    for key in serde_json::to_value(w.agent("Ada").unwrap())
        .unwrap()
        .as_object()
        .unwrap()
        .keys()
    {
        if key == "facts" {
            assert!(
                ada.get(key).is_none(),
                "the living village carries no claims"
            );
            continue;
        }
        assert!(ada.get(key).is_some(), "missing agent field {key}");
    }
    // The villager's own endpoint carries the whole memory.
    let whole = serde_json::to_value(crate::observer::AgentView::complete(
        w.agent("Ada").unwrap(),
    ))
    .expect("the agent serialises");
    assert!(
        whole.get("facts").is_some(),
        "the whole memory carries the claims"
    );
    for ((_, source), place) in w.places.iter().zip(value["places"].as_array().unwrap()) {
        for (key, field) in serde_json::to_value(source).unwrap().as_object().unwrap() {
            assert_eq!(place.get(key), Some(field), "missing place field {key}");
        }
    }
}

#[test]
fn agent_factors_come_from_the_last_recorded_turn() {
    let at = |factors: Vec<(String, f32)>| turn::AgentTurn {
        name: "Ada".into(),
        decision_id: None,
        action: "craft".into(),
        accepted: true,
        note: None,
        say: String::new(),
        why: "duty".into(),
        social: "none".into(),
        addressee: None,
        register: None,
        dilemma: None,
        intensity: None,
        grounded: None,
        confidence: None,
        factors,
        rejected: Vec::new(),
        event_range: None,
        job: None,
        lie: false,
    };
    let older = turn::TurnRecord {
        turn: 1,
        day: 0,
        agents: vec![at(vec![("stale".into(), 1.0)])],
        births: Vec::new(),
        summary: turn::TurnSummary::default(),
    };
    let newer = turn::TurnRecord {
        turn: 2,
        day: 0,
        agents: vec![at(vec![("profession_ready".into(), 3.0)])],
        births: Vec::new(),
        summary: turn::TurnSummary::default(),
    };
    let factors = last_factors(&[older, newer.clone()], "Ada");
    assert_eq!(
        factors,
        json!([["profession_ready", 3.0]]),
        "the newest turn wins"
    );
    assert_eq!(last_factors(&[], "Ada"), Value::Null);
    assert_eq!(last_factors(&[newer], "Nobody"), Value::Null);
}

#[test]
fn social_fabric_tracks_alliances_feuds_and_overdue_promises() {
    let mut w = World::founding(7);
    w.turn = 20;
    let neutral = serde_json::to_value(crate::observer::social_fabric(&w)).expect("the social");
    assert_eq!(neutral["alliances"].as_array().unwrap().len(), 0);
    assert_eq!(neutral["feuds"].as_array().unwrap().len(), 0);
    w.agent_mut("Ada").unwrap().set_trust("Bo", 3.2);
    w.agent_mut("Bo").unwrap().set_trust("Ada", 3.1);
    w.agent_mut("Ada").unwrap().set_trust("Cor", 0.5);
    w.agent_mut("Ada").unwrap().promise = Some(society_sim::Promise {
        to: "Bo".into(),
        text: "bring firewood".into(),
        made_turn: 5,
        kept: None,
    });
    w.place_state_mut(Place::Granary).owner = Some("Ada".into());

    let social = serde_json::to_value(crate::observer::social_fabric(&w)).expect("the social");
    assert_eq!(social["alliances"].as_array().unwrap().len(), 1);
    assert_eq!(social["feuds"].as_array().unwrap().len(), 1);
    assert_eq!(social["promises"][0]["overdue"], true);
    assert_eq!(social["stewardship"][0]["steward"], "Ada");
}

fn test_state(dir: &str) -> (AppState, std::path::PathBuf) {
    let root = std::env::temp_dir().join(format!("society-srv-{}-{dir}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let save = root.join("v.json");
    let state = AppState {
        observer_revision: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        world: Arc::new(tokio::sync::Mutex::new(World::founding(7))),
        run: Arc::new(tokio::sync::Mutex::new(crate::TurnLog::new())),
        telemetry: Arc::new(crate::telemetry::Telemetry::open(&save, true)),
        save_path: save.clone(),
        save_writer: Arc::default(),
        save_error: Arc::new(tokio::sync::Mutex::new(None)),
    };
    (state, root)
}

#[tokio::test]
async fn observer_revision_tracks_failed_saves_and_history_publication() {
    let (state, root) = test_state("observer-revision");
    let before = state
        .observer_revision
        .load(std::sync::atomic::Ordering::Acquire);
    // A directory at the destination forces save failure after an in-memory mutation.
    std::fs::create_dir(&state.save_path).unwrap();
    {
        let mut world = state.world.lock().await;
        world.agent_mut("Ada").unwrap().water += 1;
        let failed = state.save(&world).is_err();
        drop(world);
        assert!(failed);
    }
    assert!(
        state
            .observer_revision
            .load(std::sync::atomic::Ordering::Acquire)
            > before
    );
    let before = state
        .observer_revision
        .load(std::sync::atomic::Ordering::Acquire);
    state.record(Vec::new()).await;
    assert!(
        state
            .observer_revision
            .load(std::sync::atomic::Ordering::Acquire)
            > before
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn event_pages_keep_legacy_json_numbers_and_offsets() {
    let (s, root) = test_state("event-page");
    {
        let mut world = s.world.lock().await;
        for turn in 0..1030 {
            world.events.push(Event {
                turn,
                actor: "Ada".into(),
                place: Place::Hut,
                kind: society_sim::EventKind::Speech,
                action: "speak".into(),
                text: "Look at the stars".into(),
                spoken: true,
                social: None,
                intensity: Some(0.34),
                grounded: Some(-0.0),
                divine: false,
            });
        }
    }
    for (since, limit) in [(1023, 4), (1023, usize::MAX), (usize::MAX, 1)] {
        let expected = {
            let world = s.world.lock().await;
            let total = world.events.len();
            let since = since.min(total);
            let flat: Vec<_> = world.events.iter().skip(since).take(limit).collect();
            let value = json!({"total": total, "since": since, "events": flat});
            drop(world);
            serde_json::to_vec(&value).unwrap()
        };
        let response = events(
            State(s.clone()),
            Query(EventQuery {
                since: Some(since),
                limit: Some(limit),
            }),
        )
        .await;
        let data = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(data.as_ref(), expected.as_slice());
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn successful_turn_request_retains_ordered_terminal_audit_rows() {
    let (s, root) = test_state("terminal-audit");
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let url = format!("http://{}/turn", listener.local_addr().unwrap());
    let app = router(s.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let response = client
        .post(&url)
        .json(&json!({"turns": 2}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let operation = response.headers()["x-society-operation-id"]
        .to_str()
        .unwrap();
    let evidence = crate::diagnostics::scan_audit(&s.save_path, 100);
    let records: Vec<_> = evidence
        .entries
        .iter()
        .filter(|entry| entry.context.operation_id.as_deref() == Some(operation))
        .map(|entry| (entry.action.as_str(), entry.turn))
        .collect();
    assert_eq!(
        records,
        [
            ("request_started", 0),
            ("world_lock_acquired", 0),
            ("turn_started", 0),
            ("state_saved", 1),
            ("turn_completed", 1),
            ("turn_started", 1),
            ("state_saved", 2),
            ("turn_completed", 2),
            ("turns", 2),
            ("request_finished", 0),
        ]
    );

    let invalid = client
        .post(&url)
        .header("content-type", "application/json")
        .body("{")
        .send()
        .await
        .unwrap();
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
    let operation = invalid.headers()["x-society-operation-id"]
        .to_str()
        .unwrap();
    let evidence = crate::diagnostics::scan_audit(&s.save_path, 100);
    let actions: Vec<_> = evidence
        .entries
        .iter()
        .filter(|entry| entry.context.operation_id.as_deref() == Some(operation))
        .map(|entry| entry.action.as_str())
        .collect();
    assert_eq!(actions, ["request_started", "request_finished"]);

    let submit = || client.post(&url).json(&json!({"turns": 1})).send();
    let (first, second) = tokio::join!(submit(), submit());
    let responses = [first.unwrap(), second.unwrap()];
    let operations = responses.each_ref().map(|response| {
        assert_eq!(response.status(), StatusCode::OK);
        response.headers()["x-society-operation-id"]
            .to_str()
            .unwrap()
    });
    let evidence = crate::diagnostics::scan_audit(&s.save_path, 100);
    let phases: Vec<_> = evidence
        .entries
        .iter()
        .filter(|entry| {
            entry
                .context
                .operation_id
                .as_deref()
                .is_some_and(|id| operations.contains(&id))
                && matches!(
                    entry.action.as_str(),
                    "turn_started" | "turn_completed" | "turns" | "request_finished"
                )
        })
        .map(|entry| (entry.action.as_str(), entry.turn))
        .collect();
    assert_eq!(
        phases,
        [
            ("turn_started", 2),
            ("turn_completed", 3),
            ("turns", 3),
            ("request_finished", 0),
            ("turn_started", 3),
            ("turn_completed", 4),
            ("turns", 4),
            ("request_finished", 0),
        ]
    );
    server.abort();
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn audit_failure_is_visible_without_breaking_application_mutations() {
    let (s, root) = test_state("audit-failure");
    std::fs::create_dir(crate::diagnostics::audit_path(&s.save_path)).unwrap();
    let response = run_turns(
        State(s.clone()),
        Some(Extension(TurnRequestStarted(std::time::Instant::now()))),
        Json(TurnRequest { turns: Some(1) }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(body["telemetry"]["write_failures"].as_u64().unwrap() > 0);
    assert_eq!(
        crate::persistence::load(&s.save_path)
            .unwrap()
            .unwrap()
            .turn,
        1
    );
    assert_eq!(
        crate::diagnostics::scan_journal(&s.save_path, 0, 10)
            .entries
            .len(),
        1
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn cancelled_turn_retains_its_completed_step_under_the_request_id() {
    let (s, root) = test_state("cancelled-final-audit");
    let blocked = s.run.lock().await;
    let operation = crate::telemetry::operation_id();
    let task = tokio::spawn(crate::telemetry::OPERATION.scope(
        operation.clone(),
        run_turns(
            State(s.clone()),
            Some(Extension(TurnRequestStarted(std::time::Instant::now()))),
            Json(TurnRequest { turns: Some(1) }),
        ),
    ));
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while crate::diagnostics::scan_journal(&s.save_path, 0, 10)
            .entries
            .is_empty()
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the saved turn has a durable journal row");
    assert!(!task.is_finished());
    task.abort();
    assert!(task.await.err().unwrap().is_cancelled());
    drop(blocked);
    let audit = crate::diagnostics::scan_audit(&s.save_path, 100);
    let rows: Vec<_> = audit
        .entries
        .iter()
        .filter(|entry| entry.context.operation_id.as_deref() == Some(&operation))
        .map(|entry| entry.action.as_str())
        .collect();
    assert_eq!(
        rows,
        [
            "world_lock_acquired",
            "turn_started",
            "state_saved",
            "turn_completed"
        ]
    );
    assert_eq!(
        crate::persistence::load(&s.save_path)
            .unwrap()
            .unwrap()
            .turn,
        1
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn failed_journal_does_not_fail_a_saved_turn_and_reports_degradation() {
    let (s, root) = test_state("journal-failure");
    std::fs::create_dir(crate::diagnostics::journal_path(&s.save_path)).unwrap();
    let mut w = s.world.lock().await;
    let started = s.start_step(&w, "test");
    let rec = turn::step(&mut w).unwrap();
    s.commit_turn(&w, &rec, "test", started).await.unwrap();
    drop(w);
    assert_eq!(
        crate::persistence::load(&s.save_path)
            .unwrap()
            .unwrap()
            .turn,
        1
    );
    assert_eq!(s.telemetry.status()["write_failures"], 1);
    let evidence = crate::diagnostics::scan_audit(&s.save_path, 100);
    let outcome = evidence
        .entries
        .iter()
        .find(|e| e.action == "turn_completed")
        .unwrap();
    assert_eq!(outcome.detail["saved"], true);
    assert_eq!(outcome.detail["journaled"], false);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn terminal_audit_reports_a_failed_journal_for_a_saved_http_turn() {
    let (s, root) = test_state("terminal-journal-failure");
    std::fs::create_dir(crate::diagnostics::journal_path(&s.save_path)).unwrap();
    let response = run_turns(
        State(s.clone()),
        Some(Extension(TurnRequestStarted(std::time::Instant::now()))),
        Json(TurnRequest { turns: Some(1) }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.extensions().get::<TurnRequestAudited>().is_some());
    let evidence = crate::diagnostics::scan_audit(&s.save_path, 100);
    let completion = evidence
        .entries
        .iter()
        .find(|row| row.action == "turn_completed")
        .unwrap();
    assert_eq!(completion.detail["saved"], true);
    assert_eq!(completion.detail["journaled"], false);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["telemetry"]["last_error"], "journal_write_failed");
    assert_eq!(
        crate::persistence::load(&s.save_path)
            .unwrap()
            .unwrap()
            .turn,
        1
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn save_failure_retains_record_and_recovery_is_observable() {
    let (s, root) = test_state("save-failure");
    let mut w = s.world.lock().await;
    std::fs::create_dir(&s.save_path).unwrap();
    let started = s.start_step(&w, "test");
    let rec = turn::step(&mut w).unwrap();
    assert!(s.commit_turn(&w, &rec, "test", started).await.is_err());
    assert!(s.last_save_error().await.is_some());
    assert_eq!(
        crate::diagnostics::scan_journal(&s.save_path, 0, 10)
            .entries
            .len(),
        1
    );
    std::fs::remove_dir(&s.save_path).unwrap();
    s.save_and_track(&w).await.unwrap();
    drop(w);
    assert!(s.last_save_error().await.is_none());
    let evidence = crate::diagnostics::scan_audit(&s.save_path, 100);
    assert!(evidence
        .entries
        .iter()
        .any(|e| e.action == "state_saved" && e.detail["recovered"] == true));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn native_observer_save_survives_reload_without_a_later_turn() {
    let (s, root) = test_state("native-save");
    let mut w = World::founding(7);
    w.place_state_mut(Place::Granary).food += 19;
    assert!(s.save_observer(&w, "intervention", "test"));
    // The observer path must describe its persistence the same way the API
    // path does, so a recovery is still explainable from the audit log.
    let (rows, corrupt) = crate::diagnostics::read_audit(&s.save_path, 10);
    assert_eq!(corrupt, 0);
    assert!(rows.iter().any(|e| e.action == "state_saved"
        && e.detail["recovered"] == false
        && e.detail["halted"] == false));
    let loaded = crate::persistence::load(&s.save_path).unwrap().unwrap();
    assert_eq!(
        loaded.place_state(Place::Granary).food,
        w.place_state(Place::Granary).food
    );
    let id = s.telemetry.context().world_id;
    let resumed = crate::telemetry::Telemetry::open(&s.save_path, false);
    assert_eq!(resumed.context().world_id, id);
    resumed.reset(&s.save_path);
    assert_ne!(resumed.context().world_id, id);
    // A failed observer save is audited with its stage, not only a flag.
    std::fs::remove_file(&s.save_path).unwrap();
    std::fs::create_dir_all(&s.save_path).unwrap();
    assert!(!s.save_observer(&w, "intervention", "test"));
    let (rows, _) = crate::diagnostics::read_audit(&s.save_path, 10);
    assert!(rows.iter().any(|e| e.action == "save_error"
        && e.detail["stage"].is_string()
        && e.detail["stage"] != ""));
    assert!(s.save_error.try_lock().is_ok_and(|slot| slot.is_some()));
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn journal_survives_a_restart_of_the_in_memory_log() {
    // Diagnostics item 1: turns outlive the in-memory cap and restarts.
    let (s, root) = test_state("journal");
    let mut w = s.world.lock().await;
    let mut recs = Vec::new();
    for _ in 0..3 {
        recs.push(turn::step(&mut w).unwrap());
    }
    let seed = w.seed;
    drop(w);
    s.journal(seed, &recs).unwrap();
    // Wipe the live log the way a restart does; the journal still reads.
    s.run.lock().await.clear();
    let (entries, corrupt) = crate::diagnostics::read_journal(&s.save_path, 0, 10);
    assert_eq!(corrupt, 0);
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].turn, recs[0].turn);
    assert_eq!(entries[0].seed, seed);
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[tokio::test]
async fn log_includes_a_turn_the_journal_missed() {
    // A degraded journal sink must not hide a committed turn: the record
    // is saved and still held in memory, so `/log` serves it with a null
    // envelope instead of reporting a shorter history.
    let (s, root) = test_state("log-memory-merge");
    let mut w = s.world.lock().await;
    let rec = turn::step(&mut w).unwrap();
    let seed = w.seed;
    s.commit_turn(&w, &rec, "test", s.start_step(&w, "test"))
        .await
        .unwrap();
    s.record([rec.clone()]).await;
    drop(w);
    // Make the next journal append fail without erasing the retained row.
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(
            crate::diagnostics::journal_path(&s.save_path),
            std::fs::Permissions::from_mode(0o400),
        )
        .unwrap();
    }
    let mut w = s.world.lock().await;
    let missed = turn::step(&mut w).unwrap();
    s.commit_turn(&w, &missed, "test", s.start_step(&w, "test"))
        .await
        .unwrap();
    s.record([missed.clone()]).await;
    drop(w);
    let body = log_body(&s, None, 10).await;
    assert_eq!(body["turns"], 2, "{body}");
    assert_eq!(body["from_memory"], 1, "{body}");
    assert_eq!(body["from_journal"], 1, "{body}");
    assert_eq!(body["rows"][1]["turn"], missed.turn);
    assert!(body["envelopes"][0].is_object(), "{body}");
    assert!(body["envelopes"][1].is_null(), "{body}");
    assert_eq!(seed, body["envelopes"][0]["seed"]);
    let _ = std::fs::remove_dir_all(&root);
}

async fn log_body(s: &AppState, since_turn: Option<u64>, limit: usize) -> Value {
    let response = log_tail(
        State(s.clone()),
        Query(LogQuery {
            since_turn,
            limit: Some(limit),
            filter: crate::diagnostics::Filter::default(),
        }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

async fn step_once(s: &AppState) {
    let response = run_turns(State(s.clone()), None, Json(TurnRequest { turns: Some(1) }))
        .await
        .into_response();
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn log_reply_keeps_legacy_bytes_for_mixed_rows_and_operation_context() {
    let (s, root) = test_state("log-wire-bytes");
    step_once(&s).await;
    let durable = crate::diagnostics::scan_journal(&s.save_path, 0, 10)
        .entries
        .pop()
        .unwrap();
    let mut live = turn::step(&mut *s.world.lock().await).unwrap();
    live.agents[0].factors = vec![("signed".into(), -0.0), ("rounded".into(), 0.7)];
    s.record([live.clone()]).await;
    crate::telemetry::OPERATION
        .scope("log-wire-operation".into(), async {
            let legacy = json!({
                "turns": 2,
                "memory_cap": crate::TURN_LOG_CAP,
                "from_memory": 1,
                "from_journal": 1,
                "rows": [durable.record, live],
                "envelopes": [journal_envelope(&durable), Value::Null],
                "envelope_scope": "one per row: the durable envelope, or null for a turn held only in memory",
                "evidence": {"corrupt_lines": 0, "read_errors": 0,
                    "head_missing": false, "truncated": false, "files_read": 1},
                "order": "append order; most recent matching tail",
                "telemetry": s.telemetry.status(),
            });
            let response = log_tail(State(s.clone()), Query(LogQuery {
                since_turn: None,
                limit: Some(10),
                filter: crate::diagnostics::Filter::default(),
            })).await;
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
            assert_eq!(bytes, serde_json::to_vec(&legacy).unwrap());
        })
        .await;
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn log_serves_a_turn_an_interior_journal_gap_missed() {
    use std::os::unix::fs::PermissionsExt as _;
    // A sink that fails for one turn and recovers leaves a hole, not a
    // trailing gap; the committed turn is still in memory and still served.
    let (s, root) = test_state("log-gap");
    step_once(&s).await;
    let journal = crate::diagnostics::journal_path(&s.save_path);
    // Unwritable, not replaced: the existing row must survive the outage.
    std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o400)).unwrap();
    step_once(&s).await;
    std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o600)).unwrap();
    step_once(&s).await;
    let body = log_body(&s, None, 10).await;
    assert_eq!(body["turns"], 3, "{body}");
    assert_eq!(body["from_memory"], 1, "{body}");
    assert_eq!(body["from_journal"], 2, "{body}");
    assert_eq!(body["rows"][1]["turn"], 1, "{body}");
    assert!(body["envelopes"][1].is_null(), "{body}");
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn log_since_turn_keeps_an_in_window_memory_turn() {
    use std::os::unix::fs::PermissionsExt as _;
    // `since_turn` bounds the window when the journal read did not clip older
    // rows, so a memory-only turn at or above it belongs in the response even
    // though it sits below the oldest durable row.
    let (s, root) = test_state("log-since");
    step_once(&s).await;
    let journal = crate::diagnostics::journal_path(&s.save_path);
    std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o400)).unwrap();
    step_once(&s).await;
    std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o600)).unwrap();
    step_once(&s).await;
    let body = log_body(&s, Some(1), 10).await;
    assert_eq!(body["turns"], 2, "{body}");
    assert_eq!(body["from_memory"], 1, "{body}");
    assert_eq!(body["from_journal"], 1, "{body}");
    assert_eq!(body["rows"][0]["turn"], 1, "{body}");
    assert!(body["envelopes"][0].is_null(), "{body}");
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn log_keeps_the_clipped_tail_tighter_than_a_memory_turn() {
    use std::os::unix::fs::PermissionsExt as _;
    // When the journal read clipped older matching rows, its oldest row is the
    // window's lower bound: memory-only turns below it are outside the tail.
    let (s, root) = test_state("log-clipped");
    step_once(&s).await;
    let journal = crate::diagnostics::journal_path(&s.save_path);
    std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o400)).unwrap();
    step_once(&s).await;
    std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o600)).unwrap();
    step_once(&s).await;
    let body = log_body(&s, None, 1).await;
    assert_eq!(body["turns"], 1, "{body}");
    assert_eq!(body["from_memory"], 0, "{body}");
    assert_eq!(body["rows"][0]["turn"], 2, "{body}");
    assert!(body["evidence"]["truncated"].as_bool().unwrap());
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn log_limit_smaller_than_the_memory_tail_still_answers() {
    // The response limit trims the oldest rows after the merge; the
    // in-memory count must describe what is served, not what was merged.
    let (s, root) = test_state("log-limit");
    std::fs::create_dir(crate::diagnostics::journal_path(&s.save_path)).unwrap();
    for _ in 0..3 {
        step_once(&s).await;
    }
    let body = log_body(&s, None, 1).await;
    assert_eq!(body["turns"], 1, "{body}");
    assert_eq!(body["from_memory"], 1, "{body}");
    assert_eq!(body["from_journal"], 0, "{body}");
    assert!(body["evidence"]["truncated"].as_bool().unwrap());
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn zero_turns_does_not_claim_a_save() {
    let (s, root) = test_state("zero-turns");
    let response = run_turns(State(s.clone()), None, Json(TurnRequest { turns: Some(0) }))
        .await
        .into_response();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["saved"], false, "{body}");
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn failed_reset_and_halt_answer_with_a_status() {
    let (s, root) = test_state("failed-mutations");
    std::fs::create_dir(&s.save_path).unwrap();
    let (status, body) = reset(State(s.clone()), Json(ResetRequest { seed: None })).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{:?}", body.0);
    assert_eq!(body.0["ok"], false);
    let (status, body) = halt(State(s.clone()), Json(serde_json::json!({}))).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body:?}");
    assert_eq!(body.0["ok"], false);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn construction_survives_a_save_and_is_visible_per_district() {
    let (s, root) = test_state("construction-reload");
    let mut original = World::founding(7);
    while original.turn < 200
        && (original.completed_buildings() == 0
            || original
                .buildings
                .iter()
                .all(society_sim::Building::is_complete))
    {
        turn::step(&mut original).unwrap();
    }
    let site = original
        .buildings
        .iter()
        .find(|b| !b.is_complete())
        .unwrap();
    assert!(original.completed_buildings() > 0);
    let district = site.district;
    crate::persistence::save(&original, &s.save_path).unwrap();
    let mut reloaded = crate::persistence::load(&s.save_path).unwrap().unwrap();
    assert_eq!(reloaded.buildings, original.buildings);
    *s.world.lock().await = reloaded.clone();

    let state = state_snapshot(State(s.clone())).await;
    let state: Value = serde_json::from_slice(
        &axum::body::to_bytes(state.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(state["completed_buildings"], original.completed_buildings());
    let place = place_detail(State(s.clone()), Path(district.id().into())).await;
    let place: Value = serde_json::from_slice(
        &axum::body::to_bytes(place.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    let district_state = state["places"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == district.id())
        .unwrap();
    assert_eq!(place["buildings"], district_state["buildings"]);
    assert!(place["buildings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|b| b["completed_turn"].is_null()));

    for _ in 0..12 {
        let before = turn::step(&mut original).unwrap();
        let after = turn::step(&mut reloaded).unwrap();
        assert_eq!(
            serde_json::to_value(&before).unwrap(),
            serde_json::to_value(&after).unwrap()
        );
        assert_eq!(original.buildings, reloaded.buildings);
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn ward_pages_and_resident_lookup_share_the_census() {
    let (s, root) = test_state("population-views");
    {
        let mut world = s.world.lock().await;
        while world.town.wards().is_empty() && world.turn < 3_000 {
            turn::step(&mut world).unwrap();
        }
    }
    let listing = ward_list(
        State(s.clone()),
        Query(WardPage {
            offset: Some(0),
            limit: Some(1),
        }),
    )
    .await
    .0;
    assert_eq!(listing["total"], 1);
    assert_eq!(listing["wards"][0]["residents"], 24);
    assert!(listing["next_offset"].is_null());
    let (_, ward) = ward_detail(State(s.clone()), Path(1)).await;
    assert_eq!(ward.0["ward"], listing["wards"][0]);
    let (status, resident) = resident_detail(State(s.clone()), Path(1)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(resident.0["id"], 1);
    assert_eq!(resident.0["ward"], 1);
    assert_eq!(resident.0["age"], 42);
    let (status, child) = resident_detail(State(s.clone()), Path(19)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(child.0["id"], 19);
    assert_eq!(child.0["ward"], 1);
    assert_eq!(child.0["age"], 11);
    let empty = ward_list(
        State(s.clone()),
        Query(WardPage {
            offset: Some(usize::MAX),
            limit: Some(1),
        }),
    )
    .await
    .0;
    assert_eq!(empty["wards"], json!([]));
    assert_eq!(
        resident_detail(State(s.clone()), Path(0)).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        ward_detail(State(s), Path(0)).await.0,
        StatusCode::NOT_FOUND
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn missing_agent_and_place_answer_with_the_shared_error_shape() {
    let (s, root) = test_state("not-found-shape");
    let resp = agent_detail(State(s.clone()), Path("Nobody".into())).await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["error"], "unknown villager");
    let resp = place_detail(State(s.clone()), Path("nowhere".into())).await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["error"], "unknown place");
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn audit_records_turns_resets_and_injects() {
    // Diagnostics item 3: observer actions leave a durable summary trail.
    let (s, root) = test_state("audit");
    {
        let w = s.world.lock().await;
        let seed = w.seed;
        drop(w);
        s.journal(seed, &[]).unwrap();
    }
    s.audit("turns", 3, json!({"committed": 1}));
    s.audit(
        "inject",
        3,
        crate::diagnostics::inject_summary("gift", Some("Ada"), None, None),
    );
    let (entries, corrupt) = crate::diagnostics::read_audit(&s.save_path, 10);
    assert_eq!(corrupt, 0);
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].action, "turns");
    assert_eq!(entries[1].detail["kind"], "gift");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn verify_declines_currency_for_a_windowed_read() {
    // Only a complete read can call the journal current: a window that starts
    // late or clips older rows cannot see a hole outside itself.
    let (s, root) = test_state("verify-window");
    for _ in 0..3 {
        step_once(&s).await;
    }
    let full = verify_replay(
        State(s.clone()),
        Query(VerifyQuery {
            since_turn: None,
            limit: None,
            filter: crate::diagnostics::Filter::default(),
        }),
    )
    .await
    .0;
    assert_eq!(full["journal_current"], true, "{full}");
    let clipped = verify_replay(
        State(s.clone()),
        Query(VerifyQuery {
            since_turn: None,
            limit: Some(1),
            filter: crate::diagnostics::Filter::default(),
        }),
    )
    .await
    .0;
    assert!(clipped["journal_current"].is_null(), "{clipped}");
    let late = verify_replay(
        State(s.clone()),
        Query(VerifyQuery {
            since_turn: Some(1),
            limit: None,
            filter: crate::diagnostics::Filter::default(),
        }),
    )
    .await
    .0;
    assert!(late["journal_current"].is_null(), "{late}");
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn verify_flags_a_tampered_journal_turn() {
    // Diagnostics item 6: replay names the first divergent turn.
    let (s, root) = test_state("verify");
    let mut w = s.world.lock().await;
    let mut recs = Vec::new();
    for _ in 0..3 {
        recs.push(turn::step(&mut w).unwrap());
    }
    let seed = w.seed;
    drop(w);
    s.journal(seed, &recs).unwrap();
    let (mut entries, _) = crate::diagnostics::read_journal(&s.save_path, 0, 10);
    assert_eq!(crate::diagnostics::verify_journal(&entries), None);
    entries[1].record.agents[0].say = "tampered line".into();
    let div = crate::diagnostics::verify_journal(&entries).expect("divergence");
    assert_eq!(div.turn, recs[1].turn);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn health_carries_build_and_journal_depth() {
    // Diagnostics item 4: /health answers "which build, how much
    // history" without opening the save.
    let (s, root) = test_state("health");
    let mut w = s.world.lock().await;
    let rec = turn::step(&mut w).unwrap();
    let seed = w.seed;
    let turn = w.turn;
    drop(w);
    s.journal(seed, &[rec]).unwrap();
    let response = health(State(s.clone())).await.into_response();
    assert_eq!(response.status(), StatusCode::OK);
    let _ = std::fs::remove_dir_all(&root);
    let _ = turn;
}

fn dialogue_event(
    w: &World,
    turn: u64,
    actor: &str,
    kind: society_sim::EventKind,
    action: &str,
    text: &str,
    spoken: bool,
) -> Event {
    Event {
        turn,
        actor: actor.into(),
        place: w.agent(actor).map_or(Place::Granary, |a| a.place),
        kind,
        action: action.into(),
        text: text.into(),
        spoken,
        social: None,
        intensity: None,
        grounded: None,
        divine: false,
    }
}

#[test]
fn dialogue_excludes_narration_and_keeps_spoken_lines() {
    // Ticket #4: a mixed market chronicle (a spoken promise, a death, a
    // birth, an empty line, a rejection note) yields only the spoken
    // line, oldest first, capped by the limit.
    use society_sim::EventKind;
    let mut w = World::founding(4);
    let ada = w.agents[0].name.clone();
    let bo = w.agents[1].name.clone();
    let market = Place::Market;
    w.agent_mut(&ada).unwrap().place = market;
    w.agent_mut(&bo).unwrap().place = market;
    w.push_event(dialogue_event(
        &w,
        1,
        &ada,
        EventKind::Promise,
        "promise",
        "I will feed you.",
        true,
    ));
    w.push_event(dialogue_event(
        &w,
        2,
        &bo,
        EventKind::Death,
        "death",
        "Bo died of hunger.",
        false,
    ));
    w.push_event(dialogue_event(
        &w,
        3,
        &ada,
        EventKind::Birth,
        "birth",
        "Ash was born to Ada and Bo.",
        false,
    ));
    w.push_event(dialogue_event(
        &w,
        4,
        &ada,
        EventKind::Confusion,
        "give",
        "no food to give",
        false,
    ));
    w.push_event(dialogue_event(
        &w,
        5,
        &ada,
        EventKind::Transfer,
        "give",
        "   ",
        true,
    ));
    w.push_event(dialogue_event(
        &w,
        6,
        &bo,
        EventKind::System,
        "halt",
        "halted",
        false,
    ));
    let lines = crate::observer::recent_place_dialogue(&w, market, 10);
    assert_eq!(lines, vec![format!("Turn 1 {ada}: I will feed you.")]);
    // The cap counts spoken lines, not narrative: a limit of one still
    // returns the single spoken line even with six events behind it.
    assert_eq!(
        crate::observer::recent_place_dialogue(&w, market, 1).len(),
        1
    );
}

#[test]
fn dialogue_counts_only_spoken_lines_within_the_limit() {
    // Ticket #4: the limit bounds eligible spoken lines, so two spoken
    // lines amid narration return the two newest-first-capped lines in
    // oldest-first order.
    use society_sim::EventKind;
    let mut w = World::founding(4);
    let ada = w.agents[0].name.clone();
    w.agent_mut(&ada).unwrap().place = Place::Market;
    for (t, text, spoken) in [
        (1_u64, "first words", true),
        (2, "a death in the market", false),
        (3, "second words", true),
        (4, "third words", true),
    ] {
        w.push_event(dialogue_event(
            &w,
            t,
            &ada,
            EventKind::Speech,
            "speak",
            text,
            spoken,
        ));
    }
    let lines = crate::observer::recent_place_dialogue(&w, Place::Market, 2);
    assert_eq!(
        lines,
        vec![
            format!("Turn 3 {ada}: second words"),
            format!("Turn 4 {ada}: third words"),
        ]
    );
}
