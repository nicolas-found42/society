//! Keep compact event records and share text handles and ratings within a
//! history block. The save and observer still see the full ordered events.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::ops::Range;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::history::{BlockText, BLOCK};
use crate::{Event, EventKind, History, HistoryText, Place};

const NO_TEXT: u16 = u16::MAX;
const WIDE_TURN: u16 = u16::MAX;
// Keep offsets short even when only an annual census emits events.
const TURN_BLOCK: usize = BLOCK / 4;
const SPOKEN: u8 = 1;
const DIVINE: u8 = 2;
const INTENSITY: u8 = 4;
const GROUNDED: u8 = 8;
const _: () = assert!(4 * BLOCK < NO_TEXT as usize);

#[derive(Clone, Copy, Debug)]
struct PackedEvent {
    actor: u16,
    action: u16,
    text: u16,
    social: u16,
    turn: u16,
    ratings: u16,
    place: Place,
    kind: EventKind,
    flags: u8,
}

const _: () = assert!(size_of::<PackedEvent>() == 16);

type RatingBits = [u32; 2];

/// Keep exact float bits. Event flags distinguish a missing rating from zero.
#[derive(Clone, Debug, Default)]
struct EventRatings {
    sealed: Vec<Box<[RatingBits]>>,
    active: Vec<RatingBits>,
    indices: HashMap<RatingBits, u16>,
}

impl EventRatings {
    fn seal(&mut self) {
        if !self.active.is_empty() {
            self.sealed
                .push(std::mem::take(&mut self.active).into_boxed_slice());
            self.indices.clear();
        }
    }

    fn index(&mut self, ratings: RatingBits) -> u16 {
        *self.indices.entry(ratings).or_insert_with(|| {
            let id = u16::try_from(self.active.len()).expect("one rating pair per event");
            self.active.push(ratings);
            id
        })
    }

    fn get(&self, block: usize, id: u16) -> RatingBits {
        self.sealed
            .get(block)
            .map_or(self.active.as_slice(), AsRef::as_ref)[usize::from(id)]
    }
}

/// Append-only history with the same offsets and JSON sequence as its events.
#[derive(Clone, Debug, Default)]
pub struct EventHistory {
    events: History<PackedEvent>,
    first_turns: Vec<u64>,
    text: BlockText,
    ratings: EventRatings,
    wide_turns: BTreeMap<usize, u64>,
}

impl EventHistory {
    #[must_use]
    pub const fn len(&self) -> usize {
        self.events.len()
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    pub fn push(&mut self, event: Event) {
        let index = self.events.len();
        if index.is_multiple_of(BLOCK) {
            self.text.seal();
            self.ratings.seal();
        }
        if index.is_multiple_of(TURN_BLOCK) {
            self.first_turns.push(event.turn);
        }
        let turn = event
            .turn
            .checked_sub(self.first_turns[index / TURN_BLOCK])
            .and_then(|offset| u16::try_from(offset).ok())
            .unwrap_or(WIDE_TURN);
        if turn == WIDE_TURN {
            self.wide_turns.insert(index, event.turn);
        }
        let mut symbol = |value| self.text.symbol(value);
        let mut flags = 0;
        for (present, flag) in [
            (event.spoken, SPOKEN),
            (event.divine, DIVINE),
            (event.intensity.is_some(), INTENSITY),
            (event.grounded.is_some(), GROUNDED),
        ] {
            if present {
                flags |= flag;
            }
        }
        self.events.push(PackedEvent {
            actor: symbol(event.actor),
            action: symbol(event.action),
            text: symbol(event.text),
            social: event.social.map_or(NO_TEXT, symbol),
            turn,
            ratings: self.ratings.index([
                event.intensity.unwrap_or_default().to_bits(),
                event.grounded.unwrap_or_default().to_bits(),
            ]),
            place: event.place,
            kind: event.kind,
            flags,
        });
    }

    fn view(&self, index: usize, event: PackedEvent) -> Event<&HistoryText> {
        let values = self.text.at(index);
        let text = |id: u16| &values[usize::from(id)];
        let [intensity, grounded] = self.ratings.get(index / BLOCK, event.ratings);
        Event {
            turn: if event.turn == WIDE_TURN {
                self.wide_turns[&index]
            } else {
                self.first_turns[index / TURN_BLOCK] + u64::from(event.turn)
            },
            actor: text(event.actor),
            place: event.place,
            kind: event.kind,
            action: text(event.action),
            text: text(event.text),
            spoken: event.flags & SPOKEN != 0,
            social: (event.social != NO_TEXT).then(|| text(event.social)),
            intensity: (event.flags & INTENSITY != 0).then_some(f32::from_bits(intensity)),
            grounded: (event.flags & GROUNDED != 0).then_some(f32::from_bits(grounded)),
            divine: event.flags & DIVINE != 0,
        }
    }

    #[must_use]
    pub fn last(&self) -> Option<Event<&HistoryText>> {
        self.events
            .last()
            .map(|&event| self.view(self.len() - 1, event))
    }

    pub fn iter(
        &self,
    ) -> impl ExactSizeIterator<Item = Event<&HistoryText>> + DoubleEndedIterator + Clone {
        self.range(0..self.len())
    }

    /// Visit a contiguous set of original event offsets.
    ///
    /// # Panics
    ///
    /// Panics if the end of the range lies beyond the history.
    pub fn range(
        &self,
        range: Range<usize>,
    ) -> impl ExactSizeIterator<Item = Event<&HistoryText>> + DoubleEndedIterator + Clone {
        let start = range.start;
        self.events
            .range(range)
            .enumerate()
            .map(move |(i, &event)| self.view(start + i, event))
    }
}

impl Extend<Event> for EventHistory {
    fn extend<I: IntoIterator<Item = Event>>(&mut self, values: I) {
        for event in values {
            self.push(event);
        }
    }
}

impl FromIterator<Event> for EventHistory {
    fn from_iter<I: IntoIterator<Item = Event>>(values: I) -> Self {
        let mut history = Self::default();
        history.extend(values);
        history
    }
}

impl Serialize for EventHistory {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.iter())
    }
}

struct EventHistoryVisitor;

impl<'de> serde::de::Visitor<'de> for EventHistoryVisitor {
    type Value = EventHistory;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an ordered event history")
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(
        self,
        mut sequence: A,
    ) -> Result<EventHistory, A::Error> {
        let mut history = EventHistory::default();
        while let Some(event) = sequence.next_element()? {
            history.push(event);
        }
        Ok(history)
    }
}

impl<'de> Deserialize<'de> for EventHistory {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_seq(EventHistoryVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_event_history_preserves_order_flags_and_full_width_turns() {
        let event: Event = Event {
            turn: 14,
            actor: "Ada".into(),
            place: Place::Hut,
            kind: EventKind::Speech,
            action: "speak".into(),
            text: "Ada speaks".into(),
            spoken: true,
            social: Some("greet".into()),
            intensity: Some(-0.0),
            grounded: Some(0.0),
            divine: false,
        };
        let mut flat = vec![event.clone(); BLOCK - 1];
        flat.push(Event {
            turn: u64::MAX,
            divine: true,
            ..event.clone()
        });
        flat.push(Event {
            turn: u64::MAX,
            social: None,
            intensity: None,
            ..event.clone()
        });
        flat.push(event);
        let bytes = serde_json::to_vec(&flat).unwrap();
        let packed: EventHistory =
            crate::intern_history_during(|| serde_json::from_slice(&bytes)).unwrap();
        assert_eq!(serde_json::to_vec(&packed).unwrap(), bytes);
        assert_eq!(packed.text.at(0).len(), 4);
        assert_eq!(packed.wide_turns.len(), 2);
        assert_eq!(
            packed
                .range(BLOCK - 2..BLOCK + 2)
                .rev()
                .map(|e| e.turn)
                .collect::<Vec<_>>(),
            [14, u64::MAX, u64::MAX, 14]
        );
        assert_eq!(
            packed.last().unwrap().intensity.unwrap().to_bits(),
            (-0.0_f32).to_bits()
        );
    }

    #[test]
    fn large_rating_tables_and_turn_escape_keep_exact_event_values() {
        let event = Event {
            turn: 12,
            actor: "Ada".into(),
            place: Place::Hut,
            kind: EventKind::Speech,
            action: "speak".into(),
            text: "".into(),
            spoken: true,
            social: None,
            intensity: None,
            grounded: None,
            divine: false,
        };
        let mut history = EventHistory::default();
        history.push(event.clone());
        history.push(Event {
            turn: 12 + u64::from(WIDE_TURN) - 1,
            intensity: Some(0.0),
            ..event.clone()
        });
        history.push(Event {
            turn: 12 + u64::from(WIDE_TURN),
            intensity: Some(-0.0),
            ..event.clone()
        });
        for index in 3..BLOCK {
            history.push(Event {
                intensity: Some(f32::from_bits(0x7fc0_0000 | index as u32)),
                ..event.clone()
            });
        }
        history.push(Event {
            grounded: Some(0.0),
            ..event
        });

        assert_eq!(history.wide_turns.keys().copied().collect::<Vec<_>>(), [2]);
        assert_eq!(history.ratings.sealed[0].len(), BLOCK - 1);
        assert_eq!(history.ratings.active.len(), 1);
        let cloned = history.clone();
        let mut first = cloned.range(0..3);
        assert!(first.next().unwrap().intensity.is_none());
        let inline = first.next().unwrap();
        assert_eq!(inline.turn, 12 + u64::from(WIDE_TURN) - 1);
        assert_eq!(inline.intensity.unwrap().to_bits(), 0);
        let wide = first.next().unwrap();
        assert_eq!(wide.turn, 12 + u64::from(WIDE_TURN));
        assert_eq!(wide.intensity.unwrap().to_bits(), (-0.0_f32).to_bits());
        let mut end = cloned.range(BLOCK - 1..BLOCK + 1).rev();
        assert_eq!(end.next().unwrap().grounded.unwrap().to_bits(), 0);
        assert_eq!(
            end.next().unwrap().intensity.unwrap().to_bits(),
            0x7fc0_0000 | (BLOCK - 1) as u32,
        );
    }

    #[test]
    fn annual_censuses_fit_inline_across_a_full_history_block() {
        let census = Event {
            turn: 144,
            actor: "Census".into(),
            place: Place::Hut,
            kind: EventKind::System,
            action: "ward_census".into(),
            text: "Annual census".into(),
            spoken: false,
            social: None,
            intensity: None,
            grounded: None,
            divine: false,
        };
        let first = u64::MAX - 144 * BLOCK as u64;
        let marks = (0..=BLOCK).map(|index| first + 144 * index as u64);
        let history: EventHistory = marks
            .clone()
            .map(|turn| Event {
                turn,
                ..census.clone()
            })
            .collect();
        assert!(history.wide_turns.is_empty());
        assert!(history.iter().map(|event| event.turn).eq(marks));
    }
}
