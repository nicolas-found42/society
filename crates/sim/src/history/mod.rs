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
mod tests;
