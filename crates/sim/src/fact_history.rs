//! The on-disk fact sequence is also the observer's public view. In memory,
//! most facts have sequential IDs, short timestamps and a shared confidence.
//! Blocks with unusual values retain the original values separately.

use std::collections::BTreeMap;
use std::fmt;
use std::ops::Range;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::history::{positional_checkpoint_history, BlockText, BLOCK};
use crate::history_text::CheckpointText;
use crate::{Fact, HistoryText};

const EXTENDED: u16 = u16::MAX;
const COMMON_CONFIDENCE: f32 = 0.9;
// Match the time spans in ordinary saved histories without widening every row.
const DATE_BLOCK: usize = BLOCK / 4;
const SYMBOL_BITS: u32 = 11;
const SYMBOL_MASK: u64 = (1 << SYMBOL_BITS) - 1;
const DATE_BITS: u32 = 13;
const COMPACT_ESCAPE: u16 = (1 << DATE_BITS) - 1;
const _: () = {
    assert!(2 * BLOCK <= 1 << SYMBOL_BITS);
    assert!(2 * SYMBOL_BITS + 2 * DATE_BITS == 48);
};

#[derive(Clone, Copy, Debug)]
struct Dates {
    valid: u64,
    invalid: Option<u64>,
    expired: Option<u64>,
}

impl Dates {
    fn inline(self, base: u64) -> Option<(u16, u16)> {
        if self.expired.is_some() {
            return None;
        }
        let inline = |tick: u64| {
            u16::try_from(tick.checked_sub(base)?)
                .ok()
                .filter(|&offset| offset != EXTENDED)
        };
        let valid_at = inline(self.valid)?;
        let invalid_at = match self.invalid {
            Some(tick) => inline(tick)?,
            None => EXTENDED,
        };
        Some((valid_at, invalid_at))
    }

    const fn live(self, tick: u64) -> bool {
        !matches!(self.invalid, Some(invalid) if invalid <= tick) && self.expired.is_none()
    }
}

#[derive(Clone, Copy, Debug)]
struct PackedFact {
    subject: u16,
    text: u16,
    valid_at: u16,
    invalid_at: u16,
}

const _: () = assert!(size_of::<PackedFact>() == 8);

impl PackedFact {
    const fn offsets(self) -> (u16, u16) {
        (self.valid_at, self.invalid_at)
    }
}

const fn pack_offset(value: u16, escape: u16) -> Option<u16> {
    match value {
        EXTENDED => Some(escape),
        value if value < escape => Some(value),
        _ => None,
    }
}

const fn unpack_offset(value: u16, escape: u16) -> u16 {
    if value == escape {
        EXTENDED
    } else {
        value
    }
}

/// Two text symbols and two date offsets in the original field order.
#[derive(Clone, Copy, Debug)]
struct CompactFact([u16; 3]);

const _: () = assert!(size_of::<CompactFact>() == 6);

impl CompactFact {
    fn pack(fact: PackedFact) -> Option<Self> {
        let bits = u64::from(fact.subject)
            | (u64::from(fact.text) << SYMBOL_BITS)
            | (u64::from(pack_offset(fact.valid_at, COMPACT_ESCAPE)?) << (2 * SYMBOL_BITS))
            | (u64::from(pack_offset(fact.invalid_at, COMPACT_ESCAPE)?)
                << (2 * SYMBOL_BITS + DATE_BITS));
        Some(Self([
            bits as u16,
            (bits >> 16) as u16,
            (bits >> 32) as u16,
        ]))
    }

    fn unpack(self) -> PackedFact {
        let [low, middle, high] = self.0;
        let bits = u64::from(low) | (u64::from(middle) << 16) | (u64::from(high) << 32);
        let offset =
            |shift| unpack_offset(((bits >> shift) as u16) & COMPACT_ESCAPE, COMPACT_ESCAPE);
        PackedFact {
            subject: (bits & SYMBOL_MASK) as u16,
            text: ((bits >> SYMBOL_BITS) & SYMBOL_MASK) as u16,
            valid_at: offset(2 * SYMBOL_BITS),
            invalid_at: offset(2 * SYMBOL_BITS + DATE_BITS),
        }
    }
}

// Each word stores 10 text bits, 10 valid-offset bits and 12 invalid-offset
// bits. A separate column holds two four-bit subject indices per byte.
const DENSE_TEXT_BITS: u32 = 10;
const DENSE_TEXT_MASK: u32 = (1 << DENSE_TEXT_BITS) - 1;
const DENSE_VALID_ESCAPE: u16 = (1 << 10) - 1;
const DENSE_INVALID_SHIFT: u32 = DENSE_TEXT_BITS + 10;
const DENSE_INVALID_ESCAPE: u16 = (1 << 12) - 1;
const SUBJECT_SLOTS: usize = 16;

#[derive(Clone, Copy, Debug)]
struct DenseFact(u32);

impl DenseFact {
    fn pack(fact: PackedFact) -> Option<Self> {
        let text = u32::from(fact.text);
        if text > DENSE_TEXT_MASK {
            return None;
        }
        let valid = u32::from(pack_offset(fact.valid_at, DENSE_VALID_ESCAPE)?);
        let invalid = u32::from(pack_offset(fact.invalid_at, DENSE_INVALID_ESCAPE)?);
        Some(Self(
            text | (valid << DENSE_TEXT_BITS) | (invalid << DENSE_INVALID_SHIFT),
        ))
    }

    const fn offsets(self) -> (u16, u16) {
        (
            unpack_offset(
                (self.0 >> DENSE_TEXT_BITS) as u16 & DENSE_VALID_ESCAPE,
                DENSE_VALID_ESCAPE,
            ),
            unpack_offset((self.0 >> DENSE_INVALID_SHIFT) as u16, DENSE_INVALID_ESCAPE),
        )
    }
}

// Ten text bits, nine valid-offset bits and five bits for the time between
// assertion and invalidation. The uncommon longer date pairs stay in a
// sorted side table with their original dense offsets.
const SHORT_VALID_BITS: u32 = 9;
const SHORT_VALID_MASK: u16 = (1 << SHORT_VALID_BITS) - 1;
const SHORT_END_SHIFT: u32 = DENSE_TEXT_BITS + SHORT_VALID_BITS;
const SHORT_END_EXTERNAL: u16 = 31;
const SHORT_END_OPEN: u16 = SHORT_END_EXTERNAL - 1;
const GROUP_ROWS: usize = 16;
const GROUP_VALID_BITS: u32 = 5;
const GROUP_VALID_MASK: u16 = (1 << GROUP_VALID_BITS) - 1;
type SubjectCodes = [u8; BLOCK / 2];
const _: () = {
    assert!(SHORT_END_SHIFT + 5 == 24 && BLOCK <= 1 << DENSE_TEXT_BITS);
    assert!(GROUP_VALID_BITS + 4 == SHORT_VALID_BITS);
    assert!(DATE_BLOCK.is_multiple_of(GROUP_ROWS));
};

#[derive(Clone, Copy, Debug)]
struct ShortFact([u8; 3]);

impl ShortFact {
    fn pack(fact: DenseFact) -> Option<Self> {
        let (valid, invalid) = fact.offsets();
        if valid > SHORT_VALID_MASK {
            return None;
        }
        Some(Self::with_dates(
            fact,
            valid,
            Self::delay_code(valid, invalid)?,
        ))
    }

    fn pack_grouped(fact: DenseFact, base: u16, subject: u16) -> Option<Self> {
        let (valid, invalid) = fact.offsets();
        let offset = valid
            .checked_sub(base)
            .filter(|&offset| offset <= GROUP_VALID_MASK)?;
        if valid == EXTENDED {
            return None;
        }
        let code = (subject << GROUP_VALID_BITS) | offset;
        Some(Self::with_dates(
            fact,
            code,
            Self::delay_code(valid, invalid)?,
        ))
    }

    fn delay_code(valid: u16, invalid: u16) -> Option<u16> {
        let delay = match invalid {
            EXTENDED => SHORT_END_OPEN,
            invalid => invalid
                .checked_sub(valid)
                .filter(|&delay| delay < SHORT_END_OPEN)?,
        };
        Some(delay)
    }

    const fn with_dates(fact: DenseFact, code: u16, delay: u16) -> Self {
        let row = (fact.0 & DENSE_TEXT_MASK)
            | ((code as u32) << DENSE_TEXT_BITS)
            | ((delay as u32) << SHORT_END_SHIFT);
        let [low, mid, high, _] = row.to_le_bytes();
        Self([low, mid, high])
    }

    const fn word(self) -> u32 {
        let [low, mid, high] = self.0;
        u32::from_le_bytes([low, mid, high, 0])
    }

    const fn has_external_dates(self) -> bool {
        self.word() >> SHORT_END_SHIFT == SHORT_END_EXTERNAL as u32
    }

    const fn group_subject(self) -> u16 {
        ((self.word() >> DENSE_TEXT_BITS) as u16 & SHORT_VALID_MASK) >> GROUP_VALID_BITS
    }
}

#[derive(Clone, Copy, Debug)]
struct DateException(u32);

impl DateException {
    const fn new(index: usize, original: DenseFact) -> Self {
        // The dense word's text field has enough room for the block index.
        Self((original.0 & !DENSE_TEXT_MASK) | index as u32)
    }

    const fn index(self) -> usize {
        (self.0 & DENSE_TEXT_MASK) as usize
    }

    const fn with_text(self, text: u32) -> DenseFact {
        DenseFact((self.0 & !DENSE_TEXT_MASK) | text)
    }
}

#[derive(Clone, Debug)]
struct GroupedDates {
    bases: [u16; BLOCK / GROUP_ROWS],
    exceptions: Box<[DateException]>,
}

fn subject_code(subjects: &SubjectCodes, index: usize) -> u16 {
    u16::from((subjects[index / 2] >> (4 * (index % 2))) & 15)
}

#[derive(Clone, Debug)]
enum DenseRows {
    Grouped {
        rows: Box<[ShortFact; BLOCK]>,
        dates: Box<GroupedDates>,
    },
    Short {
        rows: Box<[ShortFact; BLOCK]>,
        exceptions: Box<[DateException]>,
    },
    Full(Box<[DenseFact]>),
}

impl DenseRows {
    const SHORT_BYTES: usize = BLOCK * size_of::<ShortFact>() + size_of::<SubjectCodes>();
    const FULL_BYTES: usize = BLOCK * size_of::<DenseFact>() + size_of::<SubjectCodes>();
    const GROUPED_BYTES: usize = BLOCK * size_of::<ShortFact>() + size_of::<GroupedDates>();

    fn seal(full: Vec<DenseFact>, subjects: &SubjectCodes) -> Self {
        debug_assert_eq!(full.len(), BLOCK);
        let grouped = match Self::grouped(&full, subjects) {
            Some((rows, bytes)) if bytes < Self::SHORT_BYTES => return rows,
            candidate => candidate,
        };
        // A tied short layout wins over grouped, while a tie with full
        // favors full. Stop when another exception would exceed that limit.
        let short_limit = grouped
            .as_ref()
            .map_or(Self::FULL_BYTES - 1, |(_, bytes)| *bytes);
        let mut short = Vec::with_capacity(BLOCK);
        let mut exceptions = Vec::new();
        for (index, &row) in full.iter().enumerate() {
            short.push(if let Some(row) = ShortFact::pack(row) {
                row
            } else {
                if Self::SHORT_BYTES + (exceptions.len() + 1) * size_of::<DateException>()
                    > short_limit
                {
                    return grouped
                        .map_or_else(|| Self::Full(full.into_boxed_slice()), |(rows, _)| rows);
                }
                exceptions.push(DateException::new(index, row));
                ShortFact::with_dates(row, 0, SHORT_END_EXTERNAL)
            });
        }
        Self::Short {
            rows: short
                .into_boxed_slice()
                .try_into()
                .expect("a sealed block contains the full row count"),
            exceptions: exceptions.into_boxed_slice(),
        }
    }

    /// Dates start from a base every 16 rows. The saved offset bits hold the
    /// subject code, so blocks using this layout do not need a subject column.
    fn grouped(full: &[DenseFact], subjects: &SubjectCodes) -> Option<(Self, usize)> {
        let mut bases = [0; BLOCK / GROUP_ROWS];
        let mut rows = Vec::with_capacity(BLOCK);
        let mut exceptions = Vec::new();
        for (group, chunk) in full.as_chunks::<GROUP_ROWS>().0.iter().enumerate() {
            let base = chunk.iter().map(|&row| row.offsets().0).min()?;
            bases[group] = base;
            for &row in chunk {
                let index = rows.len();
                let subject = subject_code(subjects, index);
                rows.push(
                    if let Some(short) = ShortFact::pack_grouped(row, base, subject) {
                        short
                    } else {
                        if Self::GROUPED_BYTES + (exceptions.len() + 1) * size_of::<DateException>()
                            >= Self::FULL_BYTES
                        {
                            return None;
                        }
                        exceptions.push(DateException::new(index, row));
                        ShortFact::with_dates(row, subject << GROUP_VALID_BITS, SHORT_END_EXTERNAL)
                    },
                );
            }
        }
        let bytes = Self::GROUPED_BYTES + exceptions.len() * size_of::<DateException>();
        Some((
            Self::Grouped {
                rows: rows
                    .into_boxed_slice()
                    .try_into()
                    .expect("a sealed block contains the full row count"),
                dates: Box::new(GroupedDates {
                    bases,
                    exceptions: exceptions.into_boxed_slice(),
                }),
            },
            bytes,
        ))
    }

    fn get(&self, index: usize) -> DenseFact {
        match self {
            Self::Full(rows) => rows[index],
            Self::Short { rows, exceptions } => {
                Self::read_short(rows[index], exceptions, index, 0, SHORT_VALID_MASK)
            },
            Self::Grouped { rows, dates } => Self::read_short(
                rows[index],
                &dates.exceptions,
                index,
                dates.bases[index / GROUP_ROWS],
                GROUP_VALID_MASK,
            ),
        }
    }

    fn read_short(
        row: ShortFact,
        exceptions: &[DateException],
        index: usize,
        base: u16,
        mask: u16,
    ) -> DenseFact {
        let word = row.word();
        let text = word & DENSE_TEXT_MASK;
        let delay = (word >> SHORT_END_SHIFT) as u16;
        if delay == SHORT_END_EXTERNAL {
            let slot = exceptions
                .binary_search_by_key(&index, |exception| exception.index())
                .expect("each short fact with external dates has an entry");
            return exceptions[slot].with_text(text);
        }
        let valid = base + (((word >> DENSE_TEXT_BITS) as u16) & mask);
        let invalid = if delay == SHORT_END_OPEN {
            DENSE_INVALID_ESCAPE
        } else {
            valid + delay
        };
        DenseFact(
            text | (u32::from(valid) << DENSE_TEXT_BITS)
                | (u32::from(invalid) << DENSE_INVALID_SHIFT),
        )
    }

    fn replace(&mut self, index: usize, row: DenseFact) -> Option<Box<SubjectCodes>> {
        let subjects = match self {
            Self::Full(rows) => {
                rows[index] = row;
                return None;
            },
            Self::Short { rows, .. } => {
                if !rows[index].has_external_dates() {
                    if let Some(short) = ShortFact::pack(row) {
                        rows[index] = short;
                        return None;
                    }
                }
                None
            },
            Self::Grouped { rows, dates } => {
                let current = rows[index];
                if !current.has_external_dates() {
                    if let Some(short) = ShortFact::pack_grouped(
                        row,
                        dates.bases[index / GROUP_ROWS],
                        current.group_subject(),
                    ) {
                        rows[index] = short;
                        return None;
                    }
                }
                let mut subjects = Box::new([0; BLOCK / 2]);
                for (slot, [first, second]) in subjects.iter_mut().zip(rows.as_chunks::<2>().0) {
                    *slot = (first.group_subject() | (second.group_subject() << 4)) as u8;
                }
                Some(subjects)
            },
        };
        // A late exception is uncommon in a sealed block. Widen once so
        // future edits don't have to maintain the side table.
        let mut full: Box<[_]> = (0..BLOCK).map(|i| self.get(i)).collect();
        full[index] = row;
        *self = Self::Full(full);
        subjects
    }
}

#[derive(Clone, Debug)]
struct DenseFactBlock {
    rows: DenseRows,
    subjects: Option<Box<SubjectCodes>>,
    subject_symbols: Box<[u16]>,
}

impl DenseFactBlock {
    fn pack(facts: &[PackedFact]) -> Option<Self> {
        let mut rows = Vec::with_capacity(BLOCK);
        let mut subjects = [0_u8; BLOCK / 2];
        let mut symbols = [u8::MAX; 2 * BLOCK];
        let mut subject_symbols = Vec::new();
        for (index, &fact) in facts.iter().enumerate() {
            rows.push(DenseFact::pack(fact)?);
            let symbol = &mut symbols[usize::from(fact.subject)];
            if *symbol == u8::MAX {
                if subject_symbols.len() == SUBJECT_SLOTS {
                    return None;
                }
                *symbol = subject_symbols.len() as u8;
                subject_symbols.push(fact.subject);
            }
            subjects[index / 2] |= *symbol << (4 * (index % 2));
        }
        let rows = DenseRows::seal(rows, &subjects);
        let subjects = (!matches!(rows, DenseRows::Grouped { .. })).then(|| Box::new(subjects));
        Some(Self {
            rows,
            subjects,
            subject_symbols: subject_symbols.into_boxed_slice(),
        })
    }

    fn subject(&self, offset: usize) -> u16 {
        let symbol = if let DenseRows::Grouped { rows, .. } = &self.rows {
            rows[offset].group_subject()
        } else {
            subject_code(
                self.subjects.as_ref().expect("separate subject column"),
                offset,
            )
        };
        self.subject_symbols[usize::from(symbol)]
    }

    fn at(&self, offset: usize) -> PackedFact {
        let row = self.rows.get(offset);
        let (valid_at, invalid_at) = row.offsets();
        PackedFact {
            subject: self.subject(offset),
            text: (row.0 & DENSE_TEXT_MASK) as u16,
            valid_at,
            invalid_at,
        }
    }
}

#[derive(Clone, Debug)]
enum FactBlock {
    Dense(DenseFactBlock),
    Compact(Box<[CompactFact]>),
    Wide(Box<[PackedFact]>),
}

impl FactBlock {
    fn seal(rows: Vec<PackedFact>) -> Self {
        debug_assert_eq!(rows.len(), BLOCK);
        if let Some(dense) = DenseFactBlock::pack(&rows) {
            return Self::Dense(dense);
        }
        Self::seal_compact(rows)
    }

    fn seal_compact(rows: Vec<PackedFact>) -> Self {
        let mut compact = Vec::with_capacity(BLOCK);
        for &row in &rows {
            let Some(row) = CompactFact::pack(row) else {
                return Self::Wide(rows.into_boxed_slice());
            };
            compact.push(row);
        }
        Self::Compact(compact.into_boxed_slice())
    }

    fn at(&self, offset: usize) -> PackedFact {
        match self {
            Self::Dense(block) => block.at(offset),
            Self::Compact(rows) => rows[offset].unpack(),
            Self::Wide(rows) => rows[offset],
        }
    }

    fn replace_dates(&mut self, index: usize, fact: PackedFact) {
        match self {
            Self::Dense(block) => {
                debug_assert_eq!(block.subject(index), fact.subject);
                if let Some(row) = DenseFact::pack(fact) {
                    if let Some(subjects) = block.rows.replace(index, row) {
                        block.subjects = Some(subjects);
                    }
                } else {
                    let mut rows: Vec<_> = (0..BLOCK).map(|offset| block.at(offset)).collect();
                    rows[index] = fact;
                    *self = Self::seal_compact(rows);
                }
            },
            Self::Compact(rows) => {
                if let Some(compact) = CompactFact::pack(fact) {
                    rows[index] = compact;
                } else {
                    // A later invalidation can need a larger offset than the
                    // archived row. Widen the block before storing that date.
                    let mut wide: Box<[_]> =
                        rows.iter().copied().map(CompactFact::unpack).collect();
                    wide[index] = fact;
                    *self = Self::Wide(wide);
                }
            },
            Self::Wide(rows) => rows[index] = fact,
        }
    }
}

/// Ordered fact history with flat, backward-compatible serialization.
#[derive(Clone, Debug, Default)]
pub struct FactHistory {
    sealed: Vec<FactBlock>,
    active: Vec<PackedFact>,
    text: BlockText,
    date_bases: Vec<u64>,
    custom_ids: BTreeMap<usize, Vec<u64>>,
    custom_confidences: BTreeMap<usize, Vec<f32>>,
    extended: BTreeMap<usize, Dates>,
}

const fn ordinal_id(index: usize) -> u64 {
    index as u64 + 1
}

impl FactHistory {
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

    fn row_at(&self, index: usize) -> PackedFact {
        let offset = index % BLOCK;
        self.sealed
            .get(index / BLOCK)
            .map_or_else(|| self.active[offset], |block| block.at(offset))
    }

    fn dates(&self, index: usize, (valid_at, invalid_at): (u16, u16)) -> Dates {
        if valid_at == EXTENDED {
            self.extended[&index]
        } else {
            let base = self.date_bases[index / DATE_BLOCK];
            Dates {
                valid: base + u64::from(valid_at),
                invalid: if invalid_at == EXTENDED {
                    None
                } else {
                    Some(base + u64::from(invalid_at))
                },
                expired: None,
            }
        }
    }

    fn dates_at(&self, index: usize) -> Dates {
        let offset = index % BLOCK;
        let offsets = match self.sealed.get(index / BLOCK) {
            Some(FactBlock::Dense(block)) => block.rows.get(offset).offsets(),
            Some(block) => block.at(offset).offsets(),
            None => self.active[offset].offsets(),
        };
        self.dates(index, offsets)
    }

    pub fn push(&mut self, fact: Fact) {
        let index = self.len();
        if index.is_multiple_of(BLOCK) {
            if !self.active.is_empty() {
                self.sealed
                    .push(FactBlock::seal(std::mem::take(&mut self.active)));
            }
            self.text.seal();
        }
        if index.is_multiple_of(DATE_BLOCK) {
            self.date_bases.push(fact.valid_at);
        }
        self.record_id(index, fact.id);
        self.record_confidence(index, fact.confidence);
        let dates = Dates {
            valid: fact.valid_at,
            invalid: fact.invalid_at,
            expired: fact.expired_at,
        };
        let (valid_at, invalid_at) = Self::encode_dates(
            &mut self.extended,
            index,
            dates,
            self.date_bases[index / DATE_BLOCK],
            false,
        );
        self.active.push(PackedFact {
            subject: self.text.symbol(fact.subject),
            text: self.text.symbol(fact.text),
            valid_at,
            invalid_at,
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

    fn record_confidence(&mut self, index: usize, confidence: f32) {
        let block = index / BLOCK;
        if let Some(values) = self.custom_confidences.get_mut(&block) {
            values.push(confidence);
        } else if confidence.to_bits() != COMMON_CONFIDENCE.to_bits() {
            // Backfill only the block that needs the exceptional value. A
            // dense block has bounded storage even if every float differs.
            let mut values = Vec::with_capacity(BLOCK);
            values.resize(index % BLOCK, COMMON_CONFIDENCE);
            values.push(confidence);
            self.custom_confidences.insert(block, values);
        }
    }

    fn encode_dates(
        extended: &mut BTreeMap<usize, Dates>,
        index: usize,
        dates: Dates,
        base: u64,
        was_extended: bool,
    ) -> (u16, u16) {
        if let Some(inline) = dates.inline(base) {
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
        self.dates_at(index).invalid
    }

    pub(crate) fn set_invalid_at(&mut self, index: usize, invalid_at: Option<u64>) {
        let mut fact = self.row_at(index);
        let mut dates = self.dates(index, fact.offsets());
        dates.invalid = invalid_at;
        (fact.valid_at, fact.invalid_at) = Self::encode_dates(
            &mut self.extended,
            index,
            dates,
            self.date_bases[index / DATE_BLOCK],
            fact.valid_at == EXTENDED,
        );
        let offset = index % BLOCK;
        if let Some(block) = self.sealed.get_mut(index / BLOCK) {
            block.replace_dates(offset, fact);
        } else {
            self.active[offset] = fact;
        }
    }

    pub(crate) fn live_offsets(&self, tick: u64) -> impl Iterator<Item = usize> + '_ {
        (0..self.len()).filter(move |&index| self.dates_at(index).live(tick))
    }

    #[must_use]
    pub fn confidences_are_finite(&self) -> bool {
        self.custom_confidences
            .values()
            .flatten()
            .all(|value| value.is_finite())
    }

    fn view(&self, index: usize, fact: PackedFact) -> Fact<&HistoryText> {
        let dates = self.dates(index, fact.offsets());
        let texts = self.text.at(index);
        Fact {
            id: self
                .custom_ids
                .get(&(index / BLOCK))
                .map_or_else(|| ordinal_id(index), |ids| ids[index % BLOCK]),
            subject: texts.get(fact.subject),
            text: texts.get(fact.text),
            valid_at: dates.valid,
            invalid_at: dates.invalid,
            expired_at: dates.expired,
            confidence: self
                .custom_confidences
                .get(&(index / BLOCK))
                .map_or(COMMON_CONFIDENCE, |values| values[index % BLOCK]),
        }
    }

    #[must_use]
    pub fn get(&self, index: usize) -> Option<Fact<&HistoryText>> {
        (index < self.len()).then(|| self.view(index, self.row_at(index)))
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
        assert!(range.end <= self.len(), "fact range ends past its length");
        range.map(|index| self.view(index, self.row_at(index)))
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
        if positional_checkpoint_history() {
            // The reader's positional order is the declaration order of Fact.
            serializer.collect_seq(self.iter().map(|fact| {
                (
                    fact.id,
                    CheckpointText(fact.subject),
                    CheckpointText(fact.text),
                    fact.valid_at,
                    fact.invalid_at,
                    fact.expired_at,
                    fact.confidence,
                )
            }))
        } else {
            serializer.collect_seq(self.iter())
        }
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
        assert!(loaded.iter().zip(&original).all(|(value, expected)| {
            value.confidence.to_bits() == expected.confidence.to_bits()
        }));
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
        let outside_group =
            DenseFact((offset << DENSE_TEXT_BITS) | (offset << DENSE_INVALID_SHIFT));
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
                let valid_at =
                    2_000 + (index / GROUP_ROWS * 41) as u64 + ((subject * 7) % 16) as u64;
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
}
