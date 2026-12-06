//! Keep compact event records and one copy of each text handle within a
//! history block. The save and observer still see the full ordered events.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::ops::Range;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::history::BLOCK;
use crate::{Event, EventKind, History, HistoryText, Place};

const NO_TEXT: u16 = u16::MAX;
const WIDE_TURN: u32 = u32::MAX;
const SPOKEN: u8 = 1;
const DIVINE: u8 = 2;
const INTENSITY: u8 = 4;
const GROUNDED: u8 = 8;
const _: () = assert!(4 * BLOCK < NO_TEXT as usize);

#[derive(Clone, Debug)]
struct BlockText {
    first_turn: u64,
    values: Vec<HistoryText>,
}

#[derive(Clone, Copy, Debug)]
struct PackedEvent {
    actor: u16,
    action: u16,
    text: u16,
    social: u16,
    turn: u32,
    intensity: f32,
    grounded: f32,
    place: Place,
    kind: EventKind,
    flags: u8,
}

/// Append-only history with the same offsets and JSON sequence as its events.
#[derive(Clone, Debug, Default)]
pub struct EventHistory {
    events: History<PackedEvent>,
    blocks: Vec<BlockText>,
    wide_turns: BTreeMap<usize, u64>,
    active_text: HashMap<usize, u16>,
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
            self.active_text.clear();
            self.blocks.push(BlockText {
                first_turn: event.turn,
                values: Vec::new(),
            });
        }
        let block = &mut self.blocks[index / BLOCK];
        let turn = event
            .turn
            .checked_sub(block.first_turn)
            .and_then(|offset| u32::try_from(offset).ok())
            .unwrap_or(WIDE_TURN);
        if turn == WIDE_TURN {
            self.wide_turns.insert(index, event.turn);
        }
        let mut symbol = |value: HistoryText| {
            // A handle remains owned by the block for as long as its address
            // is in the lookup table. Equal addresses share the same text.
            *self
                .active_text
                .entry(value.allocation_id())
                .or_insert_with(|| {
                    #[allow(
                        clippy::cast_possible_truncation,
                        reason = "the block size bounds text ids"
                    )]
                    let id = block.values.len() as u16;
                    block.values.push(value);
                    id
                })
        };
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
            intensity: event.intensity.unwrap_or_default(),
            grounded: event.grounded.unwrap_or_default(),
            place: event.place,
            kind: event.kind,
            flags,
        });
    }

    fn view(&self, index: usize, event: PackedEvent) -> Event<&HistoryText> {
        let block = &self.blocks[index / BLOCK];
        let text = |id: u16| &block.values[usize::from(id)];
        Event {
            turn: if event.turn == WIDE_TURN {
                self.wide_turns[&index]
            } else {
                block.first_turn + u64::from(event.turn)
            },
            actor: text(event.actor),
            place: event.place,
            kind: event.kind,
            action: text(event.action),
            text: text(event.text),
            spoken: event.flags & SPOKEN != 0,
            social: (event.social != NO_TEXT).then(|| text(event.social)),
            intensity: (event.flags & INTENSITY != 0).then_some(event.intensity),
            grounded: (event.flags & GROUNDED != 0).then_some(event.grounded),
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
        assert_eq!(packed.blocks[0].values.len(), 4);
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
}
