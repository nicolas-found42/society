//! Keep compact event records and share text handles and ratings within a
//! history block. The save and observer still see the full ordered events.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::ops::Range;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::history::{BlockText, BLOCK};
use crate::history_text::CheckpointText;
use crate::{Event, EventKind, HistoryText, Place};

const NO_TEXT: u16 = u16::MAX;
const TURN_BLOCK: usize = BLOCK / 4;
// Low to high: 10 turn bits, 10 rating bits, 5 kind bits, 3 place bits, 4 flags.
const TURN_MASK: u16 = (1 << 10) - 1;
const MEDIUM_TURN: u16 = TURN_MASK - 1;
const WIDE_TURN: u16 = TURN_MASK;
const RATING_SHIFT: u32 = 10;
const RATING_MASK: u32 = (1 << 10) - 1;
const KIND_SHIFT: u32 = 20;
const KIND_MASK: u32 = (1 << 5) - 1;
const PLACE_SHIFT: u32 = 25;
const PLACE_MASK: u32 = (1 << 3) - 1;
const FLAGS_SHIFT: u32 = 28;
const SPOKEN: u8 = 1;
const DIVINE: u8 = 2;
const INTENSITY: u8 = 4;
const GROUNDED: u8 = 8;
const _: () = {
    assert!(4 * BLOCK < NO_TEXT as usize);
    assert!(BLOCK - 1 <= RATING_MASK as usize);
    assert!(EventKind::ALL.len() - 1 <= KIND_MASK as usize);
    assert!(Place::ALL.len() - 1 <= PLACE_MASK as usize);
    let mut index = 0;
    while index < EventKind::ALL.len() {
        assert!(EventKind::ALL[index] as usize == index);
        index += 1;
    }
    index = 0;
    while index < Place::ALL.len() {
        assert!(Place::ALL[index] as usize == index);
        index += 1;
    }
};

#[derive(Clone, Copy, Debug)]
struct PackedEvent {
    actor: u16,
    action: u16,
    text: u16,
    social: u16,
    metadata: u32,
}

const _: () = assert!(size_of::<PackedEvent>() == 12);

type EventLabels = [u16; 3];

#[derive(Clone, Copy, Debug)]
struct CompactEvent {
    labels: u16,
    text: u16,
    metadata: u32,
}

const _: () = assert!(size_of::<CompactEvent>() == 8);

// The table must cost less than the bytes saved by the shorter rows.
const MAX_LABEL_SETS: usize =
    ((size_of::<PackedEvent>() - size_of::<CompactEvent>()) * BLOCK - 1) / size_of::<EventLabels>();

// Low to high: 9 label bits, 10 text bits, 5 rating bits, 8 turn bits.
// The label table also holds kind, place and flags in their original order.
type DenseLabels = [u16; 4];
const DENSE_TEXT_SHIFT: u32 = 9;
const DENSE_LABEL_MASK: u32 = (1 << DENSE_TEXT_SHIFT) - 1;
const DENSE_TEXT_MASK: u32 = (1 << 10) - 1;
const DENSE_RATING_SHIFT: u32 = DENSE_TEXT_SHIFT + 10;
const DENSE_RATING_MASK: u32 = (1 << 5) - 1;
const DENSE_TURN_SHIFT: u32 = DENSE_RATING_SHIFT + 5;
const DENSE_ROW_BYTES: usize = 3;
const TURN_WORD_ROWS: usize = u64::BITS as usize;
const TURN_WORDS: usize = BLOCK / TURN_WORD_ROWS;
const TURN_PREFIX_START: usize = TURN_WORDS * size_of::<u64>();
const TURN_VALUES_START: usize = TURN_PREFIX_START + TURN_WORDS * size_of::<u16>();
const _: () = {
    assert!(DENSE_ROW_BYTES * 8 == DENSE_TURN_SHIFT as usize);
    assert!(DENSE_TURN_SHIFT + u8::BITS == u32::BITS);
    assert!(BLOCK.is_multiple_of(TURN_WORD_ROWS) && BLOCK <= u16::MAX as usize);
    assert!(
        size_of::<u32>() * BLOCK + (1 << DENSE_TEXT_SHIFT) * size_of::<DenseLabels>()
            <= size_of::<CompactEvent>() * BLOCK
    );
};

/// One bit marks the start of each run of equal turn offsets. The prefix
/// counts allow an arbitrary row to find its run with one population count,
/// including when no new run started in that word.
#[derive(Clone, Debug)]
struct TurnRuns(Box<[u8]>);

impl TurnRuns {
    fn new(masks: [u64; TURN_WORDS], preceding: [u16; TURN_WORDS], offsets: Vec<u8>) -> Self {
        let mut bytes = Vec::with_capacity(TURN_VALUES_START + offsets.len());
        bytes.extend(masks.into_iter().flat_map(u64::to_le_bytes));
        bytes.extend(preceding.into_iter().flat_map(u16::to_le_bytes));
        bytes.extend(offsets);
        Self(bytes.into_boxed_slice())
    }

    fn offset(&self, index: usize) -> u8 {
        let word = index / TURN_WORD_ROWS;
        let bit = index % TURN_WORD_ROWS;
        let through_row = u64::MAX >> (TURN_WORD_ROWS - 1 - bit);
        let start = word * size_of::<u64>();
        let mask = u64::from_le_bytes(self.0[start..start + 8].try_into().expect("run mask"));
        let prefix = TURN_PREFIX_START + word * size_of::<u16>();
        let count = (mask & through_row).count_ones() as usize;
        let preceding = u16::from_le_bytes([self.0[prefix], self.0[prefix + 1]]);
        self.0[TURN_VALUES_START + usize::from(preceding) + count - 1]
    }
}

#[derive(Clone, Debug)]
enum DenseRows {
    Words(Box<[u32]>),
    Runs {
        rows: Box<[[u8; DENSE_ROW_BYTES]; BLOCK]>,
        turns: TurnRuns,
    },
}

impl DenseRows {
    fn seal(words: Vec<u32>) -> Self {
        debug_assert_eq!(words.len(), BLOCK);
        let mut masks = [0; TURN_WORDS];
        let mut preceding = [0; TURN_WORDS];
        let mut offsets = Vec::new();
        let mut previous = None;
        // Account for the extra index and its pointer before keeping runs.
        let room = BLOCK - TURN_VALUES_START - size_of::<usize>();
        for (index, word) in words.as_chunks::<TURN_WORD_ROWS>().0.iter().enumerate() {
            preceding[index] = offsets.len() as u16;
            for (bit, &row) in word.iter().enumerate() {
                let turn = (row >> DENSE_TURN_SHIFT) as u8;
                if previous != Some(turn) {
                    if offsets.len() + 1 >= room {
                        return Self::Words(words.into_boxed_slice());
                    }
                    masks[index] |= 1 << bit;
                    offsets.push(turn);
                    previous = Some(turn);
                }
            }
        }
        // Keep the fixed-width rows and the small index in separate exact
        // allocations. A few extra bytes can move the rows up a size class.
        let rows: Box<[_]> = words
            .into_iter()
            .map(|row| {
                let [low, middle, high, _] = row.to_le_bytes();
                [low, middle, high]
            })
            .collect();
        Self::Runs {
            rows: rows.try_into().expect("sealed event block has every row"),
            turns: TurnRuns::new(masks, preceding, offsets),
        }
    }

    fn at(&self, index: usize) -> u32 {
        match self {
            Self::Words(rows) => rows[index],
            Self::Runs { rows, turns } => {
                let [low, middle, high] = rows[index];
                u32::from_le_bytes([low, middle, high, turns.offset(index)])
            },
        }
    }
}

#[derive(Clone, Debug)]
enum EventBlock {
    Dense {
        rows: DenseRows,
        labels: Box<[DenseLabels]>,
    },
    Compact {
        rows: Box<[CompactEvent]>,
        labels: Box<[EventLabels]>,
    },
    Full(Box<[PackedEvent]>),
}

impl EventBlock {
    fn seal(events: Vec<PackedEvent>) -> Self {
        debug_assert_eq!(events.len(), BLOCK);
        if let Some(dense) = Self::seal_dense(&events) {
            return dense;
        }
        let mut indices = HashMap::new();
        let mut labels = Vec::new();
        let mut rows = Vec::with_capacity(BLOCK);
        for event in &events {
            let key = [event.actor, event.action, event.social];
            let id = *indices.entry(key).or_insert_with(|| {
                let id = u16::try_from(labels.len()).expect("label sets are bounded by block size");
                labels.push(key);
                id
            });
            if labels.len() > MAX_LABEL_SETS {
                return Self::Full(events.into_boxed_slice());
            }
            rows.push(CompactEvent {
                labels: id,
                text: event.text,
                metadata: event.metadata,
            });
        }
        Self::Compact {
            rows: rows.into_boxed_slice(),
            labels: labels.into_boxed_slice(),
        }
    }

    fn seal_dense(events: &[PackedEvent]) -> Option<Self> {
        let mut indices = HashMap::new();
        let mut labels = Vec::new();
        let mut rows = Vec::with_capacity(BLOCK);
        for event in events {
            let turn = event.metadata & u32::from(TURN_MASK);
            let rating = (event.metadata >> RATING_SHIFT) & RATING_MASK;
            let text = u32::from(event.text);
            if turn > u32::from(u8::MAX) || rating > DENSE_RATING_MASK || text > DENSE_TEXT_MASK {
                // Longer offsets and both timestamp markers retain their wider rows.
                return None;
            }
            let key = [
                event.actor,
                event.action,
                event.social,
                (event.metadata >> KIND_SHIFT) as u16,
            ];
            let label = *indices.entry(key).or_insert_with(|| {
                let id = labels.len() as u32;
                labels.push(key);
                id
            });
            if label > DENSE_LABEL_MASK {
                return None;
            }
            rows.push(
                label
                    | (text << DENSE_TEXT_SHIFT)
                    | (rating << DENSE_RATING_SHIFT)
                    | (turn << DENSE_TURN_SHIFT),
            );
        }
        Some(Self::Dense {
            rows: DenseRows::seal(rows),
            labels: labels.into_boxed_slice(),
        })
    }

    fn at(&self, offset: usize) -> PackedEvent {
        match self {
            Self::Dense { rows, labels } => {
                let row = rows.at(offset);
                let [actor, action, social, attributes] = labels[(row & DENSE_LABEL_MASK) as usize];
                PackedEvent {
                    actor,
                    action,
                    social,
                    text: ((row >> DENSE_TEXT_SHIFT) & DENSE_TEXT_MASK) as u16,
                    metadata: (u32::from(attributes) << KIND_SHIFT)
                        | (((row >> DENSE_RATING_SHIFT) & DENSE_RATING_MASK) << RATING_SHIFT)
                        | (row >> DENSE_TURN_SHIFT),
                }
            },
            Self::Compact { rows, labels } => {
                let row = rows[offset];
                let [actor, action, social] = labels[usize::from(row.labels)];
                PackedEvent {
                    actor,
                    action,
                    text: row.text,
                    social,
                    metadata: row.metadata,
                }
            },
            Self::Full(rows) => rows[offset],
        }
    }
}

#[derive(Clone, Debug)]
struct TurnBlock {
    first: u64,
    // Sparse histories can need larger deltas for most rows in a block.
    offsets: Option<Box<[u16; TURN_BLOCK]>>,
}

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
    sealed: Vec<EventBlock>,
    active: Vec<PackedEvent>,
    turn_blocks: Vec<TurnBlock>,
    text: BlockText,
    ratings: EventRatings,
    wide_turns: BTreeMap<usize, u64>,
}

impl EventHistory {
    pub(crate) fn visit_text(&self, visit: impl FnMut(&HistoryText)) {
        self.text.visit_text(visit);
    }

    #[must_use]
    pub const fn len(&self) -> usize {
        self.sealed.len() * BLOCK + self.active.len()
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn push(&mut self, event: Event) {
        let index = self.len();
        if index.is_multiple_of(BLOCK) {
            if !self.active.is_empty() {
                self.sealed
                    .push(EventBlock::seal(std::mem::take(&mut self.active)));
            }
            self.text.seal();
            self.ratings.seal();
        }
        let turn = self.record_turn(index, event.turn);
        let ratings = self.ratings.index([
            event.intensity.unwrap_or_default().to_bits(),
            event.grounded.unwrap_or_default().to_bits(),
        ]);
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
        self.active.push(PackedEvent {
            actor: symbol(event.actor),
            action: symbol(event.action),
            text: symbol(event.text),
            social: event.social.map_or(NO_TEXT, symbol),
            metadata: u32::from(turn)
                | (u32::from(ratings) << RATING_SHIFT)
                | ((event.kind as u32) << KIND_SHIFT)
                | ((event.place as u32) << PLACE_SHIFT)
                | (u32::from(flags) << FLAGS_SHIFT),
        });
    }

    fn row_at(&self, index: usize) -> PackedEvent {
        let offset = index % BLOCK;
        self.sealed
            .get(index / BLOCK)
            .map_or_else(|| self.active[offset], |block| block.at(offset))
    }

    fn record_turn(&mut self, index: usize, turn: u64) -> u16 {
        if index.is_multiple_of(TURN_BLOCK) {
            self.turn_blocks.push(TurnBlock {
                first: turn,
                offsets: None,
            });
        }
        let block = &mut self.turn_blocks[index / TURN_BLOCK];
        let offset = turn
            .checked_sub(block.first)
            .and_then(|value| u16::try_from(value).ok());
        match offset {
            Some(offset) if offset < MEDIUM_TURN => offset,
            Some(offset) => {
                let offsets = block
                    .offsets
                    .get_or_insert_with(|| Box::new([0; TURN_BLOCK]));
                offsets[index % TURN_BLOCK] = offset;
                MEDIUM_TURN
            },
            None => {
                self.wide_turns.insert(index, turn);
                WIDE_TURN
            },
        }
    }

    fn turn_at(&self, index: usize, encoded: u16) -> u64 {
        let block = &self.turn_blocks[index / TURN_BLOCK];
        match encoded {
            WIDE_TURN => self.wide_turns[&index],
            MEDIUM_TURN => {
                let offsets = block.offsets.as_ref().expect("extended turn block");
                block.first + u64::from(offsets[index % TURN_BLOCK])
            },
            offset => block.first + u64::from(offset),
        }
    }

    fn view(&self, index: usize, event: PackedEvent) -> Event<&HistoryText> {
        let values = self.text.at(index);
        let text = |id: u16| values.get(id);
        let metadata = event.metadata;
        let ratings = ((metadata >> RATING_SHIFT) & RATING_MASK) as u16;
        let [intensity, grounded] = self.ratings.get(index / BLOCK, ratings);
        let flags = (metadata >> FLAGS_SHIFT) as u8;
        Event {
            turn: self.turn_at(index, (metadata as u16) & TURN_MASK),
            actor: text(event.actor),
            place: Place::ALL[((metadata >> PLACE_SHIFT) & PLACE_MASK) as usize],
            kind: EventKind::ALL[((metadata >> KIND_SHIFT) & KIND_MASK) as usize],
            action: text(event.action),
            text: text(event.text),
            spoken: flags & SPOKEN != 0,
            social: (event.social != NO_TEXT).then(|| text(event.social)),
            intensity: (flags & INTENSITY != 0).then_some(f32::from_bits(intensity)),
            grounded: (flags & GROUNDED != 0).then_some(f32::from_bits(grounded)),
            divine: flags & DIVINE != 0,
        }
    }

    #[must_use]
    pub fn last(&self) -> Option<Event<&HistoryText>> {
        self.len()
            .checked_sub(1)
            .map(|index| self.view(index, self.row_at(index)))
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
        assert!(range.end <= self.len(), "event range ends past its length");
        range.map(|index| self.view(index, self.row_at(index)))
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
        if crate::history::positional_checkpoint_history() {
            // Keep every position in the declaration order of Event, even
            // when its named JSON representation would omit an option.
            serializer.collect_seq(self.iter().map(|event| {
                (
                    event.turn,
                    CheckpointText(event.actor),
                    event.place,
                    event.kind,
                    CheckpointText(event.action),
                    CheckpointText(event.text),
                    event.spoken,
                    event.social.map(CheckpointText),
                    event.intensity,
                    event.grounded,
                    event.divine,
                )
            }))
        } else {
            serializer.collect_seq(self.iter())
        }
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
            turn: 12 + u64::from(u16::MAX),
            intensity: Some(0.0),
            ..event.clone()
        });
        history.push(Event {
            turn: 12 + u64::from(u16::MAX) + 1,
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
        let medium = first.next().unwrap();
        assert_eq!(medium.turn, 12 + u64::from(u16::MAX));
        assert_eq!(medium.intensity.unwrap().to_bits(), 0);
        let wide = first.next().unwrap();
        assert_eq!(wide.turn, 12 + u64::from(u16::MAX) + 1);
        assert_eq!(wide.intensity.unwrap().to_bits(), (-0.0_f32).to_bits());
        let mut end = cloned.range(BLOCK - 1..BLOCK + 1).rev();
        assert_eq!(end.next().unwrap().grounded.unwrap().to_bits(), 0);
        assert_eq!(
            end.next().unwrap().intensity.unwrap().to_bits(),
            0x7fc0_0000 | (BLOCK - 1) as u32,
        );
    }

    #[test]
    fn annual_censuses_use_bounded_offset_tables() {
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
        assert!(history.turn_blocks[..4]
            .iter()
            .all(|block| block.offsets.is_some()));
        assert!(history.turn_blocks[4].offsets.is_none());
        assert!(history.iter().map(|event| event.turn).eq(marks));
    }

    #[test]
    fn event_metadata_preserves_every_kind_place_flag_and_turn_marker() {
        let template: Event = Event {
            turn: 0,
            actor: "Ada".into(),
            place: Place::Hut,
            kind: EventKind::Speech,
            action: "speak".into(),
            text: "".into(),
            spoken: false,
            social: None,
            intensity: None,
            grounded: None,
            divine: false,
        };
        let mut original = Vec::new();
        for place in Place::ALL {
            for kind in EventKind::ALL {
                for flags in 0..16 {
                    original.push(Event {
                        place,
                        kind,
                        spoken: flags & SPOKEN != 0,
                        divine: flags & DIVINE != 0,
                        intensity: (flags & INTENSITY != 0).then_some(-0.0),
                        grounded: (flags & GROUNDED != 0).then_some(f32::from_bits(1)),
                        social: (flags % 3 == 0).then(|| "greet".into()),
                        ..template.clone()
                    });
                }
            }
        }
        for (index, turn) in [
            (0, 100),
            (1, 100 + u64::from(MEDIUM_TURN) - 1),
            (2, 100 + u64::from(MEDIUM_TURN)),
            (3, 100 + u64::from(WIDE_TURN)),
            (4, 100 + u64::from(u16::MAX)),
            (5, 100 + u64::from(u16::MAX) + 1),
            (6, 99),
            (TURN_BLOCK - 1, u64::MAX),
            (TURN_BLOCK, u64::MAX - 1),
            (TURN_BLOCK + 1, u64::MAX),
        ] {
            original[index].turn = turn;
        }
        let expected = serde_json::to_vec(&original).unwrap();
        let packed: EventHistory = serde_json::from_slice(&expected).unwrap();
        assert_eq!(serde_json::to_vec(&packed).unwrap(), expected);
        let markers: Vec<_> = (1..7)
            .map(|index| (packed.row_at(index).metadata as u16) & TURN_MASK)
            .collect();
        assert_eq!(
            markers,
            [
                MEDIUM_TURN - 1,
                MEDIUM_TURN,
                MEDIUM_TURN,
                MEDIUM_TURN,
                WIDE_TURN,
                WIDE_TURN
            ]
        );
        assert!(packed
            .range(TURN_BLOCK - 1..TURN_BLOCK + 2)
            .rev()
            .map(|event| event.turn)
            .eq([u64::MAX, u64::MAX - 1, u64::MAX]));
    }

    #[test]
    fn shared_labels_and_full_width_blocks_keep_the_same_history() {
        let template: Event = Event {
            turn: 0,
            actor: "Ada".into(),
            place: Place::Hut,
            kind: EventKind::Speech,
            action: "speak".into(),
            text: "Ada speaks".into(),
            spoken: true,
            social: Some("".into()),
            intensity: Some(-0.0),
            grounded: None,
            divine: false,
        };
        let original = (0..=BLOCK * 2)
            .map(|index| Event {
                turn: (index / 9) as u64,
                actor: if (BLOCK..BLOCK * 2).contains(&index) {
                    format!("Speaker {index}").into()
                } else {
                    template.actor.clone()
                },
                social: index.is_multiple_of(2).then(|| "".into()),
                ..template.clone()
            })
            .collect::<Vec<_>>();
        let plain_json = serde_json::to_vec(&original).unwrap();
        let history: EventHistory =
            crate::intern_history_during(|| serde_json::from_slice(&plain_json)).unwrap();
        let [compact, full] = history.sealed.as_slice() else {
            panic!("the two complete blocks must be sealed");
        };
        assert!(matches!(
            compact,
            EventBlock::Dense { rows: DenseRows::Runs { .. }, labels } if labels.len() == 2
        ));
        assert!(matches!(full, EventBlock::Full(rows) if rows.len() == BLOCK));
        assert_eq!(history.active.len(), 1);
        assert_eq!(serde_json::to_vec(&history.clone()).unwrap(), plain_json);
        let mut crossing = history.range(BLOCK - 1..BLOCK * 2 + 1);
        assert_eq!(crossing.next().unwrap().turn, ((BLOCK - 1) / 9) as u64);
        assert_eq!(crossing.next_back().unwrap().social.unwrap().as_str(), "");
        assert_eq!(
            crossing.next_back().unwrap().actor.as_str(),
            format!("Speaker {}", BLOCK * 2 - 1)
        );
        assert_eq!(crossing.next().unwrap().turn, (BLOCK / 9) as u64);
        assert_eq!(crossing.len(), BLOCK - 2);
        let mut dates = history.range(TURN_BLOCK - 2..TURN_BLOCK + 3);
        assert_eq!(
            dates.next_back().unwrap().turn,
            ((TURN_BLOCK + 2) / 9) as u64
        );
        assert!(dates
            .map(|event| event.turn)
            .eq((TURN_BLOCK - 2..TURN_BLOCK + 2).map(|index| (index / 9) as u64)));
        assert_eq!(
            history.last().unwrap().intensity.unwrap().to_bits(),
            (-0.0_f32).to_bits()
        );
    }

    #[test]
    fn dense_turn_runs_cover_word_edges_and_fall_back_when_runs_cost_more() {
        let runs = [0, 63, 64, 65, 127, 128, 255, 256, 511, 512, 1023];
        for repeated in [true, false] {
            let raw: Vec<_> = (0..BLOCK)
                .map(|index| {
                    let turn = if repeated {
                        // The offsets can go backward and can have long gaps
                        // between runs, independent of the event's position.
                        (runs.partition_point(|&start| start <= index) * 197) & 255
                    } else {
                        index & 1
                    };
                    ((turn as u32) << DENSE_TURN_SHIFT) | (index as u32 * 3_497)
                })
                .collect();
            let stored = DenseRows::seal(raw.clone());
            assert_eq!(matches!(stored, DenseRows::Runs { .. }), repeated);
            assert!((0..BLOCK).map(|index| stored.at(index)).eq(raw));
        }
    }

    #[test]
    fn dense_event_rows_exactly_preserve_limits_and_widen_on_overflow() {
        let seal = |label_count, text, rating: u32, turn| {
            let expected = (0xdab << KIND_SHIFT) | (rating << RATING_SHIFT) | turn;
            let rows = (0..BLOCK)
                .map(|i| PackedEvent {
                    actor: (i % label_count) as u16,
                    action: 123,
                    social: NO_TEXT,
                    text,
                    metadata: expected,
                })
                .collect();
            let block = EventBlock::seal(rows);
            for i in [0, label_count - 1, BLOCK - 1] {
                let row = block.at(i);
                assert_eq!(row.actor as usize, i % label_count);
                assert_eq!((row.action, row.social, row.text), (123, NO_TEXT, text));
                assert_eq!(row.metadata, expected);
            }
            block
        };
        assert!(matches!(seal(512, 1023, 31, 255), EventBlock::Dense { .. }));
        for block in [
            seal(513, 1023, 31, 255),
            seal(512, 1024, 31, 255),
            seal(512, 1023, 32, 255),
            seal(512, 1023, 31, 256),
            seal(512, 1023, 31, u32::from(MEDIUM_TURN)),
            seal(512, 1023, 31, u32::from(WIDE_TURN)),
        ] {
            assert!(matches!(block, EventBlock::Compact { .. }));
        }
    }
}
