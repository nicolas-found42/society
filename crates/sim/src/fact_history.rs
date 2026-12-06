//! The on-disk fact sequence is also the observer's public view. In memory,
//! most facts have short timestamps and no expiry, so store their fields
//! compactly and keep unusual timestamps in a sparse extension table.

use std::collections::BTreeMap;
use std::fmt;
use std::ops::Range;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{Fact, History, HistoryText};

const EXTENDED: u32 = u32::MAX;

#[derive(Clone, Copy, Debug)]
struct Dates {
    id: u64,
    valid_at: u64,
    invalid_at: Option<u64>,
    expired_at: Option<u64>,
}

impl Dates {
    fn inline(self) -> Option<(u32, u32, u32)> {
        if self.expired_at.is_some() {
            return None;
        }
        let id = u32::try_from(self.id).ok().filter(|&id| id != EXTENDED)?;
        let valid_at = u32::try_from(self.valid_at).ok()?;
        let invalid_at = match self.invalid_at {
            Some(tick) => u32::try_from(tick).ok().filter(|&tick| tick != EXTENDED)?,
            None => EXTENDED,
        };
        Some((id, valid_at, invalid_at))
    }

    const fn live(self, tick: u64) -> bool {
        !matches!(self.invalid_at, Some(invalid) if invalid <= tick) && self.expired_at.is_none()
    }
}

#[derive(Clone, Debug)]
struct PackedFact {
    subject: HistoryText,
    text: HistoryText,
    id: u32,
    valid_at: u32,
    invalid_at: u32,
    confidence: f32,
}

/// Ordered fact history with flat, backward-compatible serialization.
#[derive(Clone, Debug, Default)]
pub struct FactHistory {
    facts: History<PackedFact>,
    extended: BTreeMap<usize, Dates>,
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
        if fact.id == EXTENDED {
            self.extended[&index]
        } else {
            Dates {
                id: u64::from(fact.id),
                valid_at: u64::from(fact.valid_at),
                invalid_at: (fact.invalid_at != EXTENDED).then_some(u64::from(fact.invalid_at)),
                expired_at: None,
            }
        }
    }

    pub fn push(&mut self, fact: Fact) {
        let dates = Dates {
            id: fact.id,
            valid_at: fact.valid_at,
            invalid_at: fact.invalid_at,
            expired_at: fact.expired_at,
        };
        let (id, valid_at, invalid_at) =
            Self::encode_dates(&mut self.extended, self.facts.len(), dates, false);
        self.facts.push(PackedFact {
            subject: fact.subject,
            text: fact.text,
            id,
            valid_at,
            invalid_at,
            confidence: fact.confidence,
        });
    }

    fn encode_dates(
        extended: &mut BTreeMap<usize, Dates>,
        index: usize,
        dates: Dates,
        was_extended: bool,
    ) -> (u32, u32, u32) {
        if let Some(inline) = dates.inline() {
            if was_extended {
                extended.remove(&index);
            }
            inline
        } else {
            extended.insert(index, dates);
            (EXTENDED, 0, 0)
        }
    }

    pub(crate) fn invalid_at(&self, index: usize) -> Option<u64> {
        self.dates(index, &self.facts[index]).invalid_at
    }

    pub(crate) fn set_invalid_at(&mut self, index: usize, invalid_at: Option<u64>) {
        let mut dates = self.dates(index, &self.facts[index]);
        dates.invalid_at = invalid_at;
        let fact = &mut self.facts[index];
        (fact.id, fact.valid_at, fact.invalid_at) =
            Self::encode_dates(&mut self.extended, index, dates, fact.id == EXTENDED);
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

    fn view<'a>(&self, index: usize, fact: &'a PackedFact) -> Fact<&'a HistoryText> {
        let dates = self.dates(index, fact);
        Fact {
            id: dates.id,
            subject: &fact.subject,
            text: &fact.text,
            valid_at: dates.valid_at,
            invalid_at: dates.invalid_at,
            expired_at: dates.expired_at,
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
