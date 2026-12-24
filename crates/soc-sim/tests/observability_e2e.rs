use std::fs;
use std::path::PathBuf;
use soc_core::observability::{
    OpContext, QueryFilter, SearchStatus, SinkConfig, events, global_sink, query_evidence,
};
use soc_core::{ScenarioConfig, SeedSpec, SettlementId};
use soc_sim::{FlightEvent, InvariantKind, SaveFile, Simulation};

fn isolated_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "soc_sim_e2e_{tag}_{}_{}",
        std::process::id(),
        soc_core::observability::now_epoch_ms()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn injected_inv01_violation_and_settlement_transitions_are_reconstructible_from_disk() {
    let dir = isolated_dir("inv01");
    global_sink().reconfigure(SinkConfig {
        log_dir: dir.clone(),
        env: "test".to_string(),
        max_file_bytes: 1024 * 1024,
        max_rotated_files: 3,
        enabled: true,
    });

    let op = OpContext::with_op_id("soc-sim.test", "op_injected_inv01");
    let mut sim = Simulation::new(ScenarioConfig {
        seed: SeedSpec::Fixed(19),
        fine_grid_size: 16,
        ..Default::default()
    })
    .unwrap();
    sim.set_op_context(op.clone());

    // Trigger settlement summarize + expand state transitions.
    let group: Vec<_> = sim.humans.iter().take(3).map(|h| h.id).collect();
    let idx = sim.summarize_group(SettlementId(7), &group);
    sim.expand_settlement(idx);

    // Inject an unbooked mass drift into a conserved elemental store to trigger INV-01.
    sim.assemblies[0].parts[0].matter.elem_kg[soc_matter::Element::Si as usize] += 1.5;
    let mut viol = None;
    for _ in 0..10 {
        let res = sim.step();
        if let Some(v) = res.violation {
            viol = Some(v);
            break;
        }
    }
    let viol = viol.expect("expected INV-01 mass conservation violation");
    assert_eq!(viol.kind, InvariantKind::Inv01MassConservation);

    // Verify in-memory flight recorder captured the invariant warning (persisted in saves).
    assert!(
        sim.flight_recorder
            .events
            .iter()
            .any(|e| matches!(e, FlightEvent::InvariantWarning { .. })),
        "flight recorder must capture InvariantWarning"
    );

    // Trigger a fork with a sensitive token in the note to verify end-to-end redaction.
    let save_path = dir.join("repro_fault.bin");
    let save = SaveFile::from_sim(&sim, None, None);
    let _forked = save.fork_with_constants_with_ctx(
        sim.config.constants,
        "debug fork by alice@example.com with Bearer secret_jwt_token_999".to_string(),
        &op,
    );
    save.save_to_path_with_ctx(&save_path, &op).unwrap();

    // Reconstruct purely from disk via query_evidence.
    let result = query_evidence(QueryFilter {
        log_dir: dir.clone(),
        op_id: Some("op_injected_inv01".to_string()),
        limit: 100,
        ..Default::default()
    });
    assert_eq!(result.search_metadata.status, SearchStatus::Ok);
    assert!(result.events.iter().any(|e| e.event == events::SIM_INITIALIZED));
    assert!(result.events.iter().any(|e| e.event == events::STATE_TRANSITION && e.payload["to"] == "summarized"));
    assert!(result.events.iter().any(|e| e.event == events::STATE_TRANSITION && e.payload["to"] == "full"));
    assert!(result.events.iter().any(|e| e.event == events::SIM_INVARIANT_VIOLATION && e.payload["kind"] == "Inv01MassConservation"));
    assert!(result.events.iter().any(|e| e.event == events::SAVE_COMPLETED));

    let fork_ev = result
        .events
        .iter()
        .find(|e| e.event == events::FORK_CREATED)
        .expect("fork.created event");
    let note = fork_ev.payload["note"].as_str().unwrap();
    assert!(!note.contains("alice@example.com"), "email leaked: {note}");
    assert!(!note.contains("secret_jwt_token_999"), "bearer token leaked: {note}");

    let _ = fs::remove_dir_all(&dir);
}
