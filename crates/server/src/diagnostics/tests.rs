use super::storage::{append_synced, open_append, segment_number, segment_path, slot_path, unwind};
use super::*;

fn tmp(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("society-diag-{}-{}", std::process::id(), prefix));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn rec(turn: u64) -> TurnRecord {
    TurnRecord {
        turn,
        day: turn / 12,
        agents: Vec::new(),
        births: Vec::new(),
        summary: society_sim::turn::TurnSummary::default(),
    }
}

#[test]
fn borrowed_journal_writer_preserves_the_owned_wire_bytes() {
    let dir = tmp("borrowed-entry-bytes");
    let save = dir.join("v.json");
    let mut world = society_sim::World::founding(7);
    let mut record = society_sim::step(&mut world).unwrap();
    record.agents[0].intensity = Some(-0.0);
    record.agents[0].confidence = Some(f32::from_bits(1));
    let context = Context {
        session_id: "test-session".into(),
        operation_id: Some("test-operation".into()),
        ..Context::default()
    };
    append_turn_context(&save, 7, &record, "test-build", 2, context.clone()).unwrap();
    let written = fs::read(journal_path(&save)).unwrap();
    let read: JournalEntry = serde_json::from_slice(&written).unwrap();
    let mut expected = serde_json::to_vec(&JournalEntry {
        context,
        journal_version: JOURNAL_VERSION,
        build: "test-build".into(),
        save_version: 2,
        seed: 7,
        turn: record.turn,
        day: record.day,
        wall_time: read.wall_time,
        record,
    })
    .unwrap();
    expected.push(b'\n');
    assert_eq!(written, expected);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn append_buffer_stays_bounded_and_recovers_after_a_failed_batch() {
    let dir = tmp("failed-append-buffer");
    let save = dir.join("v.json");
    let context = Context::default();
    append_audit(
        &save,
        "valid_large_row",
        0,
        json!("x".repeat(RETAINED_APPEND_CAPACITY + 128)),
    )
    .unwrap();
    assert!(FILE_LOCK.lock().unwrap().capacity() <= RETAINED_APPEND_CAPACITY);
    let before = fs::read(audit_path(&save)).unwrap();
    let error = append_audit_batch(
        &save,
        [
            ("first_row_of_failed_batch", 1, json!({})),
            (
                "oversized_row",
                1,
                json!("x".repeat(usize::try_from(MAX_LINE_BYTES).unwrap())),
            ),
        ],
        &context,
    )
    .unwrap_err();
    assert_eq!(error, "diagnostics entry exceeds evidence limit");
    assert!(FILE_LOCK.lock().unwrap().capacity() <= RETAINED_APPEND_CAPACITY);
    assert_eq!(fs::read(audit_path(&save)).unwrap(), before);

    append_turn(&save, 7, &rec(1), "test", 2).unwrap();
    append_audit(&save, "after_failure", 2, json!({"saved": true})).unwrap();
    let audit = scan_audit(&save, 10);
    assert_eq!(audit.corrupt_lines, 0);
    assert_eq!(
        audit
            .entries
            .iter()
            .map(|row| row.action.as_str())
            .collect::<Vec<_>>(),
        ["valid_large_row", "after_failure"]
    );
    let journal = scan_journal(&save, 0, 10);
    assert_eq!(journal.corrupt_lines, 0);
    assert_eq!(journal.entries.len(), 1);
    assert_eq!(journal.entries[0].record.turn, 1);
    fs::remove_dir_all(dir).unwrap();
}

/// A save name that is not UTF-8 must still name its own segments; matching
/// on `to_str` returned `None` and silently narrowed history to the head.
#[cfg(unix)]
#[test]
fn segment_number_matches_a_non_utf8_save_name() {
    use std::os::unix::ffi::OsStrExt as _;
    let head = Path::new(std::ffi::OsStr::from_bytes(b"v\xff.json.journal.jsonl"));
    let segment = Path::new(std::ffi::OsStr::from_bytes(b"v\xff.json.journal.2.jsonl"));
    assert_eq!(segment_number(head, segment), Some(2));
    let unrelated = Path::new(std::ffi::OsStr::from_bytes(b"notes.2.jsonl"));
    assert_eq!(segment_number(head, unrelated), None);
}

/// A directory where a segment belongs must not wedge rotation: it can be
/// renamed but never removed by `remove_file`, so it would climb the slots and
/// fail every append once it reached the parked path.
#[test]
fn rotation_retires_a_foreign_directory_in_a_slot_and_at_the_park() {
    let dir = tmp("rotation-directory");
    let save = dir.join("v.json");
    let head = journal_path(&save);
    let two = segment_path(&head, "journal", 2);
    let parked = slot_path(&head, "journal", "parked");
    fs::create_dir_all(two.join("nested")).unwrap();
    fs::write(two.join("nested/notes.txt"), b"foreign\n").unwrap();
    fs::create_dir_all(parked.join("nested")).unwrap();
    append_turn(&save, 7, &rec(0), "test", 1).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&head)
        .unwrap()
        .set_len(JOURNAL_ROTATE_BYTES)
        .unwrap();
    append_turn(&save, 7, &rec(1), "test", 1).unwrap();
    assert!(!two.exists(), "the foreign directory must not be shifted");
    assert!(!parked.exists(), "the parked directory must be retired");
    assert!(segment_path(&head, "journal", 1).exists());
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn a_full_read_only_head_rotates_before_the_append() {
    let dir = tmp("rotation-read-only-head");
    let head = journal_path(&dir.join("village.soc"));
    let previous = b"{\"turn\":1}\n";
    fs::write(&head, previous).unwrap();
    let original_permissions = fs::metadata(&head).unwrap().permissions();
    let mut read_only = original_permissions.clone();
    read_only.set_readonly(true);
    fs::set_permissions(&head, read_only).unwrap();

    if fs::OpenOptions::new().append(true).open(&head).is_err() {
        assert!(append_jsonl(&head, &json!({"turn": 2}), 1024, "journal").is_err());
    }
    let result = append_jsonl(&head, &json!({"turn": 2}), previous.len() as u64, "journal");
    let rotated = segment_path(&head, "journal", 1);
    fs::set_permissions(
        if rotated.exists() { &rotated } else { &head },
        original_permissions,
    )
    .unwrap();
    result.unwrap();
    assert_eq!(fs::read(&rotated).unwrap(), previous);
    assert_eq!(fs::read(&head).unwrap(), b"{\"turn\":2}\n");
    fs::remove_dir_all(dir).unwrap();
}

/// A padded slot name is a foreign artifact, like the server assumes when it
/// only ever writes canonical decimals.
#[test]
fn segment_number_ignores_a_padded_slot_name() {
    let head = Path::new("journal.jsonl");
    assert_eq!(segment_number(head, Path::new("journal.2.jsonl")), Some(2));
    assert_eq!(segment_number(head, Path::new("journal.02.jsonl")), None);
    assert_eq!(segment_number(head, Path::new("journal.jsonl.jsonl")), None);
}

/// A rotation that fails after shifting puts every renamed segment back.
#[test]
fn a_failed_rotation_unwinds_its_renames() {
    let dir = tmp("rotation-unwind");
    let head = dir.join("journal.jsonl");
    let one = dir.join("journal.1.jsonl");
    let two = dir.join("journal.2.jsonl");
    let three = dir.join("journal.3.jsonl");
    let four = dir.join("journal.4.jsonl");
    // The state a half-done chain leaves: 3→4, 2→3 and 1→2 already ran.
    fs::write(&four, b"old3\n").unwrap();
    fs::write(&three, b"old2\n").unwrap();
    fs::write(&two, b"old1\n").unwrap();
    fs::write(&one, b"head\n").unwrap();
    unwind(&[
        (three.clone(), four.clone()),
        (two.clone(), three.clone()),
        (one.clone(), two.clone()),
    ]);
    assert_eq!(fs::read(&one).unwrap(), b"old1\n");
    assert_eq!(fs::read(two).unwrap(), b"old2\n");
    assert_eq!(fs::read(three).unwrap(), b"old3\n");
    assert!(!four.exists());
    assert!(!head.exists());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn journal_bytes_count_every_retained_segment() {
    let dir = tmp("journal-bytes");
    let save = dir.join("v.json");
    let head = journal_path(&save);
    fs::write(&head, b"head\n").unwrap();
    fs::write(segment_path(&head, "journal", 1), b"one\n").unwrap();
    fs::write(segment_path(&head, "journal", 2), b"two\n").unwrap();
    assert_eq!(journal_bytes(&save), 5 + 4 + 4);
    fs::remove_dir_all(dir).unwrap();
}

/// A rotation that cannot rename must not delete what it was going to
/// retire: the oldest segment stays until a rotation actually replaces it.
#[cfg(unix)]
#[test]
fn failed_rotation_keeps_the_oldest_segment() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tmp("rotation-failure");
    let save = dir.join("v.json");
    let head = journal_path(&save);
    let oldest = segment_path(&head, "journal", RETAINED_SEGMENTS);
    fs::write(&oldest, b"oldest\n").unwrap();
    append_turn(&save, 7, &rec(0), "test", 1).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&head)
        .unwrap()
        .set_len(JOURNAL_ROTATE_BYTES)
        .unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o500)).unwrap();
    let error = append_turn(&save, 7, &rec(1), "test", 1);
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        error.is_err(),
        "a read-only directory must fail the rotation"
    );
    assert_eq!(fs::read(&oldest).unwrap(), b"oldest\n");
    assert!(head.exists());
    fs::remove_dir_all(dir).unwrap();
}

/// A rotation interrupted after parking its oldest segment restores that
/// segment on the retry instead of shedding an extra one.
#[test]
fn interrupted_rotation_restores_its_parked_segment() {
    let dir = tmp("rotation-parked");
    let save = dir.join("v.json");
    let head = journal_path(&save);
    for n in 1..=RETAINED_SEGMENTS {
        fs::write(segment_path(&head, "journal", n), format!("old{n}\n")).unwrap();
    }
    fs::write(slot_path(&head, "journal", "parked"), b"parked\n").unwrap();
    append_turn(&save, 7, &rec(0), "test", 1).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&head)
        .unwrap()
        .set_len(JOURNAL_ROTATE_BYTES)
        .unwrap();
    append_turn(&save, 7, &rec(1), "test", 1).unwrap();
    assert!(!slot_path(&head, "journal", "parked").exists());
    assert_eq!(
        rotated_segments(&head).len(),
        RETAINED_SEGMENTS as usize,
        "a rotation restores the parked segment before it retires one"
    );
    assert_eq!(
        fs::read(segment_path(&head, "journal", RETAINED_SEGMENTS)).unwrap(),
        b"old3\n"
    );
    fs::remove_dir_all(dir).unwrap();
}

/// A save whose name is not UTF-8 writes and finds its own segments, and a
/// UTF-8 twin spelled with U+FFFD cannot claim them.
#[cfg(unix)]
#[test]
fn segments_are_matched_by_exact_name_bytes() {
    use std::os::unix::ffi::OsStrExt as _;
    let head = Path::new(std::ffi::OsStr::from_bytes(b"v\xff.json.journal.jsonl"));
    let own = slot_path(head, "journal", "2");
    assert_eq!(own.as_os_str().as_bytes(), b"v\xff.json.journal.2.jsonl");
    assert_eq!(segment_number(head, &own), Some(2));
    let twin = Path::new("v\u{fffd}.json.journal.2.jsonl");
    assert_eq!(segment_number(head, twin), None);
}

/// Whitespace is absence, matching the epoch rule, so a stray space cannot
/// invert an identity filter into "legacy rows only".
#[test]
fn a_blank_identity_filter_is_no_filter() {
    let filter: Filter =
        serde_json::from_value(json!({"world_id": " ", "session_id": "\t"})).unwrap();
    assert!(filter.is_empty());
}

#[test]
fn a_rejected_inject_keeps_the_submitted_word() {
    let summary = inject_summary("whispr", Some("Ada"), None, None);
    assert_eq!(summary["kind"], "unknown");
    assert_eq!(summary["submitted_kind"], "whispr");
    assert!(inject_summary("gift", Some("Ada"), None, None)
        .get("submitted_kind")
        .is_none());
}

#[test]
fn compare_records_checks_the_day_counter() {
    let a = rec(3);
    let mut b = rec(3);
    b.day += 1;
    assert!(compare_records(&a, &b).is_some_and(|reason| reason.contains("day")));
}

#[test]
fn verify_rejects_a_non_ascending_slice() {
    let entries: Vec<JournalEntry> = [0, 2, 1]
        .into_iter()
        .map(|turn| JournalEntry {
            context: Context::default(),
            journal_version: JOURNAL_VERSION,
            build: "test".into(),
            save_version: crate::persistence::SAVE_VERSION,
            seed: 7,
            turn,
            day: 0,
            wall_time: 0,
            record: rec(turn),
        })
        .collect();
    let divergence = verify_journal(&entries).unwrap();
    assert!(divergence.reason.contains("ascending"), "{divergence:?}");
}

/// `/health` reports the journal window without materialising its rows. The
/// window, its oldest turn and the clipping flag must be exactly what the
/// typed reader returns, or the two answers describe different stores.
#[test]
fn journal_growth_reports_the_typed_reader_s_window() {
    let dir = tmp("journal-growth");
    let save = dir.join("v.json");
    for turn in 0..40 {
        append_turn(&save, 7, &rec(turn), "test", 2).unwrap();
    }
    // A torn tail is damage the health report must still count.
    let path = journal_path(&save);
    let mut bytes = fs::read(&path).unwrap();
    bytes.extend_from_slice(b"{\"turn\": 41, ");
    fs::write(&path, &bytes).unwrap();

    for limit in [1, 5, 39, 100] {
        let typed = scan_journal(&save, 0, limit);
        let growth = journal_growth(&save, limit);
        assert_eq!(growth.turns, typed.entries.len(), "limit {limit}");
        assert_eq!(
            growth.oldest_turn,
            typed.entries.iter().map(|e| e.turn).min(),
            "limit {limit}"
        );
        assert_eq!(growth.truncated, typed.truncated, "limit {limit}");
        assert_eq!(growth.corrupt_lines, typed.corrupt_lines, "limit {limit}");
        assert_eq!(growth.files_read, typed.files_read, "limit {limit}");
        assert_eq!(growth.head_missing, typed.head_missing, "limit {limit}");
    }

    fs::remove_file(&path).unwrap();
    let absent = journal_growth(&save, 100);
    assert_eq!(absent.turns, 0);
    assert_eq!(absent.oldest_turn, None);
    assert!(absent.head_missing);
}

#[test]
fn retained_readers_share_byte_limits_but_not_row_validation() {
    let dir = tmp("reader-byte-limits");
    let save = dir.join("v.json");
    let head = journal_path(&save);
    let mut bytes = Vec::new();
    for turn in 0..10 {
        let mut entry = JournalEntry {
            context: Context::default(),
            journal_version: JOURNAL_VERSION,
            build: String::new(),
            save_version: crate::persistence::SAVE_VERSION,
            seed: 7,
            turn,
            day: 0,
            wall_time: 0,
            record: rec(turn),
        };
        let unpadded = serde_json::to_vec(&entry).unwrap().len();
        entry.build = "x".repeat(usize::try_from(MAX_LINE_BYTES).unwrap() - unpadded - 1);
        bytes.extend_from_slice(&serde_json::to_vec(&entry).unwrap());
        bytes.push(b'\n');
    }
    fs::write(&head, bytes).unwrap();
    let typed = scan_journal(&save, 0, 100);
    let growth = journal_growth(&save, 100);
    assert_eq!(
        typed.entries.iter().map(|e| e.turn).collect::<Vec<_>>(),
        vec![2, 3, 4, 5, 6, 7, 8, 9]
    );
    assert!(typed.truncated);
    assert_eq!(typed.corrupt_lines, 0);
    assert_eq!(growth.turns, 8);
    assert_eq!(growth.oldest_turn, Some(2));
    assert!(growth.truncated);
    assert_eq!(growth.corrupt_lines, 0);
    let filtered = scan_journal(&save, 5, 100);
    assert_eq!(
        filtered.entries.iter().map(|e| e.turn).collect::<Vec<_>>(),
        vec![5, 6, 7, 8, 9]
    );
    assert!(!filtered.truncated);
    let empty = scan_journal(&save, 0, 0);
    assert!(empty.entries.is_empty());
    assert!(empty.truncated);
    let empty_growth = journal_growth(&save, 0);
    assert_eq!(empty_growth.turns, 0);
    assert_eq!(empty_growth.oldest_turn, None);
    assert!(empty_growth.truncated);
    // Health validates only a row's turn; history requires the full envelope.
    fs::write(&head, b"{\"turn\":5}\n{\"turn\":\"bad\"}\n").unwrap();
    let typed = scan_journal(&save, 0, 100);
    let growth = journal_growth(&save, 100);
    assert!(typed.entries.is_empty());
    assert_eq!(typed.corrupt_lines, 2);
    assert_eq!(growth.turns, 1);
    assert_eq!(growth.oldest_turn, Some(5));
    assert_eq!(growth.corrupt_lines, 1);
    assert_eq!(growth.files_read, 1);
    assert!(!growth.head_missing);
    assert_eq!(growth.read_errors, 0);
    fs::remove_dir_all(dir).unwrap();
}

/// The window spans rotated segments, so the growth reader has to walk them
/// in the same order as the typed one and drop the same oldest rows.
#[test]
fn journal_growth_matches_the_typed_reader_across_rotated_segments() {
    let dir = tmp("journal-growth-rotated");
    let save = dir.join("v.json");
    let head = journal_path(&save);
    for (slot, turns) in [(1_u32, 0..3_u64), (2, 3..6)] {
        let path = slot_path(&head, "journal", &slot.to_string());
        let mut bytes = Vec::new();
        for turn in turns {
            bytes.extend_from_slice(
                serde_json::to_string(&JournalEntry {
                    context: Context::default(),
                    journal_version: JOURNAL_VERSION,
                    build: "test".into(),
                    save_version: crate::persistence::SAVE_VERSION,
                    seed: 7,
                    turn,
                    day: 0,
                    wall_time: 0,
                    record: rec(turn),
                })
                .unwrap()
                .as_bytes(),
            );
            bytes.push(b'\n');
        }
        fs::write(path, bytes).unwrap();
    }
    for turn in 6..9 {
        append_turn(&save, 7, &rec(turn), "test", 2).unwrap();
    }

    for limit in [1, 2, 4, 8, 100] {
        let typed = scan_journal(&save, 0, limit);
        let growth = journal_growth(&save, limit);
        assert_eq!(growth.turns, typed.entries.len(), "limit {limit}");
        assert_eq!(
            growth.oldest_turn,
            typed.entries.iter().map(|e| e.turn).min(),
            "limit {limit}"
        );
        assert_eq!(growth.truncated, typed.truncated, "limit {limit}");
        assert_eq!(growth.files_read, typed.files_read, "limit {limit}");
        assert_eq!(growth.corrupt_lines, typed.corrupt_lines, "limit {limit}");
    }
}

#[cfg(unix)]
#[test]
fn retained_scan_pins_the_prefix_while_a_writer_appends_and_rotates() {
    let dir = tmp("retained-snapshot");
    let save = dir.join("v.json");
    let head = journal_path(&save);
    for slot in 1..=RETAINED_SEGMENTS {
        fs::write(
            segment_path(&head, "journal", slot),
            format!("{{\"turn\":{}}}\n", RETAINED_SEGMENTS + 1 - slot),
        )
        .unwrap();
    }
    fs::write(&head, b"{\"turn\":5}\n{\"turn\":").unwrap();
    let original_bytes = journal_bytes(&save);
    let mut turns = Vec::new();
    let stats = std::thread::scope(|scope| {
        let (start, wait) = std::sync::mpsc::channel();
        let (done, written) = std::sync::mpsc::channel();
        let write_head = &head;
        scope.spawn(move || {
            wait.recv().unwrap();
            append_jsonl(write_head, &json!({"turn": 6}), u64::MAX, "journal").unwrap();
            append_jsonl(write_head, &json!({"turn": 7}), 1, "journal").unwrap();
            done.send(()).unwrap();
        });
        let mut start = Some(start);
        read_segments(&head, |file, length, line| {
            if let Some(start) = start.take() {
                start.send(()).unwrap();
                written
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap();
            }
            assert!(length.is_some());
            read_lines(file, length, line, |bytes| {
                let Ok(row) = serde_json::from_slice::<Value>(bytes) else {
                    return Line::Corrupt;
                };
                turns.push(row["turn"].as_u64().unwrap());
                Line::Parsed
            })
        })
    });
    assert_eq!(turns, [1, 2, 3, 4, 5]);
    assert_eq!(stats.bytes, original_bytes);
    assert_eq!(stats.corrupt_lines, 1);
    assert_eq!(stats.read_errors, 0);
    let (next, bytes) = journal_growth_with_bytes(&save, 100);
    assert_eq!((next.turns, next.oldest_turn), (6, Some(2)));
    assert_eq!(next.corrupt_lines, 1);
    assert_eq!(bytes, journal_bytes(&save));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_legacy_window_with_extra_segments_keeps_its_complete_retained_order() {
    let dir = tmp("retained-legacy-window");
    let save = dir.join("v.json");
    let head = journal_path(&save);
    for slot in 1..=RETAINED_SEGMENTS + 2 {
        fs::write(segment_path(&head, "journal", slot), format!("{slot}\n")).unwrap();
    }
    fs::write(&head, b"0\n").unwrap();
    let mut segments = Vec::new();
    let stats = read_segments(&head, |file, length, line| {
        assert!(length.is_none());
        read_lines(file, length, line, |bytes| {
            segments.push(serde_json::from_slice::<u32>(bytes).unwrap());
            Line::Parsed
        })
    });
    assert_eq!(
        segments,
        (0..=RETAINED_SEGMENTS + 2).rev().collect::<Vec<_>>()
    );
    assert_eq!(stats.files_read, segments.len());
    assert_eq!(stats.bytes, journal_bytes(&save));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn journal_growth_rechecks_warm_segments_after_external_changes() {
    use std::io::Write as _;

    let dir = tmp("journal-growth-external");
    let save = dir.join("v.json");
    let head = journal_path(&save);
    let archive = segment_path(&head, "journal", 1);
    fs::write(&archive, b"{\"turn\":10}\n").unwrap();
    fs::write(&head, b"{\"turn\":50}\n").unwrap();
    let initial = journal_growth(&save, 100);
    assert_eq!(initial.oldest_turn, Some(10));
    assert_eq!(initial, journal_growth(&save, 100));

    let modified = fs::metadata(&archive).unwrap().modified().unwrap();
    let rewrite = fs::OpenOptions::new().write(true).open(&archive).unwrap();
    (&rewrite).write_all(b"{\"turn\":70}\n").unwrap();
    rewrite
        .set_times(fs::FileTimes::new().set_modified(modified))
        .unwrap();
    assert_eq!(journal_growth(&save, 100).oldest_turn, Some(50));

    let replacement = dir.join("replacement");
    fs::write(&replacement, b"{\"turn\":20}\n").unwrap();
    fs::rename(&replacement, &archive).unwrap();
    assert_eq!(journal_growth(&save, 100).oldest_turn, Some(20));
    fs::write(&head, b"{\"turn\":").unwrap();
    let damaged = journal_growth(&save, 100);
    assert_eq!((damaged.turns, damaged.corrupt_lines), (1, 1));

    append_jsonl(&head, &json!({"turn": 80}), 1, "journal").unwrap();
    let rotated = journal_growth(&save, 100);
    assert_eq!(
        (rotated.turns, rotated.corrupt_lines, rotated.files_read),
        (2, 1, 3)
    );
    assert_eq!(rotated.oldest_turn, Some(20));
    fs::remove_file(&head).unwrap();
    let missing = journal_growth(&save, 100);
    assert!(missing.head_missing);
    assert_eq!(
        (missing.turns, missing.corrupt_lines, missing.files_read),
        (1, 1, 2)
    );

    fs::create_dir(&head).unwrap();
    let unreadable = journal_growth(&save, 100);
    assert!(unreadable.read_errors > 0);
    assert!(!unreadable.head_missing);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cached_byte_clipping_cannot_bring_back_an_earlier_segment() {
    use std::io::Write as _;

    let dir = tmp("journal-growth-clipped-archive");
    let save = dir.join("v.json");
    let head = journal_path(&save);
    fs::write(segment_path(&head, "journal", 1), b"{\"turn\":1}\n").unwrap();
    let line = b"{\"turn\":5}";
    let mut long_line = vec![b' '; usize::try_from(MAX_LINE_BYTES).unwrap()];
    long_line[..line.len()].copy_from_slice(line);
    *long_line.last_mut().unwrap() = b'\n';
    let mut writer = fs::File::create(&head).unwrap();
    for _ in 0..8 {
        writer.write_all(&long_line).unwrap();
    }
    writer.write_all(b"{\"turn\":9}\n").unwrap();
    drop(writer);

    for limit in [100, 100, 2, 0] {
        let growth = journal_growth(&save, limit);
        assert_eq!(growth.turns, limit.min(8));
        assert_eq!(growth.oldest_turn, (limit != 0).then_some(5));
        assert!(growth.truncated);
        assert_eq!((growth.corrupt_lines, growth.read_errors), (0, 0));
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn audit_production_writer_rotates_to_a_discoverable_path() {
    let dir = tmp("actual-audit-rotation");
    let save = dir.join("v.json");
    append_audit(&save, "before", 0, json!({})).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(audit_path(&save))
        .unwrap()
        .set_len(AUDIT_ROTATE_BYTES)
        .unwrap();
    append_audit(&save, "after", 1, json!({})).unwrap();
    assert_eq!(rotated_segments(&audit_path(&save)).len(), 1);
    let evidence = scan_audit(&save, 10);
    assert_eq!(
        evidence
            .entries
            .iter()
            .map(|e| e.action.as_str())
            .collect::<Vec<_>>(),
        vec!["before", "after"]
    );
    assert_eq!(evidence.corrupt_lines, 1); // sparse padding is deliberately invalid evidence
    assert_eq!(evidence.files_read, 2);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn rotation_is_bounded_discoverable_and_ordered() {
    let dir = tmp("rotation");
    let save = dir.join("contains-journal-name.json");
    let head = audit_path(&save);
    for t in 0..8 {
        let entry = AuditEntry {
            context: Context::default(),
            wall_time: t,
            action: "test".into(),
            build: "test".into(),
            turn: 0,
            detail: json!({}),
        };
        append_jsonl(&head, &entry, 1, "diagnostics").unwrap();
    }
    assert_eq!(rotated_segments(&head).len(), RETAINED_SEGMENTS as usize);
    let evidence = scan_audit(&save, 100);
    assert_eq!(evidence.files_read, 5);
    assert_eq!(
        evidence
            .entries
            .iter()
            .map(|e| e.wall_time)
            .collect::<Vec<_>>(),
        vec![3, 4, 5, 6, 7]
    );
    assert!(!evidence.truncated);
    assert!(scan_audit(&save, 2).truncated);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn torn_tail_does_not_consume_next_successful_write() {
    let dir = tmp("torn-tail");
    let save = dir.join("v.json");
    fs::write(audit_path(&save), b"{partial").unwrap();
    append_audit(&save, "after_crash", 0, json!({})).unwrap();
    let evidence = scan_audit(&save, 100);
    assert_eq!(evidence.corrupt_lines, 1);
    assert_eq!(evidence.entries[0].action, "after_crash");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn evidence_append_creates_missing_parents_and_reads_only_nonempty_tails() {
    let dir = tmp("new-evidence-head");
    let head = audit_path(&dir.join("parent/nested/village.soc"));
    let first: &[u8] = b"{\"row\":1}\n";
    let second: &[u8] = b"{\"row\":2}\n";
    let append = |bytes| {
        let (file, len) = open_append(&head).unwrap();
        append_synced(file, len, bytes).unwrap();
    };
    append(first);
    append(second);
    assert_eq!(fs::read(&head).unwrap(), [first, second].concat());

    fs::write(&head, []).unwrap();
    append(second);
    assert_eq!(fs::read(&head).unwrap(), second);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn evidence_append_recovers_when_observed_tail_offset_moves() {
    let dir = tmp("changed-evidence-tail");
    let head = dir.join("journal.jsonl");
    for recent in [&b"{cut"[..], b"{\"old\":1}\n{another partial row", b""] {
        fs::write(&head, b"{\"old\":1}\n").unwrap();
        let (file, len) = open_append(&head).unwrap();
        fs::write(&head, recent).unwrap();
        let next = b"{\"next\":2}\n";
        append_synced(file, len, next).unwrap();
        let mut expected = recent.to_vec();
        if !recent.is_empty() {
            expected.push(b'\n');
        }
        expected.extend_from_slice(next);
        assert_eq!(fs::read(&head).unwrap(), expected);
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn read_failures_and_missing_heads_are_explicit() {
    let dir = tmp("read-error");
    let save = dir.join("v.json");
    assert!(scan_audit(&save, 10).head_missing);
    fs::create_dir(audit_path(&save)).unwrap();
    assert!(scan_audit(&save, 10).read_errors > 0);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn filters_preserve_same_seed_reset_histories_and_limit_after_filtering() {
    let dir = tmp("identities");
    let save = dir.join("v.json");
    for world in ["first", "reset"] {
        append_turn_context(
            &save,
            7,
            &rec(0),
            "test",
            2,
            Context {
                world_id: world.into(),
                operation_id: Some(world.into()),
                ..Default::default()
            },
        )
        .unwrap();
    }
    assert_eq!(scan_journal(&save, 0, 10).entries.len(), 2);
    let filter = Filter {
        world_id: Some("first".into()),
        ..Default::default()
    };
    let evidence = query_journal(&save, 0, 1, &filter);
    assert_eq!(evidence.entries.len(), 1);
    assert_eq!(evidence.entries[0].context.world_id, "first");
    assert!(!evidence.truncated);
    assert!(verify_journal(&scan_journal(&save, 0, 10).entries)
        .unwrap()
        .reason
        .contains("mixed villages"));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn journal_round_trips_and_reads_back_bounded() {
    let dir = tmp("roundtrip");
    let save = dir.join("v.json");
    for t in 0..5_u64 {
        append_turn(&save, 7, &rec(t), "0.1.0", 2).unwrap();
    }
    let (entries, corrupt) = read_journal(&save, 2, 2);
    assert_eq!(corrupt, 0);
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].turn, 3);
    assert_eq!(entries[1].turn, 4);
    assert_eq!(entries[0].seed, 7);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn corrupt_lines_are_skipped_and_counted() {
    let dir = tmp("corrupt");
    let save = dir.join("v.json");
    append_turn(&save, 7, &rec(0), "0.1.0", 2).unwrap();
    {
        use std::io::Write as _;
        let mut f = fs::OpenOptions::new()
            .append(true)
            .open(journal_path(&save))
            .unwrap();
        writeln!(f, "not json{{").unwrap();
    }
    append_turn(&save, 7, &rec(1), "0.1.0", 2).unwrap();
    let (entries, corrupt) = read_journal(&save, 0, 10);
    assert_eq!(corrupt, 1);
    assert_eq!(entries.len(), 2);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn verify_passes_on_a_real_replay() {
    let mut w = society_sim::World::founding(7);
    let mut records = Vec::new();
    for _ in 0..5 {
        records.push(society_sim::turn::step(&mut w).unwrap());
    }
    let entries: Vec<JournalEntry> = records
        .iter()
        .map(|r| JournalEntry {
            context: Context::default(),
            journal_version: JOURNAL_VERSION,
            build: "test".into(),
            save_version: 2,
            seed: 7,
            turn: r.turn,
            day: r.day,
            wall_time: 0,
            record: r.clone(),
        })
        .collect();
    assert_eq!(verify_journal(&entries), None);
}

#[test]
fn verify_names_the_divergent_turn() {
    let mut w = society_sim::World::founding(7);
    let r0 = society_sim::turn::step(&mut w).unwrap();
    let r1 = society_sim::turn::step(&mut w).unwrap();
    let mut bad = r1;
    bad.agents[0].say = "tampered line".into();
    let entries: Vec<JournalEntry> = [r0, bad]
        .iter()
        .map(|r| JournalEntry {
            context: Context::default(),
            journal_version: JOURNAL_VERSION,
            build: "test".into(),
            save_version: 2,
            seed: 7,
            turn: r.turn,
            day: r.day,
            wall_time: 0,
            record: r.clone(),
        })
        .collect();
    let div = verify_journal(&entries).expect("divergence");
    assert_eq!(div.turn, 1);
    assert!(div.reason.contains("say"), "{}", div.reason);
}

#[test]
fn verify_reports_a_divergent_birth() {
    // Births are part of the committed record: a replay that settles the
    // same turn elsewhere must not verify as a match.
    let mut w = society_sim::World::founding(7);
    let rec = society_sim::turn::step(&mut w).expect("turn");
    let mut replay = rec.clone();
    replay.births = vec![society_sim::turn::BirthRecord {
        child: "Nobody".into(),
        parents: vec!["Ada".into(), "Bo".into()],
        generation: 1,
        place: "market".into(),
    }];
    let reason = compare_records(&rec, &replay).expect("births differ");
    assert!(reason.contains("birth"), "{reason}");
}
