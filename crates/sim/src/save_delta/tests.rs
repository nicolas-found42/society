use super::*;
use crate::{Belief, BuildingKind, Memory, MemoryKind};

#[test]
fn borrowed_fact_tails_keep_invalidations_and_exact_serialized_rows() {
    let mut before = World::founding(7);
    before.agents[0].record_fact("store", "open", 0, 0.9);
    let anchor = SaveAnchor::capture(&before);
    let baseline = TurnSaveBaseline::capture(&before);
    let mut after = before.clone();
    after.turn += 1;
    after.agents[0].record_fact("store", "closed", after.turn, -0.0);
    let fact = Fact {
        id: u64::MAX,
        subject: "é".into(),
        text: "observed\nfrom the path".into(),
        valid_at: u64::MAX - 2,
        invalid_at: Some(u64::MAX - 1),
        expired_at: Some(u64::MAX),
        confidence: f32::from_bits(1),
    };
    after.agents[0].facts.push(fact.clone());

    let captured = TurnDelta::with_baseline(&anchor, &after, Some(&baseline)).unwrap();
    let agent = &captured.agents[0];
    assert_eq!(
        agent.invalidations,
        vec![(before.agents[0].facts.len() - 1, Some(1))]
    );
    assert!(matches!(
        agent.new_facts,
        FactDelta::Borrowed { from, .. } if from == before.agents[0].facts.len()
    ));
    let bytes = serde_json::to_vec(&captured).unwrap();
    let decoded: TurnDelta<'static> = serde_json::from_slice(&bytes).unwrap();
    assert!(matches!(&decoded.agents[0].new_facts, FactDelta::Decoded(rows) if rows.len() == 2));
    for delta in [captured, decoded] {
        assert!(delta.finite());
        let mut loaded = before.clone();
        delta.apply(&mut loaded).unwrap();
        assert_eq!(
            serde_json::to_vec(&loaded).unwrap(),
            serde_json::to_vec(&after).unwrap()
        );
    }

    after.agents[0].facts.push(Fact {
        confidence: f32::NAN,
        ..fact
    });
    assert!(!TurnDelta::with_baseline(&anchor, &after, Some(&baseline))
        .unwrap()
        .finite());
}

#[test]
fn adjacent_fact_ranges_and_borrowed_turn_fields_replay_exactly() {
    let mut before = World::founding(7);
    before.turn = 6;
    let first = before.agents[0].facts.len();
    before.agents[0].record_fact("first", "open", 6, 0.9);
    before.agents[0].record_fact("second", "open", 6, 0.9);
    before.agents[0]
        .facts
        .set_invalid_at(first + 1, Some(u64::MAX));
    let second = before.agents[1].facts.len();
    before.agents[1].facts.push(Fact {
        id: second as u64 + 1,
        subject: "third".into(),
        text: "closed".into(),
        valid_at: 4,
        invalid_at: Some(18),
        expired_at: None,
        confidence: 0.9,
    });
    assert!(before.agents[0].cached_live_fact_offsets(6).is_some());
    assert!(before.agents[1].cached_live_fact_offsets(6).is_none());
    let completed = Building {
        district: Place::Shrine,
        plot: 0,
        kind: BuildingKind::Infirmary,
        started_turn: 0,
        work_done: 1,
        completed_turn: Some(6),
    };
    before
        .buildings
        .at_mut(Place::Shrine)
        .push(completed.clone());
    let anchor = SaveAnchor::capture(&before);
    let baseline = TurnSaveBaseline::capture(&before);
    let mut after = before.clone();
    after.turn += 1;
    after.agents[0].facts.set_invalid_at(first, Some(7));
    after.agents[1].facts.set_invalid_at(second, None);
    after.places[0].1.owner = Some("Owner é".into());
    after.halted = Some("paused\nfor weather".into());
    after.buildings.at_mut(Place::Shrine).push(Building {
        plot: 1,
        completed_turn: None,
        ..completed
    });
    let borrowed = TurnDelta::with_baseline(&anchor, &after, Some(&baseline)).unwrap();
    assert_eq!(borrowed.agents[0].invalidations, [(first, Some(7))]);
    assert_eq!(borrowed.agents[1].invalidations, [(second, None)]);
    assert!(
        matches!(&borrowed.places, Cow::Borrowed(places) if std::ptr::eq(*places, after.places.as_slice()))
    );
    assert_eq!(borrowed.halted, Some(Cow::Borrowed("paused\nfor weather")));
    let bytes = serde_json::to_vec(&borrowed).unwrap();
    let decoded: TurnDelta<'static> = serde_json::from_slice(&bytes).unwrap();
    assert!(matches!(decoded.places, Cow::Owned(_)));
    assert_eq!(
        serde_json::to_vec(&decoded.places).unwrap(),
        serde_json::to_vec(&borrowed.places).unwrap()
    );
    assert_eq!(decoded.halted, borrowed.halted);
    let expected = serde_json::to_vec(&after).unwrap();
    for update in [borrowed, decoded] {
        let mut replayed = before.clone();
        update.apply(&mut replayed).unwrap();
        assert_eq!(serde_json::to_vec(&replayed).unwrap(), expected);
    }

    after.buildings.at_mut(Place::Shrine).clear();
    assert_eq!(
        TurnDelta::between(&anchor, &after).unwrap_err(),
        "district history shrank"
    );
}

#[test]
fn borrowed_event_tails_match_owned_frames_and_both_replay_paths() {
    let event: Event = Event {
        turn: 0,
        actor: "Ada".into(),
        place: Place::Hut,
        kind: crate::EventKind::Speech,
        action: "speak".into(),
        text: "Ada speaks".into(),
        spoken: true,
        social: Some("greet".into()),
        intensity: Some(-0.0),
        grounded: None,
        divine: false,
    };
    let mut before = World::founding(7);
    while before.events.len() < crate::history::BLOCK - 1 {
        before.events.push(event.clone());
    }
    let anchor = SaveAnchor::capture(&before);
    let mut after = before.clone();
    after.turn += 1;
    after.events.push(event.clone());
    after.events.push(Event {
        turn: u64::MAX,
        grounded: Some(f32::from_bits(1)),
        ..event
    });

    let borrowed = TurnDelta::between(&anchor, &after).unwrap();
    assert!(
        matches!(borrowed.events, EventDelta::Borrowed { from, .. } if from == before.events.len())
    );
    let bytes = serde_json::to_vec(&borrowed).unwrap();
    let decoded: TurnDelta<'static> = serde_json::from_slice(&bytes).unwrap();
    assert!(matches!(&decoded.events, EventDelta::Owned(events) if events.len() == 2));
    assert_eq!(serde_json::to_vec(&decoded).unwrap(), bytes);

    let expected = serde_json::to_vec(&after.events).unwrap();
    for update in [borrowed, decoded] {
        let mut replayed = before.clone();
        update.apply(&mut replayed).unwrap();
        assert_eq!(serde_json::to_vec(&replayed.events).unwrap(), expected);
    }
    after.events = EventHistory::default();
    assert_eq!(
        TurnDelta::between(&anchor, &after).unwrap_err(),
        "event history shrank"
    );
}

#[test]
fn agent_patches_keep_signed_zeros_edits_and_newborn_lists() {
    let mut previous = World::founding(7);
    let parent = &mut previous.agents[0];
    parent.memories = (0..4)
        .map(|turn| Memory::new(turn, "village memory", 0.0, MemoryKind::Own))
        .collect();
    parent.beliefs = vec![
        Belief::observed("a store", 1, 0),
        Belief::observed("a hut", 2, 0),
    ];
    parent.line_ledger = vec![(1, "one".into()), (2, "two".into()), (3, "three".into())];
    let anchor = SaveAnchor::capture(&previous);
    let mut baseline = TurnSaveBaseline::capture(&previous);
    let mut after = previous.clone();
    after.turn += 1;
    let agent = &mut after.agents[0];
    agent.memories[1].salience = -0.0;
    agent.memories[2].tags.push("new".into());
    agent.beliefs.remove(0);
    agent.relations[0].affinity = -0.0;
    agent.trust[0].1 = -0.0;
    agent.line_ledger.pop();
    let mut child = after.agents[0].observer_copy();
    child.name = "Child".into();
    after.agents.push(child);

    let delta = TurnDelta::with_baseline(&anchor, &after, Some(&baseline)).unwrap();
    let patch = delta.agents[0].patch.as_ref().unwrap();
    assert!(matches!(patch.state, AgentPatchState::Borrowed(_)));
    let encoded = serde_json::to_vec(&delta).unwrap();
    let json: serde_json::Value = serde_json::from_slice(&encoded).unwrap();
    assert!(json["agents"][0].get("state").is_none());
    assert!(json["agents"][0]["patch"]["state"].is_array());
    assert_eq!(
        json["agents"][after.agents.len() - 1]["state"]["memories"]
            .as_array()
            .unwrap()
            .len(),
        4
    );

    let mut malformed = json.clone();
    malformed["agents"][0]["patch"]["lists"]["memories"]["remove"] = u64::MAX.into();
    let original = serde_json::to_vec(&previous).unwrap();
    assert!(serde_json::from_value::<TurnDelta<'static>>(malformed)
        .unwrap()
        .apply(&mut previous)
        .is_err());
    assert_eq!(serde_json::to_vec(&previous).unwrap(), original);

    let mut malformed = json.clone();
    malformed["agents"][0]["patch"]["state"][8] = serde_json::json!([["extra", 1.0]]);
    assert!(serde_json::from_value::<TurnDelta<'static>>(malformed)
        .unwrap()
        .apply(&mut previous)
        .is_err());
    assert_eq!(serde_json::to_vec(&previous).unwrap(), original);

    let mut legacy = json;
    for update in legacy["agents"].as_array_mut().unwrap() {
        if let Some(state) = update.get_mut("patch").and_then(|v| v.get_mut("state")) {
            let agent: Agent = serde_json::from_value(state.take()).unwrap();
            *state = serde_json::to_value(agent).unwrap();
        }
    }
    let mut from_legacy = previous.clone();
    serde_json::from_value::<TurnDelta<'static>>(legacy)
        .unwrap()
        .apply(&mut from_legacy)
        .unwrap();
    assert_eq!(
        serde_json::to_vec(&from_legacy).unwrap(),
        serde_json::to_vec(&after).unwrap()
    );

    let mut direct = previous.clone();
    TurnDelta::with_baseline(&anchor, &after, Some(&baseline))
        .unwrap()
        .apply(&mut direct)
        .unwrap();
    assert_eq!(
        serde_json::to_vec(&direct).unwrap(),
        serde_json::to_vec(&after).unwrap()
    );

    serde_json::from_slice::<TurnDelta<'static>>(&encoded)
        .unwrap()
        .apply(&mut previous)
        .unwrap();
    assert_eq!(
        serde_json::to_vec(&previous).unwrap(),
        serde_json::to_vec(&after).unwrap()
    );
    baseline.advance(&delta);
    let anchor = SaveAnchor::capture(&after);
    after.turn += 1;
    let unchanged = TurnDelta::with_baseline(&anchor, &after, Some(&baseline)).unwrap();
    let json = serde_json::to_value(unchanged).unwrap();
    assert!(json["agents"]
        .as_array()
        .unwrap()
        .iter()
        .all(|agent| agent["patch"]["lists"].as_object().unwrap().is_empty()));
}

#[test]
fn positional_agent_state_matches_the_named_projection() {
    let mut world = World::founding(7);
    let anchor = SaveAnchor::capture(&world);
    let baseline = TurnSaveBaseline::capture(&world);
    world.turn += 1;
    let agent = &mut world.agents[0];
    agent.food = 1;
    agent.hunger = 2;
    agent.starving_turns = 3;
    agent.standing = -0.0;
    agent.born_turn = 10;
    agent.generation = 11;
    agent.parents = vec!["first parent".into(), "second parent".into()];
    agent.water = 12;
    agent.wood = 13;
    agent.herbs = 14;
    agent.tools = 15;
    agent.coin = 16;
    agent.thirst = 17;
    agent.energy = 18;
    agent.warmth = 19;
    agent.health = 20;
    agent.stress = 20.125;
    agent.hope = 21.25;
    agent.devotion = 22.5;
    agent.current_goal = "current".into();
    agent.explicit_goal = Some("explicit".into());
    agent.motive = Some("intent".into());
    agent.opinion = 0.25;
    agent.partner = Some("partner".into());
    agent.reflection_poignancy = 23.75;
    agent.evicted_memories = 24;
    agent.record_fact("subject", "archived value", 1, 0.5);
    let expected = serde_json::to_value(agent.save_copy()).unwrap();
    let delta = TurnDelta::with_baseline(&anchor, &world, Some(&baseline)).unwrap();
    let encoded = serde_json::to_value(delta).unwrap();
    let row = &encoded["agents"][0]["patch"]["state"];
    assert_eq!(
        row.as_array().unwrap().len(),
        expected.as_object().unwrap().len()
    );
    let decoded: Agent = serde_json::from_value(row.clone()).unwrap();
    assert_eq!(decoded.standing.to_bits(), (-0.0_f32).to_bits());
    assert_eq!(serde_json::to_value(decoded).unwrap(), expected);
}

#[test]
fn patch_checks_nonfinite_values_in_changed_lists() {
    let mut world = World::founding(7);
    let anchor = SaveAnchor::capture(&world);
    let baseline = TurnSaveBaseline::capture(&world);
    world.turn += 1;
    world.agents[0].trust[0].1 = f32::NAN;
    let delta = TurnDelta::with_baseline(&anchor, &world, Some(&baseline)).unwrap();
    assert!(!delta.finite());
}

#[test]
fn baseline_requires_a_valid_replacement_for_inherited_nonfinite_values() {
    let mut world = World::founding(7);
    world.agents[0].trust[0].1 = f32::INFINITY;
    let anchor = SaveAnchor::capture(&world);
    let mut baseline = TurnSaveBaseline::capture(&world);
    world.turn += 1;
    let invalid = TurnDelta::with_baseline(&anchor, &world, Some(&baseline)).unwrap();
    assert!(!invalid.finite());
    assert!(invalid.agents[0].state.is_some());

    world.agents[0].trust[0].1 = 2.0;
    let repaired = TurnDelta::with_baseline(&anchor, &world, Some(&baseline)).unwrap();
    assert!(repaired.finite());
    assert!(repaired.agents[0].state.is_some());
    baseline.advance(&repaired);
    let anchor = SaveAnchor::capture(&world);
    world.turn += 1;
    let next = TurnDelta::with_baseline(&anchor, &world, Some(&baseline)).unwrap();
    assert!(next.agents[0].patch.is_some());
}
