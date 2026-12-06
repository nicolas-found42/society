//! The on-disk fact sequence is also the observer's public view. In memory,
//! most facts have sequential IDs and short timestamps. Only blocks with
//! custom IDs and rows with unusual dates need additional storage.

use std::collections::BTreeMap;
use std::fmt;
use std::ops::Range;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::history::{BlockText, BLOCK};
use crate::{Fact, History, HistoryText};

const EXTENDED: u32 = u32::MAX;
const _: () = assert!(2 * BLOCK <= u16::MAX as usize);

#[derive(Clone, Copy, Debug)]
struct Dates {
    valid: u64,
    invalid: Option<u64>,
    expired: Option<u64>,
}

impl Dates {
    fn inline(self) -> Option<(u32, u32)> {
        if self.expired.is_some() {
            return None;
        }
        let valid_at = u32::try_from(self.valid)
            .ok()
            .filter(|&tick| tick != EXTENDED)?;
        let invalid_at = match self.invalid {
            Some(tick) => u32::try_from(tick).ok().filter(|&tick| tick != EXTENDED)?,
            None => EXTENDED,
        };
        Some((valid_at, invalid_at))
    }

    const fn live(self, tick: u64) -> bool {
        !matches!(self.invalid, Some(invalid) if invalid <= tick) && self.expired.is_none()
    }
}

#[derive(Clone, Debug)]
struct PackedFact {
    subject: u16,
    text: u16,
    valid_at: u32,
    invalid_at: u32,
    confidence: f32,
}

/// Ordered fact history with flat, backward-compatible serialization.
#[derive(Clone, Debug, Default)]
pub struct FactHistory {
    facts: History<PackedFact>,
    text: BlockText,
    custom_ids: BTreeMap<usize, Vec<u64>>,
    extended: BTreeMap<usize, Dates>,
}

const fn ordinal_id(index: usize) -> u64 {
    index as u64 + 1
}

impl FactHistory {
    #[must_use]
    pub const fn len(&self) -> usize {
        self.facts.len()
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.facts.is_empty()
    }

    fn dates(&self, index: usize, fact: &PackedFact) -> Dates {
        if fact.valid_at == EXTENDED {
            self.extended[&index]
        } else {
            Dates {
                valid: u64::from(fact.valid_at),
                invalid: (fact.invalid_at != EXTENDED).then_some(u64::from(fact.invalid_at)),
                expired: None,
            }
        }
    }

    pub fn push(&mut self, fact: Fact) {
        let index = self.facts.len();
        if index.is_multiple_of(BLOCK) {
            self.text.seal();
        }
        self.record_id(index, fact.id);
        let dates = Dates {
            valid: fact.valid_at,
            invalid: fact.invalid_at,
            expired: fact.expired_at,
        };
        let (valid_at, invalid_at) = Self::encode_dates(&mut self.extended, index, dates, false);
        self.facts.push(PackedFact {
            subject: self.text.symbol(fact.subject),
            text: self.text.symbol(fact.text),
            valid_at,
            invalid_at,
            confidence: fact.confidence,
        });
    }

    fn record_id(&mut self, index: usize, id: u64) {
        let block = index / BLOCK;
        if let Some(ids) = self.custom_ids.get_mut(&block) {
            ids.push(id);
        } else if id != ordinal_id(index) {
            // A dense list caps the extra storage even for legacy histories
            // in which every ID differs. Generated blocks need no list.
            let mut ids = Vec::with_capacity(BLOCK);
            ids.extend((block * BLOCK..index).map(ordinal_id));
            ids.push(id);
            self.custom_ids.insert(block, ids);
        }
    }

    fn encode_dates(
        extended: &mut BTreeMap<usize, Dates>,
        index: usize,
        dates: Dates,
        was_extended: bool,
    ) -> (u32, u32) {
        if let Some(inline) = dates.inline() {
            if was_extended {
                extended.remove(&index);
            }
            inline
        } else {
            extended.insert(index, dates);
            (EXTENDED, 0)
        }
    }

    pub(crate) fn invalid_at(&self, index: usize) -> Option<u64> {
        self.dates(index, &self.facts[index]).invalid
    }

    pub(crate) fn set_invalid_at(&mut self, index: usize, invalid_at: Option<u64>) {
        let mut dates = self.dates(index, &self.facts[index]);
        dates.invalid = invalid_at;
        let fact = &mut self.facts[index];
        (fact.valid_at, fact.invalid_at) =
            Self::encode_dates(&mut self.extended, index, dates, fact.valid_at == EXTENDED);
    }

    pub(crate) fn live_offsets(&self, tick: u64) -> impl Iterator<Item = usize> + '_ {
        self.facts
            .iter()
            .enumerate()
            .filter_map(move |(index, fact)| self.dates(index, fact).live(tick).then_some(index))
    }

    #[must_use]
    pub fn confidences_are_finite(&self) -> bool {
        self.facts.iter().all(|f| f.confidence.is_finite())
    }

    fn view<'a>(&'a self, index: usize, fact: &PackedFact) -> Fact<&'a HistoryText> {
        let dates = self.dates(index, fact);
        let texts = self.text.at(index);
        Fact {
            id: self
                .custom_ids
                .get(&(index / BLOCK))
                .map_or_else(|| ordinal_id(index), |ids| ids[index % BLOCK]),
            subject: &texts[usize::from(fact.subject)],
            text: &texts[usize::from(fact.text)],
            valid_at: dates.valid,
            invalid_at: dates.invalid,
            expired_at: dates.expired,
            confidence: fact.confidence,
        }
    }

    #[must_use]
    pub fn get(&self, index: usize) -> Option<Fact<&HistoryText>> {
        (index < self.len()).then(|| self.view(index, &self.facts[index]))
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = Fact<&HistoryText>> + DoubleEndedIterator {
        self.range(0..self.len())
    }

    /// Visit the specified offsets in the original history.
    ///
    /// # Panics
    ///
    /// Panics if the range ends past the history length.
    pub fn range(
        &self,
        range: Range<usize>,
    ) -> impl ExactSizeIterator<Item = Fact<&HistoryText>> + DoubleEndedIterator {
        let start = range.start;
        self.facts
            .range(range)
            .enumerate()
            .map(move |(offset, fact)| self.view(start + offset, fact))
    }
}

impl Extend<Fact> for FactHistory {
    fn extend<I: IntoIterator<Item = Fact>>(&mut self, values: I) {
        for fact in values {
            self.push(fact);
        }
    }
}

impl Serialize for FactHistory {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.iter())
    }
}

struct FactHistoryVisitor;

impl<'de> serde::de::Visitor<'de> for FactHistoryVisitor {
    type Value = FactHistory;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an ordered fact history")
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(
        self,
        mut sequence: A,
    ) -> Result<FactHistory, A::Error> {
        let mut history = FactHistory::default();
        while let Some(item) = sequence.next_element()? {
            history.push(item);
        }
        Ok(history)
    }
}

impl<'de> Deserialize<'de> for FactHistory {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_seq(FactHistoryVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_ids_backfill_one_block_and_do_not_spill_into_the_next() {
        assert_eq!(size_of::<PackedFact>(), 16);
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
        original[BLOCK].valid_at = u64::from(EXTENDED);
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
        let large = u64::from(EXTENDED);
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
}
