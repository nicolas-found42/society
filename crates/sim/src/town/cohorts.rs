use std::fmt;
use std::slice;

use serde::de::{SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::Cohort;

#[derive(Clone, Copy, Debug)]
struct Packed(u64);

impl Packed {
    fn new(cohort: Cohort) -> Option<Self> {
        let first_id = u64::from(u32::try_from(cohort.first_id).ok()?);
        let born = u64::from(u16::try_from(cohort.born).ok()?);
        let size = u64::from(u8::try_from(cohort.size).ok()?);
        let lifespan = u64::from(cohort.legacy_lifespan);
        Some(Self(
            first_id | (born << 32) | (size << 48) | (lifespan << 56),
        ))
    }

    const fn unpack(self) -> Cohort {
        Cohort {
            first_id: (self.0 as u32) as u64,
            born: ((self.0 >> 32) as u16) as u64,
            size: ((self.0 >> 48) as u8) as u32,
            legacy_lifespan: (self.0 >> 56) as u8,
        }
    }

    fn set_size(&mut self, size: u32) {
        let size = u8::try_from(size).expect("wide sizes require wide cohort storage");
        self.0 = (self.0 & !(0xff << 48)) | (u64::from(size) << 48);
    }
}

#[derive(Clone, Debug)]
enum Rows {
    Packed(Vec<Packed>),
    Wide(Vec<Cohort>),
}

/// Most wards use one word for each resident range. A ward with a wide value
/// keeps full rows. Both forms expose the same ordered sequence on disk.
#[derive(Clone, Debug)]
pub(super) struct Cohorts(Rows);

impl Default for Cohorts {
    fn default() -> Self {
        Self(Rows::Packed(Vec::new()))
    }
}

impl Cohorts {
    pub(super) const fn len(&self) -> usize {
        match &self.0 {
            Rows::Packed(rows) => rows.len(),
            Rows::Wide(rows) => rows.len(),
        }
    }

    pub(super) fn get(&self, index: usize) -> Option<Cohort> {
        match &self.0 {
            Rows::Packed(rows) => rows.get(index).map(|row| row.unpack()),
            Rows::Wide(rows) => rows.get(index).copied(),
        }
    }

    pub(super) fn iter(&self) -> impl ExactSizeIterator<Item = Cohort> + '_ {
        self.iter_from(0)
    }

    pub(super) fn iter_from(&self, start: usize) -> impl ExactSizeIterator<Item = Cohort> + '_ {
        match &self.0 {
            Rows::Packed(rows) => Iter::Packed(rows[start..].iter()),
            Rows::Wide(rows) => Iter::Wide(rows[start..].iter()),
        }
    }

    pub(super) fn widen_for_size(&mut self, size: u32) {
        if size > u32::from(u8::MAX) {
            self.widen();
        }
    }

    fn widen(&mut self) -> &mut Vec<Cohort> {
        if let Rows::Packed(rows) = &self.0 {
            self.0 = Rows::Wide(rows.iter().map(|row| row.unpack()).collect());
        }
        let Rows::Wide(rows) = &mut self.0 else {
            unreachable!("cohort storage was widened");
        };
        rows
    }

    pub(super) fn push(&mut self, cohort: Cohort) {
        match &mut self.0 {
            Rows::Packed(rows) => {
                if let Some(row) = Packed::new(cohort) {
                    rows.push(row);
                } else {
                    self.widen().push(cohort);
                }
            },
            Rows::Wide(rows) => rows.push(cohort),
        }
    }

    pub(super) fn set_size(&mut self, index: usize, size: u32) {
        self.widen_for_size(size);
        match &mut self.0 {
            Rows::Packed(rows) => rows[index].set_size(size),
            Rows::Wide(rows) => rows[index].size = size,
        }
    }

    /// Replace sizes and remove zero rows in the original traversal order.
    /// Callers that can increase sizes past a byte widen beforehand.
    pub(super) fn retain_sizes(&mut self, mut size: impl FnMut(Cohort) -> u32) {
        match &mut self.0 {
            Rows::Packed(rows) => rows.retain_mut(|row| {
                let remaining = size(row.unpack());
                row.set_size(remaining);
                remaining != 0
            }),
            Rows::Wide(rows) => rows.retain_mut(|row| {
                row.size = size(*row);
                row.size != 0
            }),
        }
    }
}

impl PartialEq for Cohorts {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().eq(other.iter())
    }
}
impl Eq for Cohorts {}

enum Iter<'a> {
    Packed(slice::Iter<'a, Packed>),
    Wide(slice::Iter<'a, Cohort>),
}

impl Iterator for Iter<'_> {
    type Item = Cohort;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Packed(rows) => rows.next().map(|row| row.unpack()),
            Self::Wide(rows) => rows.next().copied(),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            Self::Packed(rows) => rows.size_hint(),
            Self::Wide(rows) => rows.size_hint(),
        }
    }
}
impl ExactSizeIterator for Iter<'_> {}

impl Serialize for Cohorts {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.iter())
    }
}

impl<'de> Deserialize<'de> for Cohorts {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct CohortSequence;

        impl<'de> Visitor<'de> for CohortSequence {
            type Value = Cohorts;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a sequence of resident cohorts")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let hint = seq.size_hint().unwrap_or(0).min(4096);
                let mut rows = Cohorts(Rows::Packed(Vec::with_capacity(hint)));
                while let Some(row) = seq.next_element()? {
                    rows.push(row);
                }
                Ok(rows)
            }
        }

        deserializer.deserialize_seq(CohortSequence)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_limits_and_wide_fallback_preserve_each_field_and_row_order() {
        let edge = Cohort {
            first_id: u64::from(u32::MAX),
            born: u64::from(u16::MAX),
            size: u32::from(u8::MAX),
            legacy_lifespan: u8::MAX,
        };
        assert_eq!(size_of::<Packed>(), 8);
        for large in [
            Cohort {
                first_id: u64::MAX,
                ..edge
            },
            Cohort {
                born: u64::MAX,
                ..edge
            },
            Cohort {
                size: u32::MAX,
                ..edge
            },
        ] {
            let mut rows = Cohorts::default();
            rows.push(edge);
            assert!(matches!(&rows.0, Rows::Packed(_)));
            assert_eq!(rows.get(0), Some(edge));

            rows.push(large);
            assert!(matches!(&rows.0, Rows::Wide(_)));
            assert!(rows.iter().eq([edge, large]));
            let wire = serde_json::to_vec(&rows).unwrap();
            assert_eq!(wire, serde_json::to_vec(&[edge, large]).unwrap());
            let mut loaded: Cohorts = serde_json::from_slice(&wire).unwrap();
            assert_eq!(loaded, rows);

            // A widened ward can be packed again on load once its wide row
            // is gone. Equality compares the same logical census sequence.
            loaded.retain_sizes(|row| if row == large { 0 } else { row.size });
            let reloaded: Cohorts =
                serde_json::from_slice(&serde_json::to_vec(&loaded).unwrap()).unwrap();
            assert!(matches!(&reloaded.0, Rows::Packed(_)));
            assert_eq!(reloaded, loaded);
        }
    }
}
