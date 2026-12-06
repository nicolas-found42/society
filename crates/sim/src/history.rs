//! Append-heavy history with stable indices and bounded spare capacity. Disk
//! and observer views keep the same flat sequence.

use std::collections::HashMap;
use std::fmt;
use std::ops::{Index, IndexMut, Range};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::HistoryText;

pub(crate) const BLOCK: usize = 1024;

/// Text shared by rows in a single history block. Full blocks drop their
/// spare capacity and only the active block needs a reverse lookup.
#[derive(Clone, Debug, Default)]
pub(crate) struct BlockText {
    sealed: Vec<Box<[HistoryText]>>,
    active: Vec<HistoryText>,
    symbols: HashMap<usize, u16>,
}

impl BlockText {
    pub(crate) fn seal(&mut self) {
        if !self.active.is_empty() {
            self.sealed
                .push(std::mem::take(&mut self.active).into_boxed_slice());
            self.symbols.clear();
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

    pub(crate) fn at(&self, index: usize) -> &[HistoryText] {
        self.sealed
            .get(index / BLOCK)
            .map_or(self.active.as_slice(), AsRef::as_ref)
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
