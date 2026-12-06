use super::*;

#[test]
fn only_blocks_with_unusual_confidence_need_float_storage() {
    let fact = |index, confidence| Fact {
        id: ordinal_id(index),
        subject: "Ada".into(),
        text: "Ada has grain".into(),
        valid_at: 0,
        invalid_at: None,
        expired_at: None,
        confidence,
    };
    let mut original = (0..3 * BLOCK + 2)
        .map(|index| fact(index, COMMON_CONFIDENCE))
        .collect::<Vec<_>>();
    original[2 * BLOCK - 2].confidence = -0.0;
    original[3 * BLOCK].confidence = f32::MAX;

    let json = serde_json::to_vec(&original).unwrap();
    let mut loaded: FactHistory = serde_json::from_slice(&json).unwrap();
    assert_eq!(
        loaded
            .custom_confidences
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        [1, 3]
    );
    assert_eq!(loaded.custom_confidences[&1].len(), BLOCK);
    assert_eq!(loaded.custom_confidences[&3].len(), 2);
    assert!(loaded.confidences_are_finite());
    assert!(loaded
        .iter()
        .zip(&original)
        .all(|(value, expected)| { value.confidence.to_bits() == expected.confidence.to_bits() }));
    assert_eq!(serde_json::to_vec(&loaded.clone()).unwrap(), json);

    let nonfinite = f32::from_bits(0x7fc0_0001);
    loaded.push(fact(loaded.len(), nonfinite));
    assert!(!loaded.confidences_are_finite());
    assert_eq!(
        loaded.get(loaded.len() - 1).unwrap().confidence.to_bits(),
        nonfinite.to_bits()
    );
}

#[test]
fn custom_ids_backfill_one_block_and_do_not_spill_into_the_next() {
    let mut original: Vec<_> = (0..=2 * BLOCK)
        .map(|index| Fact {
            id: ordinal_id(index),
            subject: "same subject".into(),
            text: format!("text in block {}", index / BLOCK).into(),
            valid_at: 1,
            invalid_at: None,
            expired_at: None,
            confidence: -0.0,
        })
        .collect();
    original[BLOCK - 1].id = u64::MAX;
    original[BLOCK + 1].valid_at = u64::MAX;
    original[2 * BLOCK].id = 0;
    let mut history = FactHistory::default();
    history.extend(original.iter().cloned());
    assert_eq!(
        history.custom_ids.keys().copied().collect::<Vec<_>>(),
        [0, 2]
    );
    assert_eq!(history.custom_ids[&0].len(), BLOCK);
    assert_eq!(history.custom_ids[&2], [0]);
    assert_eq!(history.extended.len(), 1);
    assert_eq!(
        history.get(BLOCK).unwrap().confidence.to_bits(),
        (-0.0_f32).to_bits()
    );
    let original_json = serde_json::to_vec(&original).unwrap();
    assert_eq!(serde_json::to_vec(&history).unwrap(), original_json);
    let reopened: FactHistory = serde_json::from_slice(&original_json).unwrap();
    assert_eq!(serde_json::to_vec(&reopened).unwrap(), original_json);
    assert_eq!(
        reopened
            .range(BLOCK - 1..BLOCK + 2)
            .rev()
            .map(|fact| fact.id)
            .collect::<Vec<_>>(),
        [ordinal_id(BLOCK + 1), ordinal_id(BLOCK), u64::MAX]
    );
}

#[test]
fn round_trips_inline_and_full_width_dates_and_updates() {
    let large = u64::from(u32::MAX);
    let normal: Fact = Fact {
        id: 1,
        subject: "Ada".into(),
        text: "Ada has grain".into(),
        valid_at: 3,
        invalid_at: None,
        expired_at: None,
        confidence: 0.75,
    };
    let mut facts = vec![normal.clone(); 1023];
    facts.push(Fact {
        id: large,
        valid_at: large + 1,
        invalid_at: Some(large),
        expired_at: Some(u64::MAX),
        ..normal.clone()
    });
    facts.push(normal);
    let json = serde_json::to_vec(&facts).unwrap();
    let mut packed: FactHistory = serde_json::from_slice(&json).unwrap();
    assert_eq!(packed.extended.len(), 1);
    assert_eq!(serde_json::to_vec(&packed).unwrap(), json);
    assert_eq!(
        packed
            .range(1023..1025)
            .rev()
            .map(|f| f.id)
            .collect::<Vec<_>>(),
        [1, large]
    );
    assert!(packed.get(1025).is_none());
    packed.set_invalid_at(1024, Some(u64::MAX));
    assert_eq!(packed.extended.len(), 2);
    assert_eq!(packed.invalid_at(1024), Some(u64::MAX));
    packed.set_invalid_at(1024, Some(7));
    assert_eq!(packed.extended.len(), 1);
    assert_eq!(packed.invalid_at(1024), Some(7));
    assert!(!packed.live_offsets(7).any(|i| i >= 1023));
    facts[1024].invalid_at = Some(7);
    assert_eq!(
        serde_json::to_vec(&packed).unwrap(),
        serde_json::to_vec(&facts).unwrap()
    );
}

#[test]
fn relative_dates_preserve_boundary_values_and_recover_inline_storage() {
    let first = u64::MAX - u64::from(EXTENDED);
    let template = Fact {
        id: 1,
        subject: "Ada".into(),
        text: "Ada has grain".into(),
        valid_at: first,
        invalid_at: None,
        expired_at: None,
        confidence: -0.0,
    };
    let mut original = vec![template; DATE_BLOCK + 2];
    original[1].valid_at = u64::MAX - 1;
    original[2].valid_at = u64::MAX;
    original[DATE_BLOCK].valid_at = u64::MAX;
    original[DATE_BLOCK + 1].valid_at = u64::MAX - 1;
    let mut history = FactHistory::default();
    history.extend(original.iter().cloned());
    assert_eq!(
        history.extended.keys().copied().collect::<Vec<_>>(),
        [2, DATE_BLOCK + 1]
    );
    assert!(history.get(DATE_BLOCK).unwrap().invalid_at.is_none());

    for (invalid, extended) in [
        (Some(u64::MAX), true),
        (Some(u64::MAX - 1), false),
        (Some(first - 1), true),
        (None, false),
    ] {
        history.set_invalid_at(1, invalid);
        original[1].invalid_at = invalid;
        assert_eq!(history.invalid_at(1), invalid);
        assert_eq!(history.extended.contains_key(&1), extended);
        let expected = serde_json::to_vec(&original).unwrap();
        assert_eq!(serde_json::to_vec(&history).unwrap(), expected);
        let reopened: FactHistory = serde_json::from_slice(&expected).unwrap();
        for tick in [first - 1, first, u64::MAX - 1, u64::MAX] {
            assert!(reopened.live_offsets(tick).eq(original
                .iter()
                .enumerate()
                .filter_map(|(index, fact)| fact.live(tick).then_some(index))));
        }
    }
}

#[test]
fn sealed_fact_blocks_widen_without_changing_symbols_or_dates() {
    let base = 1_000;
    let compact_limit = base + u64::from(COMPACT_ESCAPE) - 1;
    let first_wide = compact_limit + 1;
    let mut original: Vec<_> = (0..=2 * BLOCK)
        .map(|index| Fact {
            id: ordinal_id(index),
            subject: format!("subject {index}").into(),
            text: format!("fact {index}").into(),
            valid_at: base,
            invalid_at: None,
            expired_at: None,
            confidence: -0.0,
        })
        .collect();
    original[BLOCK - 1].valid_at = compact_limit;
    original[2].expired_at = Some(u64::MAX);
    original[BLOCK + 1].valid_at = first_wide;

    let mut history = FactHistory::default();
    history.extend(original.iter().cloned());
    assert!(matches!(
        &history.sealed[..],
        [FactBlock::Compact(_), FactBlock::Wide(_)]
    ));
    assert_eq!(history.active.len(), 1);
    assert_eq!(history.row_at(BLOCK - 1).text, (2 * BLOCK - 1) as u16);
    assert_eq!(history.get(BLOCK - 1).unwrap().valid_at, compact_limit);
    assert_eq!(history.get(2).unwrap().expired_at, Some(u64::MAX));
    assert_eq!(
        serde_json::to_vec(&history.clone()).unwrap(),
        serde_json::to_vec(&original).unwrap()
    );

    for (invalid, wide) in [
        (Some(compact_limit), false),
        (Some(u64::MAX), false),
        (Some(first_wide), true),
        (None, true),
    ] {
        history.set_invalid_at(1, invalid);
        original[1].invalid_at = invalid;
        assert_eq!(matches!(&history.sealed[0], FactBlock::Wide(_)), wide);
        assert_eq!(history.invalid_at(1), invalid);
        let expected = serde_json::to_vec(&original).unwrap();
        assert_eq!(serde_json::to_vec(&history).unwrap(), expected);
        let restored: FactHistory = serde_json::from_slice(&expected).unwrap();
        assert!(restored.live_offsets(first_wide).eq(original
            .iter()
            .enumerate()
            .filter_map(|(index, fact)| fact.live(first_wide).then_some(index))));
    }
    let mut boundary = history.range(BLOCK - 2..BLOCK + 2);
    assert_eq!(boundary.next().unwrap().id, ordinal_id(BLOCK - 2));
    assert_eq!(boundary.next_back().unwrap().valid_at, first_wide);
    assert_eq!(boundary.len(), 2);
}

#[test]
fn dense_facts_preserve_both_subject_indices_and_promote_on_late_edits() {
    let base = 1_000;
    let mut original: Vec<_> = (0..=2 * BLOCK)
        .map(|index| Fact {
            id: ordinal_id(index),
            subject: format!("subject {}", index % SUBJECT_SLOTS).into(),
            text: format!("text {}", index % 23).into(),
            valid_at: base,
            invalid_at: None,
            expired_at: None,
            confidence: COMMON_CONFIDENCE,
        })
        .collect();
    original[BLOCK - 1].valid_at = base + u64::from(DENSE_VALID_ESCAPE) - 1;
    original[BLOCK - 1].invalid_at = Some(base + u64::from(DENSE_INVALID_ESCAPE) - 1);
    let mut history = FactHistory::default();
    history.extend(original.iter().cloned());
    let assert_history = |history: &FactHistory, original: &[Fact]| {
        let expected = serde_json::to_vec(original).unwrap();
        assert_eq!(serde_json::to_vec(history).unwrap(), expected);
        for tick in [base - 1, base, base + 4_095, u64::MAX] {
            assert!(history.live_offsets(tick).eq(original
                .iter()
                .enumerate()
                .filter_map(|(index, fact)| fact.live(tick).then_some(index))));
        }
    };
    assert!(matches!(
        &history.sealed[..],
        [FactBlock::Dense(_), FactBlock::Dense(_)]
    ));
    assert_history(&history, &original);

    // The absolute-date table can still be used from a dense block.
    history.set_invalid_at(1, Some(u64::MAX));
    original[1].invalid_at = Some(u64::MAX);
    assert!(matches!(history.sealed[0], FactBlock::Dense(_)));
    assert_history(&history, &original);

    let compact_date = Some(base + u64::from(DENSE_INVALID_ESCAPE));
    history.set_invalid_at(1, compact_date);
    original[1].invalid_at = compact_date;
    assert!(matches!(history.sealed[0], FactBlock::Compact(_)));
    assert_history(&history, &original);

    let wide_date = Some(base + u64::from(COMPACT_ESCAPE));
    history.set_invalid_at(BLOCK + 1, wide_date);
    original[BLOCK + 1].invalid_at = wide_date;
    assert!(matches!(history.sealed[1], FactBlock::Wide(_)));
    assert_history(&history, &original);
}

#[test]
fn short_fact_rows_keep_sparse_extreme_dates_and_widen_on_edit() {
    assert_eq!(size_of::<ShortFact>(), 3);
    assert_eq!(size_of::<DateException>(), 4);
    let pack = |valid_at, invalid_at| {
        DenseFact::pack(PackedFact {
            subject: 0,
            text: DENSE_TEXT_MASK as u16,
            valid_at,
            invalid_at,
        })
        .unwrap()
    };
    let common = pack(SHORT_VALID_MASK, SHORT_VALID_MASK + SHORT_END_OPEN - 1);
    let mut original: Vec<_> = (0..BLOCK)
        .map(|index| {
            if index % 2 == 0 {
                common
            } else {
                pack(SHORT_VALID_MASK - 32, EXTENDED)
            }
        })
        .collect();
    original[0] = pack(SHORT_VALID_MASK, EXTENDED);
    original[1] = pack(5, 4);
    original[17] = pack(2, 2 + SHORT_END_OPEN);
    original[32] = pack(EXTENDED, EXTENDED);
    original[BLOCK - 1] = pack(DENSE_VALID_ESCAPE - 1, DENSE_INVALID_ESCAPE - 1);
    let mut stored = DenseRows::seal(original.clone(), &[0; BLOCK / 2]);
    let DenseRows::Short { exceptions, .. } = &stored else {
        panic!("only four dates need to be stored separately");
    };
    assert!(exceptions
        .iter()
        .map(|entry| entry.index())
        .eq([1, 17, 32, BLOCK - 1]));
    for (index, row) in original.iter().enumerate() {
        assert_eq!(stored.get(index).0, row.0);
    }

    original[2] = pack(0, 0);
    stored.replace(2, original[2]);
    assert!(matches!(stored, DenseRows::Short { .. }));
    original[2] = pack(0, DENSE_INVALID_ESCAPE - 1);
    stored.replace(2, original[2]);
    assert!(matches!(stored, DenseRows::Full(_)));
    for (index, row) in original.iter().enumerate() {
        assert_eq!(stored.get(index).0, row.0);
    }
}

#[test]
fn short_fact_blocks_only_keep_exception_tables_that_save_space() {
    let mut full: Vec<_> = (0..BLOCK)
        .map(|index| {
            let offset = (index % 2) as u32 * 32;
            DenseFact((offset << DENSE_TEXT_BITS) | (offset << DENSE_INVALID_SHIFT))
        })
        .collect();
    let exception = DenseFact(u32::from(DENSE_VALID_ESCAPE - 1) << DENSE_TEXT_BITS);
    let limit = BLOCK / size_of::<DateException>();
    full[..limit - 1].fill(exception);
    assert!(matches!(
        DenseRows::seal(full.clone(), &[0; BLOCK / 2]),
        DenseRows::Short { .. }
    ));
    full[limit - 1] = exception;
    assert!(matches!(
        DenseRows::seal(full, &[0; BLOCK / 2]),
        DenseRows::Full(_)
    ));
}

#[test]
fn fact_layout_selection_preserves_byte_ties_and_decoded_rows() {
    let subjects = [0; BLOCK / 2];
    let exception_bytes = size_of::<DateException>();
    let short_tie = (DenseRows::SHORT_BYTES - DenseRows::GROUPED_BYTES) / exception_bytes;
    let full_tie = (DenseRows::FULL_BYTES - DenseRows::GROUPED_BYTES) / exception_bytes;
    let offset = u32::from(GROUP_VALID_MASK) + 1;
    let outside_group = DenseFact((offset << DENSE_TEXT_BITS) | (offset << DENSE_INVALID_SHIFT));
    let long_delay = DenseFact(u32::from(SHORT_END_OPEN) << DENSE_INVALID_SHIFT);
    let high_valid = u32::from(SHORT_VALID_MASK) + 1;
    let outside_short =
        DenseFact((high_valid << DENSE_TEXT_BITS) | (high_valid << DENSE_INVALID_SHIFT));
    let mut original = vec![DenseFact(0); BLOCK];

    let compare = |original: &[DenseFact]| {
        let sealed = DenseRows::seal(original.to_vec(), &subjects);
        for (index, row) in original.iter().enumerate() {
            assert_eq!(sealed.get(index).0, row.0);
        }
        sealed
    };
    for row in original.iter_mut().step_by(2).take(short_tie - 1) {
        *row = outside_group;
    }
    assert!(matches!(compare(&original), DenseRows::Grouped { .. }));
    original[2 * (short_tie - 1)] = outside_group;
    assert!(matches!(compare(&original), DenseRows::Short { .. }));
    original[BLOCK - GROUP_ROWS..].fill(outside_short);
    assert!(matches!(compare(&original), DenseRows::Grouped { .. }));

    original.fill(DenseFact(0));
    original[..full_tie - 1].fill(long_delay);
    assert!(matches!(compare(&original), DenseRows::Grouped { .. }));
    original[full_tie - 1] = long_delay;
    assert!(matches!(compare(&original), DenseRows::Full(_)));
}

#[test]
fn grouped_fact_rows_preserve_subjects_and_dates_when_edited() {
    let mut original: Vec<_> = (0..=BLOCK)
        .map(|index| {
            let subject = index % GROUP_ROWS;
            let valid_at = 2_000 + (index / GROUP_ROWS * 41) as u64 + ((subject * 7) % 16) as u64;
            Fact {
                id: ordinal_id(index),
                subject: format!("subject {subject}").into(),
                text: format!("text {}", index % 3).into(),
                valid_at,
                invalid_at: Some(valid_at + 1),
                expired_at: None,
                confidence: COMMON_CONFIDENCE,
            }
        })
        .collect();
    original[GROUP_ROWS - 1].invalid_at = Some(1);
    original[DATE_BLOCK + 1].expired_at = Some(u64::MAX);
    original[BLOCK - 1].invalid_at = None;

    let expected = |original: &[Fact]| serde_json::to_vec(original).unwrap();
    let mut history: FactHistory = serde_json::from_slice(&expected(&original)).unwrap();
    let FactBlock::Dense(block) = &history.sealed[0] else {
        panic!("all subjects and facts fit the dense block");
    };
    assert!(matches!(block.rows, DenseRows::Grouped { .. }));
    assert!(block.subjects.is_none());
    assert_eq!(serde_json::to_vec(&history).unwrap(), expected(&original));

    let index = BLOCK - 1;
    let in_group = Some(original[index].valid_at + u64::from(SHORT_END_OPEN - 1));
    original[index].invalid_at = in_group;
    history.set_invalid_at(index, in_group);
    assert!(matches!(
        history.sealed[0],
        FactBlock::Dense(DenseFactBlock {
            rows: DenseRows::Grouped { .. },
            ..
        })
    ));
    assert_eq!(serde_json::to_vec(&history).unwrap(), expected(&original));

    let wide = Some(original[index].valid_at + u64::from(SHORT_END_OPEN));
    original[index].invalid_at = wide;
    history.set_invalid_at(index, wide);
    let FactBlock::Dense(block) = &history.sealed[0] else {
        panic!("the updated date still fits the full dense block");
    };
    assert!(matches!(block.rows, DenseRows::Full(_)));
    assert!(block.subjects.is_some());
    assert_eq!(serde_json::to_vec(&history).unwrap(), expected(&original));
    assert!(history.live_offsets(2_350).eq(original
        .iter()
        .enumerate()
        .filter_map(|(index, fact)| fact.live(2_350).then_some(index))));
}

#[test]
fn dense_facts_reject_large_text_symbols_subject_tables_and_valid_offsets() {
    let fitting = PackedFact {
        subject: 0,
        text: DENSE_TEXT_MASK as u16,
        valid_at: DENSE_VALID_ESCAPE - 1,
        invalid_at: EXTENDED,
    };
    assert!(DenseFact::pack(fitting).is_some());
    assert!(DenseFact::pack(PackedFact {
        text: fitting.text + 1,
        ..fitting
    })
    .is_none());
    assert!(DenseFact::pack(PackedFact {
        valid_at: DENSE_VALID_ESCAPE,
        ..fitting
    })
    .is_none());
    let mut many_subjects = vec![fitting; BLOCK];
    for (subject, row) in many_subjects.iter_mut().take(SUBJECT_SLOTS + 1).enumerate() {
        row.subject = subject as u16;
    }
    assert!(matches!(
        FactBlock::seal(many_subjects),
        FactBlock::Compact(_)
    ));
}
