use super::*;
use society_sim::{Agent, Memory, Promise};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// Temporary directory that removes itself.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "society-persist-{}-{}-{n}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn append_fixture(path: &Path, size: u32, bytes: &[u8]) {
    let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
    file.write_all(&size.to_le_bytes()).unwrap();
    file.write_all(&(!size).to_le_bytes()).unwrap();
    file.write_all(&crc32fast::hash(bytes).to_le_bytes())
        .unwrap();
    file.write_all(bytes).unwrap();
}

fn frame_flags(path: &Path, start: u64) -> u32 {
    use std::io::Read as _;

    let mut file = fs::File::open(path).unwrap();
    file.seek(io::SeekFrom::Start(start)).unwrap();
    let mut word = [0; 4];
    file.read_exact(&mut word).unwrap();
    u32::from_le_bytes(word) & (compact::PACKED_FLAG | compact::DICTIONARY_FLAG)
}

#[test]
fn dictionary_starts_again_after_a_raw_turn_or_a_new_checkpoint() {
    let dir = TempDir::new();
    let path = dir.join("dictionary-boundaries.save");
    let mut world = World::founding(7);
    let mut writer = SaveWriter {
        incremental: true,
        ..SaveWriter::default()
    };
    writer.checkpoint(&world, &path).unwrap();
    for (index, expected) in [
        compact::PACKED_FLAG,
        compact::PACKED_FLAG | compact::DICTIONARY_FLAG,
        0,
        compact::PACKED_FLAG,
        compact::PACKED_FLAG | compact::DICTIONARY_FLAG,
    ]
    .into_iter()
    .enumerate()
    {
        let start = fs::metadata(&path).unwrap().len();
        let anchor = writer.capture(&world).unwrap();
        society_sim::step(&mut world).unwrap();
        if index == 2 {
            let mut event = world.events.last().unwrap().into_owned();
            event.text = "x".repeat(compact::MAX_PACKED_PLAIN as usize).into();
            world.push_event(event);
        }
        writer.turn(&world, &path, Some(&anchor)).unwrap();
        assert_eq!(frame_flags(&path, start), expected);
    }
    assert_eq!(
        serde_json::to_vec(&load(&path).unwrap().unwrap()).unwrap(),
        serde_json::to_vec(&world).unwrap()
    );

    writer.checkpoint(&world, &path).unwrap();
    let start = fs::metadata(&path).unwrap().len();
    let anchor = writer.capture(&world).unwrap();
    society_sim::step(&mut world).unwrap();
    writer.turn(&world, &path, Some(&anchor)).unwrap();
    assert_eq!(frame_flags(&path, start), compact::PACKED_FLAG);
    assert_eq!(
        serde_json::to_vec(&load(&path).unwrap().unwrap()).unwrap(),
        serde_json::to_vec(&world).unwrap()
    );
}

#[test]
fn complete_dictionary_frame_without_its_predecessor_is_rejected() {
    let dir = TempDir::new();
    let path = dir.join("orphan-dictionary.save");
    let mut world = World::founding(7);
    let mut writer = SaveWriter {
        incremental: true,
        ..SaveWriter::default()
    };
    writer.checkpoint(&world, &path).unwrap();
    let anchor = writer.capture(&world).unwrap();
    society_sim::step(&mut world).unwrap();
    let bytes = serde_json::to_vec(&TurnDelta::between(&anchor, &world).unwrap()).unwrap();
    let packed = lz4_flex::block::compress_prepend_size(&bytes);
    append_fixture(
        &path,
        u32::try_from(packed.len()).unwrap() | compact::PACKED_FLAG | compact::DICTIONARY_FLAG,
        &packed,
    );
    assert!(matches!(
        load(&path).unwrap_err(),
        SaveError::Corrupt { reason, .. } if reason.contains("no packed predecessor")
    ));
}

#[test]
fn incremental_turns_reopen_with_exact_history_and_census() {
    let dir = TempDir::new();
    let path = dir.join("village.save");
    let mut world = World::founding(7);
    while (world.town.wards().is_empty() || world.turn % 144 != 141) && world.turn < 3000 {
        society_sim::step(&mut world).unwrap();
    }
    assert_ne!(world.town.wards(), []);
    let year = world.town.census_year();
    let mut writer = SaveWriter {
        incremental: true,
        ..SaveWriter::default()
    };
    writer.checkpoint(&world, &path).unwrap();
    let initial_size = fs::metadata(&path).unwrap().len();
    let mut previous_event_count = world.events.len();
    for _ in 0..20 {
        let anchor = writer.capture(&world).unwrap();
        society_sim::step(&mut world).unwrap();
        writer.turn(&world, &path, Some(&anchor)).unwrap();
        assert!(world.events.len() > previous_event_count);
        previous_event_count = world.events.len();
    }
    assert!(world.town.census_year() > year);
    assert!(fs::metadata(&path).unwrap().len() < initial_size * 2);
    let mut loaded = load(&path).unwrap().unwrap();
    assert_eq!(
        serde_json::to_vec(&world).unwrap(),
        serde_json::to_vec(&loaded).unwrap()
    );
    let expected = society_sim::step(&mut world).unwrap();
    let actual = society_sim::step(&mut loaded).unwrap();
    assert_eq!(
        serde_json::to_vec(&expected).unwrap(),
        serde_json::to_vec(&actual).unwrap()
    );
}

#[test]
fn incomplete_compact_tail_is_discarded_before_appending_again() {
    let dir = TempDir::new();
    let path = dir.join("interrupted.save");
    let mut world = World::founding(7);
    let mut writer = SaveWriter {
        incremental: true,
        ..SaveWriter::default()
    };
    writer.checkpoint(&world, &path).unwrap();
    let anchor = writer.capture(&world).unwrap();
    society_sim::step(&mut world).unwrap();
    writer.turn(&world, &path, Some(&anchor)).unwrap();
    let end = fs::metadata(&path).unwrap().len();
    {
        let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
        let length = 1024_u32 | compact::PACKED_FLAG | compact::DICTIONARY_FLAG;
        file.write_all(&length.to_le_bytes()).unwrap();
        file.write_all(&(!length).to_le_bytes()).unwrap();
        file.write_all(&[0; 5]).unwrap();
    }
    let (mut loaded, mut writer) = open(&path).unwrap().unwrap();
    assert_eq!(world.turn, loaded.turn);
    assert_eq!(
        serde_json::to_vec(&world).unwrap(),
        serde_json::to_vec(&loaded).unwrap()
    );
    let anchor = writer.capture(&loaded).unwrap();
    society_sim::step(&mut loaded).unwrap();
    writer.turn(&loaded, &path, Some(&anchor)).unwrap();
    assert_eq!(frame_flags(&path, end), compact::PACKED_FLAG);
    assert_eq!(load(&path).unwrap().unwrap().turn, 2);
    assert!(fs::metadata(&path).unwrap().len() > end);
}

#[test]
fn a_failed_append_keeps_the_agent_baseline_for_retry() {
    let dir = TempDir::new();
    let path = dir.join("retry.save");
    let mut world = World::founding(7);
    let mut writer = SaveWriter {
        incremental: true,
        ..SaveWriter::default()
    };
    writer.checkpoint(&world, &path).unwrap();
    let anchor = writer.capture(&world).unwrap();
    society_sim::step(&mut world).unwrap();
    writer.turn(&world, &path, Some(&anchor)).unwrap();
    let end = fs::metadata(&path).unwrap().len();
    let anchor = writer.capture(&world).unwrap();
    world.agents[0].trust[0].1 = -0.0;
    world.agents[0]
        .line_ledger
        .push((world.turn, "retry this line".into()));
    world.turn += 1;
    // A conflicting extended file fails the cursor check before the write.
    let outside = fs::OpenOptions::new().write(true).open(&path).unwrap();
    outside.set_len(end + 1).unwrap();
    assert!(writer.turn(&world, &path, Some(&anchor)).is_err());
    outside.set_len(end).unwrap();
    writer.turn(&world, &path, Some(&anchor)).unwrap();
    assert_eq!(
        frame_flags(&path, end),
        compact::PACKED_FLAG | compact::DICTIONARY_FLAG
    );
    assert_eq!(
        serde_json::to_vec(&world).unwrap(),
        serde_json::to_vec(&load(&path).unwrap().unwrap()).unwrap()
    );
}

#[test]
fn a_corrupt_complete_compact_frame_is_a_load_error() {
    let dir = TempDir::new();
    let path = dir.join("corrupt.save");
    let mut world = World::founding(7);
    let mut writer = SaveWriter {
        incremental: true,
        ..SaveWriter::default()
    };
    writer.checkpoint(&world, &path).unwrap();
    let anchor = writer.capture(&world).unwrap();
    society_sim::step(&mut world).unwrap();
    let end_of_checkpoint = fs::metadata(&path).unwrap().len();
    let delta = TurnDelta::between(&anchor, &world).unwrap();
    let payload = serde_json::to_vec(&delta).unwrap();
    append_fixture(&path, u32::try_from(payload.len()).unwrap(), &payload);
    assert_eq!(load(&path).unwrap().unwrap().turn, 1);
    let digit = payload
        .windows(br#""day":0"#.len())
        .position(|w| w == br#""day":0"#)
        .unwrap()
        + br#""day":"#.len();
    let offset = end_of_checkpoint + 12 + digit as u64;
    let mut file = fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.seek(io::SeekFrom::Start(offset)).unwrap();
    file.write_all(b"1").unwrap();
    let err = load(&path).unwrap_err();
    assert!(matches!(err, SaveError::Corrupt { reason, .. } if reason.contains("checksum")));
}

#[test]
fn an_oversized_decoded_record_is_rejected_even_with_a_valid_checksum() {
    let dir = TempDir::new();
    let path = dir.join("invalid-decoded-size.save");
    let mut writer = SaveWriter {
        incremental: true,
        ..SaveWriter::default()
    };
    writer.checkpoint(&World::founding(7), &path).unwrap();
    let mut payload = Vec::from((compact::MAX_PACKED_PLAIN + 1).to_le_bytes());
    payload.push(0);
    append_fixture(&path, 5 | compact::PACKED_FLAG, &payload);
    let err = load(&path).unwrap_err();
    assert!(
        matches!(err, SaveError::Corrupt { reason, .. } if reason.contains("decoded save record length"))
    );
}

#[test]
fn a_second_writer_cannot_replace_a_newer_compact_checkpoint() {
    let dir = TempDir::new();
    let path = dir.join("competing.save");
    let mut world = World::founding(7);
    let mut first = SaveWriter {
        incremental: true,
        ..SaveWriter::default()
    };
    first.checkpoint(&world, &path).unwrap();
    let (stale, mut second) = open(&path).unwrap().unwrap();
    let anchor = first.capture(&world).unwrap();
    society_sim::step(&mut world).unwrap();
    first.turn(&world, &path, Some(&anchor)).unwrap();
    assert!(second.checkpoint(&stale, &path).is_err());
    assert_eq!(load(&path).unwrap().unwrap().turn, world.turn);
}

/// A world that differs from the founding in every field the observer can
/// see: turn, day, weather, halt, trust, promises, scars, events, lineage.
fn lived_in_world(seed: u64) -> World {
    let mut w = World::founding(seed);
    w.turn = 31;
    w.day = 2;
    w.weather = 1.37;
    w.morale_bias = 0.17;
    w.halted = Some("the last villager died".into());
    w.agent_mut("Ada").unwrap().food = 3;
    w.agent_mut("Ada").unwrap().hunger = 0;
    w.agent_mut("Ada")
        .unwrap()
        .adopt_explicit_goal("raise the granary roof");
    w.agent_mut("Ada").unwrap().set_trust("Bo", 0.35);
    w.agent_mut("Bo").unwrap().promise = Some(Promise {
        to: "Ada".into(),
        text: "half my grain".into(),
        made_turn: 20,
        kept: None,
    });
    w.agent_mut("Bo")
        .unwrap()
        .remember(Memory::scar(9, "You watched Cor starve."));
    let names: Vec<String> = w.agents.iter().map(|a| a.name.clone()).collect();
    let mut child = Agent::new(
        "Ash",
        "cautious; anxious",
        Place::Hut,
        2,
        1,
        27,
        1,
        vec!["Ada".into(), "Bo".into()],
        &names,
    );
    child.set_trust("Ada", 3.25);
    w.agents.push(child);
    w.place_state_mut(Place::Granary).food = 11;
    w.place_state_mut(Place::Market).owner = Some("Sable".into());
    w.push_event(Event {
        turn: 30,
        actor: "Tam".into(),
        place: Place::Woods,
        kind: EventKind::Birth,
        action: "birth".into(),
        text: "Ash was born to Ada and Bo.".into(),
        spoken: false,
        social: None,
        intensity: Some(3.5),
        grounded: None,
        divine: false,
    });
    w
}

fn json(w: &World) -> serde_json::Value {
    serde_json::to_value(w).unwrap()
}

#[test]
fn round_trip_preserves_every_observable_field() {
    let dir = TempDir::new();
    let path = dir.join("village.json");
    let world = lived_in_world(7);
    save(&world, &path).unwrap();

    let loaded = load(&path).unwrap().expect("a village");
    assert_eq!(json(&loaded), json(&world));
    assert_eq!(loaded.halted.as_deref(), Some("the last villager died"));
    assert_eq!(loaded.agent("Ash").unwrap().parents, vec!["Ada", "Bo"]);
    assert_eq!(loaded.agent("Ash").unwrap().generation, 1);
}

#[test]
fn a_loaded_village_continues_like_the_uninterrupted_one() {
    use society_sim::{apply, Intent, SocialAct};

    let script = |w: &mut World| {
        let intent = Intent::parse("go:market", Place::Granary).unwrap();
        apply(w, "Ada", &intent, "", SocialAct::None);
        let intent = Intent::parse("speak", Place::Market).unwrap();
        apply(w, "Nell", &intent, "the grain is short", SocialAct::Gossip);
        w.settle();
    };

    let dir = TempDir::new();
    let path = dir.join("village.json");
    let mut uninterrupted = World::founding(41);
    // Start just before a day boundary so the settlement below consumes
    // the RNG for weather: equal outcomes then prove the RNG state itself
    // survived, not just the visible fields.
    uninterrupted.turn = 10;
    save(&uninterrupted, &path).unwrap();
    let mut resumed = load(&path).unwrap().unwrap();

    for _ in 0..3 {
        script(&mut uninterrupted);
        script(&mut resumed);
    }
    assert_eq!(resumed.turn, 13, "the script crosses a day boundary");
    assert!(resumed.day > 0);
    assert_eq!(json(&resumed), json(&uninterrupted));
}

#[test]
fn absent_save_yields_a_fresh_founding_at_the_requested_seed() {
    let dir = TempDir::new();
    let path = dir.join("nothing.json");
    assert!(load(&path).unwrap().is_none());
    let (world, resumed) = load_or_found(&path, 99).unwrap();
    assert!(!resumed);
    assert_eq!(world.seed, 99);
    assert_eq!(world.turn, 0);
    assert_eq!(world.living().count(), 9);
}

#[test]
fn an_existing_save_wins_over_the_seed() {
    let dir = TempDir::new();
    let path = dir.join("village.json");
    let mut world = World::founding(5);
    world.turn = 17;
    save(&world, &path).unwrap();

    let (loaded, resumed) = load_or_found(&path, 1234).unwrap();
    assert!(resumed);
    assert_eq!(loaded.seed, 5);
    assert_eq!(loaded.turn, 17);
}

#[test]
fn corrupt_save_fails_loudly_and_names_the_path() {
    let dir = TempDir::new();
    let path = dir.join("broken.json");
    fs::write(&path, b"{not a world").unwrap();
    let err = load(&path).unwrap_err();
    let text = err.to_string();
    assert!(text.contains(&path.display().to_string()), "{text}");
    assert!(matches!(err, SaveError::Corrupt { .. }));
    // No fallback was written.
    assert_eq!(fs::read(&path).unwrap(), b"{not a world");
}

#[test]
fn portable_envelope_accepts_world_before_version() {
    let dir = TempDir::new();
    let path = dir.join("ordered.json");
    let world = World::founding(7);
    let json_world = serde_json::to_string(&world).unwrap();
    fs::write(
        &path,
        format!("{{\"world\":{json_world}, \"version\":{SAVE_VERSION}}}"),
    )
    .unwrap();
    let loaded = load(&path).unwrap().unwrap();
    assert_eq!(
        serde_json::to_vec(&loaded).unwrap(),
        serde_json::to_vec(&world).unwrap()
    );
}

#[test]
fn wrong_version_fails_loudly_and_names_the_path() {
    let dir = TempDir::new();
    let path = dir.join("future.json");
    fs::write(&path, br#"{"version": 99, "world": {}}"#).unwrap();
    let err = load(&path).unwrap_err();
    let text = err.to_string();
    assert!(text.contains(&path.display().to_string()), "{text}");
    assert!(text.contains("99"), "{text}");
    match err {
        SaveError::Version {
            found, expected, ..
        } => {
            assert_eq!(found, 99);
            assert_eq!(expected, SAVE_VERSION);
        },
        other => panic!("wrong error: {other}"),
    }
}

#[test]
fn an_unwritable_world_never_replaces_a_good_save() {
    let dir = TempDir::new();
    let path = dir.join("village.json");
    let good = lived_in_world(11);
    save(&good, &path).unwrap();
    let before = fs::read(&path).unwrap();

    // NaN cannot survive the JSON round trip: saved as null it would fail
    // to load as an f32, so the save is refused before the target moves.
    let mut broken = good.clone();
    broken.weather = f32::NAN;
    let err = save(&broken, &path).unwrap_err();
    assert!(matches!(err, SaveError::Unwritable { .. }), "{err}");

    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(json(&load(&path).unwrap().unwrap()), json(&good));
    assert!(
        !temp_path(&path).exists(),
        "no partial temp file left behind"
    );
}

#[test]
fn a_nonfinite_historical_fact_does_not_replace_a_valid_snapshot() {
    let dir = TempDir::new();
    let path = dir.join("village.json");
    let mut world = lived_in_world(11);
    save(&world, &path).unwrap();
    let before = fs::read(&path).unwrap();
    let tick = world.turn;
    world.agents[0].record_fact("test", "invalid confidence", tick, f32::INFINITY);
    assert!(matches!(
        save(&world, &path),
        Err(SaveError::Unwritable { .. })
    ));
    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(!temp_path(&path).exists());
}

/// An atomic replacement of a larger save carries only the new world.
#[test]
fn a_shrinking_village_saves_exactly_its_own_bytes() {
    let dir = TempDir::new();
    let path = dir.join("village.json");
    let mut big = lived_in_world(29);
    for i in 0..40 {
        big.push_event(Event {
            turn: 30,
            actor: format!("Villager {i}").into(),
            place: Place::Market,
            kind: EventKind::Speech,
            action: "speak".into(),
            text: "a long line that makes the save longer than the next one"
                .repeat(8)
                .into(),
            spoken: true,
            social: Some("gossip".into()),
            intensity: Some(1.0),
            grounded: Some(1.0),
            divine: false,
        });
    }
    save(&big, &path).unwrap();
    let big_len = fs::metadata(&path).unwrap().len();

    let small = World::founding(29);
    save(&small, &path).unwrap();
    assert!(fs::metadata(&path).unwrap().len() < big_len);
    assert_eq!(json(&load(&path).unwrap().unwrap()), json(&small));

    // Saving over the same file again reuses the hint and must stay exact.
    save(&small, &path).unwrap();
    assert_eq!(json(&load(&path).unwrap().unwrap()), json(&small));
}

#[test]
fn save_creates_the_data_directory() {
    let dir = TempDir::new();
    let path = dir.join("nested/data/village.json");
    save(&World::founding(3), &path).unwrap();
    assert!(path.exists());
}

#[test]
fn clear_removes_the_save_and_reports_what_it_did() {
    let dir = TempDir::new();
    let path = dir.join("village.json");
    assert!(!clear(&path).unwrap(), "nothing to remove yet");
    save(&World::founding(13), &path).unwrap();
    assert!(clear(&path).unwrap());
    assert!(load(&path).unwrap().is_none());
    assert!(!clear(&path).unwrap());
}

#[test]
fn a_reset_is_visible_in_the_new_world() {
    let mut w = World::founding(17);
    let before = w.events.len();
    mark_reset(&mut w, "the observer discarded the village");
    let e = w.events.last().unwrap();
    assert_eq!(e.kind, EventKind::Divine);
    assert!(e.divine);
    assert_eq!(w.events.len(), before + 1);
}

#[test]
fn a_halted_village_reloads_halted() {
    let dir = TempDir::new();
    let path = dir.join("village.json");
    let mut w = World::founding(19);
    w.halt("the last villager died");
    save(&w, &path).unwrap();
    let loaded = load(&path).unwrap().unwrap();
    assert_eq!(loaded.halted.as_deref(), Some("the last villager died"));
}

#[test]
fn inspect_summarizes_saved_village_metadata() {
    let dir = TempDir::new();
    let path = dir.join("village.json");
    assert!(inspect(&path).unwrap().is_none());

    let w = lived_in_world(23);
    save(&w, &path).unwrap();
    let summary = inspect(&path).unwrap().expect("save summary");
    assert_eq!(summary.seed, 23);
    assert_eq!(summary.turn, 31);
    assert_eq!(summary.day, 2);
    assert_eq!(summary.halted.as_deref(), Some("the last villager died"));
}
