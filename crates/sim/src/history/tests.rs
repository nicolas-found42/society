use super::*;

#[test]
fn positional_checkpoint_histories_decode_back_to_the_named_json() {
    let mut facts = crate::FactHistory::default();
    facts.push(crate::Fact {
        id: 59,
        subject: "Bréag".into(),
        text: "heard \"news\"\nafter dark".into(),
        valid_at: u64::MAX - 5,
        invalid_at: Some(0),
        expired_at: Some(42),
        confidence: -0.0,
    });
    let event = crate::Event {
        turn: 1_234,
        actor: "Bréag".into(),
        place: crate::Place::Hut,
        kind: crate::EventKind::System,
        action: "said".into(),
        text: "\"news\"\nafter dark".into(),
        spoken: true,
        social: None,
        intensity: Some(-0.0),
        grounded: None,
        divine: true,
    };
    let events: crate::EventHistory = [
        event.clone(),
        crate::Event {
            turn: 1_235,
            spoken: false,
            social: Some("comfort".into()),
            intensity: None,
            grounded: Some(0.58),
            divine: false,
            ..event
        },
    ]
    .into_iter()
    .collect();
    let histories = (&facts, &events);
    let named = serde_json::to_vec(&histories).unwrap();
    let positional = with_positional_checkpoint_history(|| {
        with_positional_checkpoint_history(|| assert!(positional_checkpoint_history()));
        assert!(!std::thread::spawn(positional_checkpoint_history)
            .join()
            .unwrap());
        serde_json::to_vec(&histories).unwrap()
    });
    let values: serde_json::Value = serde_json::from_slice(&positional).unwrap();
    assert_eq!(values[0][0].as_array().unwrap().len(), 7);
    assert_eq!(values[1][0].as_array().unwrap().len(), 11);
    assert!(values[1][0][7].is_null());
    assert!(values[1][0][9].is_null());
    assert!(values[1][1][8].is_null());

    let round_trip: (crate::FactHistory, crate::EventHistory) =
        serde_json::from_slice(&positional).unwrap();
    assert_eq!(serde_json::to_vec(&round_trip).unwrap(), named);
    assert_eq!(serde_json::to_vec(&histories).unwrap(), named);
}

#[test]
fn positional_checkpoint_history_scope_restores_after_panic() {
    let result = std::panic::catch_unwind(|| {
        with_positional_checkpoint_history(|| panic!("interrupted checkpoint"));
    });
    assert!(result.is_err());
    assert!(!positional_checkpoint_history());
}

#[test]
fn shared_symbol_widths_preserve_every_byte_boundary_and_tail() {
    for width in 8_u8..=16 {
        let limit = 1_usize << width;
        for count in 0_usize..=65 {
            let values: Vec<_> = (0..count)
                .map(|index| match index % 3 {
                    0 => (limit - 1) as u16,
                    1 => 0,
                    _ => ((index * 4051) % limit) as u16,
                })
                .collect();
            let table = SharedSymbols::new(values.clone(), limit);
            assert!(match &table {
                SharedSymbols::Packed { width: stored, .. } => *stored == width && width < 16,
                SharedSymbols::Words(_) => width == 16,
            });
            assert_eq!(table.byte_len(), (count * usize::from(width)).div_ceil(8));
            assert_eq!(table.len(), count);
            assert!((0..count)
                .map(|index| table.get(index))
                .eq(values.into_iter().map(usize::from)));
        }
    }
}

#[test]
fn packed_text_symbols_never_cross_a_block_boundary() {
    let values = ["one", "dó", "three"].map(HistoryText::from);
    let blocks: Vec<Box<[_]>> = (0..TEXT_GROUP_BLOCKS)
        .map(|block| {
            let count = if block == TEXT_GROUP_BLOCKS - 1 { 2 } else { 3 };
            (0..count)
                .map(|index| values[(block + index) % values.len()].clone())
                .collect()
        })
        .collect();
    let group = TextGroup::share(&blocks).unwrap();
    for (index, expected) in blocks.iter().enumerate() {
        let view = group.block(index);
        assert_eq!(view.len(), expected.len());
        for (local, value) in expected.iter().enumerate() {
            assert_eq!(
                view.get(local as u16).allocation_id(),
                value.allocation_id()
            );
        }
        assert!(std::panic::catch_unwind(|| view.get(expected.len() as u16)).is_err());
    }
}

#[test]
fn sealed_blocks_share_text_values_from_independent_allocations() {
    let line = "a repeated line ".repeat(24);
    let first = HistoryText::from(line.as_str());
    let alias = HistoryText::from(line.as_str());
    let different = HistoryText::from("A separate line");
    assert_ne!(first.allocation_id(), alias.allocation_id());
    let blocks: Vec<Box<[_]>> = (0..TEXT_GROUP_BLOCKS)
        .map(|_| Box::from([first.clone(), alias.clone(), different.clone()]))
        .collect();
    let group = TextGroup::share(&blocks).unwrap();
    for index in 0..blocks.len() {
        let block = group.block(index);
        assert_eq!(block.get(1).allocation_id(), first.allocation_id());
        assert_eq!(block.get(2), &different);
    }
}

#[test]
fn catalog_pooling_shares_values_with_no_matching_addresses() {
    let lines: Vec<_> = (0..16)
        .map(|index| format!("{} {index}", "a repeated line ".repeat(24)))
        .collect();
    let group = || {
        let values: Box<[_]> = lines
            .iter()
            .map(|line| HistoryText::from(line.as_str()))
            .collect();
        TextGroup::share(&vec![values; TEXT_GROUP_BLOCKS]).unwrap()
    };
    let mut groups = [group(), group()];
    assert_ne!(
        groups[0].block(0).get(0).allocation_id(),
        groups[1].block(0).get(0).allocation_id()
    );
    TextGroup::pool_catalogs(&mut groups).unwrap();
    for (index, line) in lines.iter().enumerate() {
        let first = groups[0].block(0).get(index as u16);
        let second = groups[1].block(0).get(index as u16);
        assert_eq!(first.as_str(), line);
        assert_eq!(first.allocation_id(), second.allocation_id());
    }
}

#[test]
fn shared_dictionary_uses_thirteen_bits_above_the_twelve_bit_limit() {
    let values: Vec<_> = (0..=PACKED_SYMBOL_LIMIT)
        .map(|id| HistoryText::from(format!("word {id}")))
        .collect();
    let spread = values.len().div_ceil(TEXT_GROUP_BLOCKS);
    let blocks: Vec<Box<[_]>> = values
        .chunks(spread)
        .map(|unique| unique.iter().chain(&values[..129]).cloned().collect())
        .collect();
    let group = TextGroup::share(&blocks).unwrap();
    assert!(matches!(
        &group,
        TextGroup::Shared {
            symbols: SharedSymbols::Packed { width: 13, .. },
            ..
        }
    ));
    for (index, expected) in blocks.iter().enumerate() {
        let view = group.block(index);
        assert_eq!(view.len(), expected.len());
        for (local, value) in expected.iter().enumerate() {
            assert_eq!(
                view.get(local as u16).allocation_id(),
                value.allocation_id()
            );
        }
    }
}

#[test]
fn shared_direct_pending_and_active_text_keep_their_local_symbols() {
    let common: HistoryText = "same".into();
    let unicode: HistoryText = "bréag".into();
    let mut text = BlockText::default();

    text.seal();
    assert_eq!(text.pending.len(), 0);
    for block in 0..TEXT_GROUP_BLOCKS {
        let handles = if block.is_multiple_of(2) {
            [&common, &unicode]
        } else {
            [&unicode, &common]
        };
        for (id, value) in handles.into_iter().enumerate() {
            assert_eq!(usize::from(text.symbol(value.clone())), id);
        }
        text.seal();
    }
    assert!(matches!(
        &text.sealed[0],
        TextGroup::Shared { values, .. } if values.as_ref().len() == 2
    ));
    for block in 0..TEXT_GROUP_BLOCKS {
        for (id, value) in [&common, &unicode].into_iter().enumerate() {
            let local = u16::try_from(id ^ (block % 2)).unwrap();
            assert_eq!(
                text.at(block * BLOCK).get(local).allocation_id(),
                value.allocation_id()
            );
        }
    }

    for block in 0..TEXT_GROUP_BLOCKS {
        for id in 0..8 {
            text.symbol(format!("unique {block}:{id}").into());
        }
        text.seal();
    }
    assert!(matches!(&text.sealed[1], TextGroup::Direct(_)));
    assert_eq!(text.symbol("pending".into()), 0);
    text.seal();
    assert_eq!(text.symbol("active".into()), 0);

    let cloned = text.clone();
    assert_eq!(cloned.at((16 + 15) * BLOCK).get(7).as_str(), "unique 15:7");
    assert_eq!(cloned.at(32 * BLOCK).get(0).as_str(), "pending");
    assert_eq!(cloned.at(33 * BLOCK).get(0).as_str(), "active");
}

#[test]
fn sealed_archive_shares_catalogs_around_direct_groups_without_renumbering_rows() {
    let shared = ["same", "bréag", "after"].map(HistoryText::from);
    let direct_group = 5;
    let mut text = BlockText::default();
    let mut expected = Vec::new();
    for group in 0..TEXT_CATALOG_GROUPS {
        for block in 0..TEXT_GROUP_BLOCKS {
            let handles: Vec<_> = (0..shared.len())
                .map(|index| {
                    if group == direct_group {
                        return format!("unique {block}:{index}").into();
                    }
                    shared[(group + block + index) % shared.len()].clone()
                })
                .collect();
            for (id, value) in handles.iter().enumerate() {
                assert_eq!(usize::from(text.symbol(value.clone())), id);
            }
            text.seal();
            expected.push(handles);
        }
    }
    assert!(matches!(&text.sealed[direct_group], TextGroup::Direct(_)));
    let catalog = |index| match &text.sealed[index] {
        TextGroup::Shared {
            values: TextValues::Catalog(catalog),
            ..
        } => catalog,
        other => panic!("expected pooled catalog, got {other:?}"),
    };
    assert!(Arc::ptr_eq(catalog(0), catalog(TEXT_CATALOG_GROUPS - 1)));
    assert_eq!(catalog(0).len(), shared.len());
    assert_eq!(text.symbol("still active".into()), 0);
    let cloned = text.clone();
    for (block, values) in expected.iter().enumerate() {
        for (id, value) in values.iter().enumerate() {
            assert_eq!(
                cloned.at(block * BLOCK).get(id as u16).allocation_id(),
                value.allocation_id()
            );
        }
    }
    assert_eq!(
        cloned.at(expected.len() * BLOCK).get(0).as_str(),
        "still active"
    );
}

fn catalog_test_group(values: &[HistoryText]) -> TextGroup {
    TextGroup::Shared {
        starts: [0; TEXT_GROUP_BLOCKS],
        symbols: SharedSymbols::new(
            (0..values.len()).map(|id| id as u16).collect(),
            values.len(),
        ),
        values: TextValues::Local(values.into()),
    }
}

#[test]
fn catalog_rebase_keeps_early_groups_packed_and_widens_later_groups() {
    let values: Vec<HistoryText> = (0..5000).map(|id| format!("text-{id}").into()).collect();
    let ranges = [&values[..3000], &values[2000..]];
    let mut groups = ranges.map(catalog_test_group);
    assert_eq!(TextGroup::pool_catalogs(&mut groups), Some(()));
    assert!(matches!(
        &groups[0],
        TextGroup::Shared {
            symbols: SharedSymbols::Packed { width: 12, .. },
            ..
        }
    ));
    assert!(matches!(
        &groups[1],
        TextGroup::Shared {
            symbols: SharedSymbols::Packed { width: 13, .. },
            ..
        }
    ));
    for (group, original) in groups.iter().zip(ranges) {
        let view = group.block(TEXT_GROUP_BLOCKS - 1);
        assert_eq!(view.len(), original.len());
        for (id, expected) in original.iter().enumerate() {
            assert_eq!(
                view.get(id as u16).allocation_id(),
                expected.allocation_id()
            );
        }
    }
}

#[test]
fn catalog_rejects_unprofitable_and_out_of_range_merges_before_mutating_groups() {
    let values: Vec<HistoryText> = (0..=usize::from(u16::MAX) + 1)
        .map(|index| format!("word-{index}").into())
        .collect();
    let mut disjoint = [
        catalog_test_group(&values[..40]),
        catalog_test_group(&values[40..80]),
    ];
    assert_eq!(TextGroup::pool_catalogs(&mut disjoint), None);
    assert!(disjoint.iter().all(|group| matches!(
        group,
        TextGroup::Shared {
            values: TextValues::Local(_),
            ..
        }
    )));

    let first = &values[..40_000];
    let second = &values[30_000..values.len() - 1];
    let mut maximum = [catalog_test_group(first), catalog_test_group(second)];
    assert_eq!(TextGroup::pool_catalogs(&mut maximum), Some(()));
    assert_eq!(
        maximum[1]
            .block(TEXT_GROUP_BLOCKS - 1)
            .get((second.len() - 1) as u16)
            .as_str(),
        "word-65535"
    );

    let too_wide = &values[30_000..];
    let mut invalid = [catalog_test_group(first), catalog_test_group(too_wide)];
    assert_eq!(TextGroup::pool_catalogs(&mut invalid), None);
    assert!(invalid.iter().all(|group| matches!(
        group,
        TextGroup::Shared {
            values: TextValues::Local(_),
            ..
        }
    )));
    assert_eq!(
        invalid[1]
            .block(TEXT_GROUP_BLOCKS - 1)
            .get((too_wide.len() - 1) as u16)
            .as_str(),
        "word-65536"
    );
}

#[test]
fn crosses_storage_blocks_without_changing_offsets_or_json() {
    let data: Vec<_> = (0..BLOCK * 3 + 5).collect();
    let mut history: History<_> = data.iter().copied().collect();
    let start = BLOCK - 2;
    let end = BLOCK + 3;
    assert!(history.range(start..end).eq(data[start..end].iter()));
    assert!(history.iter().rev().eq(data.iter().rev()));
    assert_eq!(
        history.iter().rposition(|n| *n == BLOCK * 2),
        Some(BLOCK * 2)
    );
    history[BLOCK * 2] = 99;
    let encoded = serde_json::to_vec(&history).unwrap();
    let mut data = data;
    data[BLOCK * 2] = 99;
    assert_eq!(encoded, serde_json::to_vec(&data).unwrap());
    let reloaded: History<usize> = serde_json::from_slice(&encoded).unwrap();
    assert!(reloaded.iter().eq(data.iter()));
    assert!(reloaded.blocks.iter().all(|b| b.capacity() <= BLOCK));
}
