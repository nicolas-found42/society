//! Append-heavy history with stable indices and bounded spare capacity. Disk
//! and observer views keep the same flat sequence.

use std::cell::Cell;
use std::collections::{hash_map::Entry, HashMap};
use std::fmt;
use std::ops::{Index, IndexMut, Range};
use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::HistoryText;

pub(crate) const BLOCK: usize = 1024;
const TEXT_GROUP_BLOCKS: usize = 16;
const TEXT_CATALOG_GROUPS: usize = 16;

thread_local! {
    static POSITIONAL_CHECKPOINT_HISTORY: Cell<bool> = const { Cell::new(false) };
}

/// Write checkpoint histories as ordered fields already understood by the
/// save reader. Ordinary JSON serialization uses named history records.
pub fn with_positional_checkpoint_history<R>(write: impl FnOnce() -> R) -> R {
    struct Restore(bool);

    impl Drop for Restore {
        fn drop(&mut self) {
            POSITIONAL_CHECKPOINT_HISTORY.set(self.0);
        }
    }

    let _restore = Restore(POSITIONAL_CHECKPOINT_HISTORY.replace(true));
    write()
}

pub(crate) fn positional_checkpoint_history() -> bool {
    POSITIONAL_CHECKPOINT_HISTORY.get()
}

const PACKED_SYMBOL_LIMIT: usize = 1 << 12;

#[derive(Clone, Debug)]
pub(crate) enum SharedSymbols {
    Packed { bytes: Box<[u8]>, width: u8 },
    Words(Box<[u16]>),
}

impl SharedSymbols {
    const fn width(values: usize) -> usize {
        // Fewer than eight bits would need a separate row count to distinguish
        // padding from a final symbol. Full words cover the widest catalogs.
        let highest_symbol = values.saturating_sub(1);
        if highest_symbol < 1 << 8 {
            8
        } else if highest_symbol >= 1 << 15 {
            16
        } else {
            highest_symbol.ilog2() as usize + 1
        }
    }

    const fn bytes_for(count: usize, values: usize) -> usize {
        (count * Self::width(values)).div_ceil(8)
    }

    fn new(symbols: Vec<u16>, values: usize) -> Self {
        let width = Self::width(values);
        if width == 16 {
            return Self::Words(symbols.into_boxed_slice());
        }
        let mut bytes = Vec::with_capacity(Self::bytes_for(symbols.len(), values));
        if width == 12 {
            let (pairs, tail) = symbols.as_chunks::<2>();
            for &[first, second] in pairs {
                bytes.extend_from_slice(&[
                    first as u8,
                    ((first >> 8) | (second << 4)) as u8,
                    (second >> 4) as u8,
                ]);
            }
            if let [last] = tail {
                bytes.extend_from_slice(&last.to_le_bytes());
            }
        } else {
            let mut carried = 0_u32;
            let mut pending = 0;
            for symbol in symbols {
                carried |= u32::from(symbol) << pending;
                bytes.push(carried as u8);
                carried >>= 8;
                pending += width - 8;
                if pending >= 8 {
                    bytes.push(carried as u8);
                    carried >>= 8;
                    pending -= 8;
                }
            }
            if pending > 0 {
                bytes.push(carried as u8);
            }
        }
        Self::Packed {
            bytes: bytes.into_boxed_slice(),
            width: width as u8,
        }
    }

    const fn len(&self) -> usize {
        match self {
            Self::Packed { bytes, width } => bytes.len() * 8 / (*width as usize),
            Self::Words(symbols) => symbols.len(),
        }
    }

    const fn byte_len(&self) -> usize {
        match self {
            Self::Packed { bytes, .. } => bytes.len(),
            Self::Words(symbols) => size_of_val(&**symbols),
        }
    }

    fn get(&self, index: usize) -> usize {
        match self {
            Self::Packed { bytes, width: 8 } => usize::from(bytes[index]),
            Self::Packed { bytes, width: 12 } => {
                let start = index + index / 2;
                let pair = u16::from_le_bytes([bytes[start], bytes[start + 1]]);
                usize::from(pair >> (4 * (index & 1))) & (PACKED_SYMBOL_LIMIT - 1)
            },
            Self::Packed { bytes, width } => {
                let bit = index * usize::from(*width);
                let start = bit / 8;
                let shift = bit % 8;
                let low = u16::from_le_bytes([bytes[start], bytes[start + 1]]);
                let high = if shift + usize::from(*width) > 16 {
                    usize::from(bytes[start + 2]) << 16
                } else {
                    0
                };
                ((usize::from(low) | high) >> shift) & ((1 << *width) - 1)
            },
            Self::Words(symbols) => usize::from(symbols[index]),
        }
    }
}

#[derive(Clone, Debug)]
enum TextValues {
    Local(Box<[HistoryText]>),
    Catalog(Arc<[HistoryText]>),
}

impl AsRef<[HistoryText]> for TextValues {
    fn as_ref(&self) -> &[HistoryText] {
        match self {
            Self::Local(values) => values,
            Self::Catalog(values) => values,
        }
    }
}

#[derive(Clone, Debug)]
enum TextGroup {
    Direct(Box<[Box<[HistoryText]>]>),
    Shared {
        starts: [u16; TEXT_GROUP_BLOCKS],
        symbols: SharedSymbols,
        values: TextValues,
    },
}

impl TextGroup {
    fn share(blocks: &[Box<[HistoryText]>]) -> Option<Self> {
        debug_assert_eq!(blocks.len(), TEXT_GROUP_BLOCKS);
        let count: usize = blocks.iter().map(|block| block.len()).sum();
        if count > usize::from(u16::MAX) + 1 {
            return None;
        }
        let mut starts = [0; TEXT_GROUP_BLOCKS];
        let value_bytes = size_of::<HistoryText>();
        let available = count * (value_bytes - size_of::<u16>());
        // Even after adding offsets, the table must use fewer payload bytes.
        let max_values = available.checked_sub(size_of_val(&starts) + 1)? / value_bytes;
        let mut symbols = Vec::with_capacity(count);
        let mut values = Vec::new();
        let mut indices = HashMap::new();
        for (start, block) in starts.iter_mut().zip(blocks) {
            *start = u16::try_from(symbols.len()).ok()?;
            for text in block {
                let index = *indices.entry(text).or_insert_with(|| {
                    let index =
                        u16::try_from(values.len()).expect("the group fits within 65,536 slots");
                    values.push(text.clone());
                    index
                });
                if values.len() > max_values {
                    return None;
                }
                symbols.push(index);
            }
        }
        Some(Self::Shared {
            starts,
            symbols: SharedSymbols::new(symbols, values.len()),
            values: TextValues::Local(values.into_boxed_slice()),
        })
    }

    fn block(&self, index: usize) -> BlockTextView<'_> {
        match self {
            Self::Direct(blocks) => BlockTextView::Direct(&blocks[index]),
            Self::Shared {
                starts,
                symbols,
                values,
            } => {
                let start = usize::from(starts[index]);
                let end = starts
                    .get(index + 1)
                    .map_or(symbols.len(), |&end| usize::from(end));
                BlockTextView::Shared {
                    symbols,
                    start,
                    len: end - start,
                    values: values.as_ref(),
                }
            },
        }
    }

    /// Consolidate equal text across adjacent sealed dictionaries by rebasing
    /// their symbols into one catalog. Every block still uses one lookup.
    fn pool_catalogs(groups: &mut [Self]) -> Option<()> {
        struct Rebase {
            group: usize,
            mapping: Vec<u16>,
            width: usize,
        }

        let mut values = Vec::new();
        let mut indices = HashMap::new();
        let mut rebases = Vec::new();
        let mut before = 0;
        // The single slice has a strong and weak reference count.
        let mut after = 2 * size_of::<usize>();
        for (group, item) in groups.iter().enumerate() {
            let Self::Shared {
                symbols,
                values: TextValues::Local(local),
                ..
            } = item
            else {
                continue;
            };
            let mut mapping = Vec::with_capacity(local.len());
            let mut width = 0;
            for text in local {
                let index = match indices.entry(text) {
                    Entry::Occupied(slot) => *slot.get(),
                    Entry::Vacant(slot) => {
                        let index = u16::try_from(values.len()).ok()?;
                        values.push(text.clone());
                        *slot.insert(index)
                    },
                };
                mapping.push(index);
                width = width.max(usize::from(index) + 1);
            }
            before += symbols.byte_len() + size_of_val(local.as_ref());
            after += SharedSymbols::bytes_for(symbols.len(), width);
            rebases.push(Rebase {
                group,
                mapping,
                width,
            });
        }
        after += values.len() * size_of::<HistoryText>();
        if after >= before {
            return None;
        }

        let catalog: Arc<[HistoryText]> = values.into();
        for rebase in rebases {
            let Self::Shared {
                symbols, values, ..
            } = &mut groups[rebase.group]
            else {
                unreachable!("only shared dictionaries have a catalog rebase");
            };
            let updated = (0..symbols.len())
                .map(|index| rebase.mapping[symbols.get(index)])
                .collect();
            *symbols = SharedSymbols::new(updated, rebase.width);
            *values = TextValues::Catalog(Arc::clone(&catalog));
        }
        Some(())
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum BlockTextView<'a> {
    Direct(&'a [HistoryText]),
    Shared {
        symbols: &'a SharedSymbols,
        start: usize,
        len: usize,
        values: &'a [HistoryText],
    },
}

impl<'a> BlockTextView<'a> {
    pub(crate) fn get(self, id: u16) -> &'a HistoryText {
        let id = usize::from(id);
        match self {
            Self::Direct(values) => &values[id],
            Self::Shared {
                symbols,
                start,
                len,
                values,
            } => {
                assert!(id < len, "text symbol is outside its block");
                &values[symbols.get(start + id)]
            },
        }
    }

    #[cfg(test)]
    pub(crate) const fn len(self) -> usize {
        match self {
            Self::Direct(values) => values.len(),
            Self::Shared { len, .. } => len,
        }
    }
}

/// Each row stores a symbol within its own block. Completed groups can
/// share the underlying text handles without changing any row's symbol.
#[derive(Clone, Debug, Default)]
pub(crate) struct BlockText {
    sealed: Vec<TextGroup>,
    pending: Vec<Box<[HistoryText]>>,
    active: Vec<HistoryText>,
    symbols: HashMap<usize, u16>,
}

impl BlockText {
    pub(crate) fn visit_text(&self, mut visit: impl FnMut(&HistoryText)) {
        let mut previous = None;
        for group in &self.sealed {
            match group {
                TextGroup::Direct(blocks) => {
                    for block in blocks {
                        block.iter().for_each(&mut visit);
                    }
                },
                TextGroup::Shared { values, .. } => {
                    let values = values.as_ref();
                    // Consecutive groups can point to the same catalog.
                    if !previous.is_some_and(|prior| std::ptr::eq(prior, values)) {
                        values.iter().for_each(&mut visit);
                        previous = Some(values);
                    }
                },
            }
        }
        for block in &self.pending {
            block.iter().for_each(&mut visit);
        }
        self.active.iter().for_each(visit);
    }

    pub(crate) fn seal(&mut self) {
        if !self.active.is_empty() {
            self.pending
                .push(std::mem::take(&mut self.active).into_boxed_slice());
            self.symbols.clear();
            if self.pending.len() == TEXT_GROUP_BLOCKS {
                let group = match TextGroup::share(&self.pending) {
                    Some(shared) => {
                        self.pending.clear();
                        shared
                    },
                    None => TextGroup::Direct(std::mem::take(&mut self.pending).into_boxed_slice()),
                };
                self.sealed.push(group);
                if self.sealed.len().is_multiple_of(TEXT_CATALOG_GROUPS) {
                    let start = self.sealed.len() - TEXT_CATALOG_GROUPS;
                    let _ = TextGroup::pool_catalogs(&mut self.sealed[start..]);
                }
            }
        }
    }

    pub(crate) fn symbol(&mut self, value: HistoryText) -> u16 {
        // Owning the handle in the block keeps its address valid as a key.
        *self
            .symbols
            .entry(value.allocation_id())
            .or_insert_with(|| {
                let id =
                    u16::try_from(self.active.len()).expect("history block bounds its text count");
                self.active.push(value);
                id
            })
    }

    pub(crate) fn at(&self, index: usize) -> BlockTextView<'_> {
        let block = index / BLOCK;
        let within_group = block % TEXT_GROUP_BLOCKS;
        self.sealed.get(block / TEXT_GROUP_BLOCKS).map_or_else(
            || {
                BlockTextView::Direct(
                    self.pending
                        .get(within_group)
                        .map_or(self.active.as_slice(), AsRef::as_ref),
                )
            },
            |group| group.block(within_group),
        )
    }
}

#[derive(Clone, Debug)]
pub struct History<T> {
    blocks: Vec<Vec<T>>,
    len: usize,
}

impl<T> Default for History<T> {
    fn default() -> Self {
        Self {
            blocks: Vec::new(),
            len: 0,
        }
    }
}

impl<T> History<T> {
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[must_use]
    pub fn last(&self) -> Option<&T> {
        self.blocks.last().and_then(|block| block.last())
    }

    pub fn push(&mut self, item: T) {
        if self.len.is_multiple_of(BLOCK) {
            self.blocks.push(Vec::new());
        }
        self.blocks[self.len / BLOCK].push(item);
        self.len += 1;
    }

    #[must_use]
    pub fn iter(&self) -> HistoryIter<'_, T> {
        self.range(0..self.len)
    }

    /// Visit a contiguous set of the original history offsets.
    ///
    /// # Panics
    ///
    /// Panics if the end of the range lies beyond the history.
    #[must_use]
    pub fn range(&self, range: Range<usize>) -> HistoryIter<'_, T> {
        assert!(range.end <= self.len, "history range ends past its length");
        HistoryIter {
            history: self,
            offsets: range,
        }
    }
}

impl<T> Index<usize> for History<T> {
    type Output = T;

    fn index(&self, index: usize) -> &T {
        &self.blocks[index / BLOCK][index % BLOCK]
    }
}

impl<T> IndexMut<usize> for History<T> {
    fn index_mut(&mut self, index: usize) -> &mut T {
        &mut self.blocks[index / BLOCK][index % BLOCK]
    }
}

impl<T> Extend<T> for History<T> {
    fn extend<I: IntoIterator<Item = T>>(&mut self, values: I) {
        for value in values {
            self.push(value);
        }
    }
}

impl<T> FromIterator<T> for History<T> {
    fn from_iter<I: IntoIterator<Item = T>>(values: I) -> Self {
        let mut history = Self::default();
        history.extend(values);
        history
    }
}

#[derive(Clone, Debug)]
pub struct HistoryIter<'a, T> {
    history: &'a History<T>,
    offsets: Range<usize>,
}

impl<'a, T> Iterator for HistoryIter<'a, T> {
    type Item = &'a T;

    fn next(&mut self) -> Option<Self::Item> {
        self.offsets.next().map(|i| &self.history[i])
    }

    fn nth(&mut self, n: usize) -> Option<Self::Item> {
        self.offsets.nth(n).map(|i| &self.history[i])
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.offsets.size_hint()
    }
}

impl<T> DoubleEndedIterator for HistoryIter<'_, T> {
    fn next_back(&mut self) -> Option<Self::Item> {
        self.offsets.next_back().map(|i| &self.history[i])
    }

    fn nth_back(&mut self, n: usize) -> Option<Self::Item> {
        self.offsets.nth_back(n).map(|i| &self.history[i])
    }
}

impl<T> ExactSizeIterator for HistoryIter<'_, T> {}

impl<'a, T> IntoIterator for &'a History<T> {
    type Item = &'a T;
    type IntoIter = HistoryIter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<T: Serialize> Serialize for History<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self)
    }
}

struct HistoryVisitor<T>(std::marker::PhantomData<T>);

impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for HistoryVisitor<T> {
    type Value = History<T>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an ordered history")
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(
        self,
        mut sequence: A,
    ) -> Result<History<T>, A::Error> {
        let mut history = History::default();
        while let Some(item) = sequence.next_element()? {
            history.push(item);
        }
        Ok(history)
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for History<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_seq(HistoryVisitor(std::marker::PhantomData))
    }
}

#[cfg(test)]
mod tests {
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
}
