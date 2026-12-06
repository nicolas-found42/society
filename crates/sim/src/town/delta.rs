//! The annual census saves changed cohorts and plots, in addition to the
//! balances and totals that change on every census.

use std::borrow::Cow;
use std::num::NonZeroU16;
use std::ops::Range;

use serde::{Deserialize, Serialize, Serializer};

use super::{Census, Cohort, Cohorts, Stores, Town, Ward, WardBuilding, YEAR_TURNS};

#[derive(Debug)]
struct WardAnchor {
    completed_plots: usize,
    cohorts: Range<usize>,
    cohort_base: u64,
}

#[derive(Debug)]
pub(crate) struct CensusAnchor {
    wards: Vec<WardAnchor>,
    cohorts: CohortAnchor,
}

#[derive(Debug)]
struct CohortAnchor {
    entries: Vec<u32>,
    wide: Vec<(u64, u32)>,
}

impl CohortAnchor {
    const ID_BITS: u32 = 24;
    const ID_MASK: u32 = (1 << Self::ID_BITS) - 1;
    const WIDE: u32 = 1 << 31;

    fn with_capacity(cohorts: usize) -> Self {
        Self {
            entries: Vec::with_capacity(cohorts),
            wide: Vec::new(),
        }
    }

    fn push(&mut self, base: u64, first_id: u64, size: u32) {
        let offset = first_id.checked_sub(base).unwrap_or(u64::MAX);
        let word = if offset <= u64::from(Self::ID_MASK) && size < (Self::WIDE >> Self::ID_BITS) {
            offset as u32 | (size << Self::ID_BITS)
        } else {
            // Keep large IDs and sizes lossless without widening the usual
            // entry. The high bit tags an index into the side table.
            let index = u32::try_from(self.wide.len()).expect("wide cohort index fits in a word");
            assert!(index < Self::WIDE, "wide cohort index fits below the tag");
            self.wide.push((first_id, size));
            Self::WIDE | index
        };
        self.entries.push(word);
    }

    fn range(&self, range: Range<usize>, base: u64) -> impl Iterator<Item = (u64, u32)> + '_ {
        self.entries[range].iter().map(move |&word| {
            if word & Self::WIDE == 0 {
                (
                    base + u64::from(word & Self::ID_MASK),
                    word >> Self::ID_BITS,
                )
            } else {
                self.wide[(word & !Self::WIDE) as usize]
            }
        })
    }
}

impl CensusAnchor {
    pub(crate) fn capture(town: &Town, turn: u64) -> Option<Self> {
        (turn > 0 && turn.is_multiple_of(YEAR_TURNS)).then(|| {
            let cohorts = town.wards.iter().map(|ward| ward.cohorts.len()).sum();
            let mut anchor = Self {
                wards: Vec::with_capacity(town.wards.len()),
                cohorts: CohortAnchor::with_capacity(cohorts),
            };
            for ward in &town.wards {
                let start = anchor.cohorts.entries.len();
                let cohort_base = ward.cohorts.get(0).map_or(0, |cohort| cohort.first_id);
                for cohort in ward.cohorts.iter() {
                    anchor
                        .cohorts
                        .push(cohort_base, cohort.first_id, cohort.size);
                }
                anchor.wards.push(WardAnchor {
                    completed_plots: ward.complete_buildings(),
                    cohorts: start..anchor.cohorts.entries.len(),
                    cohort_base,
                });
            }
            anchor
        })
    }
}

#[derive(Debug, Deserialize)]
struct WardUpdate<'a> {
    prior_cohorts: usize,
    cohort_sizes: CohortEdits,
    new_cohorts: CohortTail<'a>,
    plot_from: usize,
    new_plots: Cow<'a, [WardBuilding]>,
    residents: u32,
    stores: Stores,
    birth_credit: u32,
    infant_risk: u32,
    #[serde(default)]
    fertility_credit: Option<NonZeroU16>,
}

type CohortEdit = (usize, u32);

#[derive(Debug)]
enum CohortTail<'a> {
    Captured(CohortRows<'a>),
    Decoded(Cohorts),
}

impl CohortTail<'_> {
    const fn rows(&self) -> CohortRows<'_> {
        match self {
            Self::Captured(rows) => *rows,
            Self::Decoded(cohorts) => CohortRows(cohorts, 0),
        }
    }
}

impl<'de> Deserialize<'de> for CohortTail<'_> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Cohorts::deserialize(deserializer).map(Self::Decoded)
    }
}

#[derive(Debug)]
enum CohortEdits {
    Captured(Range<usize>),
    Decoded(Vec<CohortEdit>),
}

impl CohortEdits {
    fn in_buffer<'a>(&'a self, buffer: &'a [CohortEdit]) -> &'a [CohortEdit] {
        match self {
            Self::Captured(range) => &buffer[range.clone()],
            Self::Decoded(edits) => edits,
        }
    }
}

impl<'de> Deserialize<'de> for CohortEdits {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Vec::deserialize(deserializer).map(Self::Decoded)
    }
}

struct WardRow<'a, 'world> {
    ward: &'a WardUpdate<'world>,
    buffer: &'a [CohortEdit],
}

// A derived struct decoder accepts both named fields and positional records.
// Keep the positional fields in declaration order, including legacy values.
impl Serialize for WardRow<'_, '_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let WardUpdate {
            prior_cohorts,
            cohort_sizes,
            new_cohorts,
            plot_from,
            new_plots,
            residents,
            stores,
            birth_credit,
            infant_risk,
            fertility_credit,
        } = self.ward;
        (
            prior_cohorts,
            cohort_sizes.in_buffer(self.buffer),
            new_cohorts.rows(),
            plot_from,
            PlotRows(new_plots),
            residents,
            StoreRow(stores),
            birth_credit,
            infant_risk,
            fertility_credit,
        )
            .serialize(serializer)
    }
}

#[derive(Clone, Copy, Debug)]
struct CohortRows<'a>(&'a Cohorts, usize);

impl Serialize for CohortRows<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter_from(self.1).map(|cohort| {
            let Cohort {
                first_id,
                size,
                born,
                legacy_lifespan,
            } = cohort;
            (first_id, size, born, legacy_lifespan)
        }))
    }
}

struct StoreRow<'a>(&'a Stores);

impl Serialize for StoreRow<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let stores = self.0;
        if stores.grain_shortfall_pct.is_some() {
            // Named fields let earlier readers skip the added record of hardship.
            stores.serialize(serializer)
        } else {
            (stores.grain, stores.water, stores.timber).serialize(serializer)
        }
    }
}

struct PlotRows<'a>(&'a [WardBuilding]);

impl Serialize for PlotRows<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter().map(|building| {
            let WardBuilding {
                plot,
                kind,
                begun_year,
                finished_year,
                labor_left,
            } = building;
            (plot, kind, begun_year, finished_year, labor_left)
        }))
    }
}

impl<'a> WardUpdate<'a> {
    fn capture(
        anchor: &WardAnchor,
        cohorts: &CohortAnchor,
        ward: &'a Ward,
        sizes: &mut Vec<CohortEdit>,
    ) -> Result<Self, &'static str> {
        let start = sizes.len();
        let mut current = 0;
        for (i, (id, old_size)) in cohorts
            .range(anchor.cohorts.clone(), anchor.cohort_base)
            .enumerate()
        {
            let size = match ward.cohorts.get(current) {
                Some(cohort) if cohort.first_id == id => {
                    current += 1;
                    cohort.size
                },
                Some(cohort) if cohort.first_id < id => {
                    return Err("census inserted a cohort inside an existing ward's history");
                },
                _ => 0,
            };
            if size != old_size {
                sizes.push((i, size));
            }
        }
        Ok(Self {
            prior_cohorts: anchor.cohorts.len(),
            cohort_sizes: CohortEdits::Captured(start..sizes.len()),
            new_cohorts: CohortTail::Captured(CohortRows(&ward.cohorts, current)),
            plot_from: anchor.completed_plots,
            new_plots: Cow::Borrowed(
                ward.buildings
                    .get(anchor.completed_plots..)
                    .ok_or("ward plots shrank")?,
            ),
            residents: ward.residents,
            stores: ward.stores,
            birth_credit: ward.birth_credit,
            infant_risk: ward.infant_risk,
            fertility_credit: ward.fertility_credit,
        })
    }

    fn matches(&self, ward: &Ward, buffer: &[CohortEdit]) -> bool {
        let sizes = self.cohort_sizes.in_buffer(buffer);
        self.prior_cohorts == ward.cohorts.len()
            && self.plot_from == ward.complete_buildings()
            && sizes.iter().all(|(i, _)| *i < self.prior_cohorts)
            && sizes.windows(2).all(|pair| pair[0].0 < pair[1].0)
    }

    fn apply(self, ward: &mut Ward, buffer: &[CohortEdit]) {
        let edits = self.cohort_sizes.in_buffer(buffer);
        if let Some(size) = edits.iter().map(|&(_, size)| size).max() {
            ward.cohorts.widen_for_size(size);
        }
        let mut sizes = edits.iter().copied().peekable();
        let mut offset = 0;
        ward.cohorts.retain_sizes(|cohort| {
            let size = sizes
                .next_if(|(i, _)| *i == offset)
                .map_or(cohort.size, |(_, size)| size);
            offset += 1;
            size
        });
        let CohortRows(cohorts, start) = self.new_cohorts.rows();
        for cohort in cohorts.iter_from(start) {
            ward.cohorts.push(cohort);
        }

        ward.buildings.truncate(self.plot_from);
        ward.buildings.extend(self.new_plots.into_owned());
        ward.residents = self.residents;
        ward.stores = self.stores;
        ward.birth_credit = self.birth_credit;
        ward.infant_risk = self.infant_risk;
        ward.fertility_credit = self.fertility_credit;
    }
}

#[derive(Debug, Default)]
struct WardUpdates<'a> {
    rows: Vec<WardUpdate<'a>>,
    // Each captured ward addresses a range in this buffer. Decoded rows own
    // their edits so the reader can still consume the original wire sequence.
    sizes: Vec<CohortEdit>,
}

impl Serialize for WardUpdates<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.rows.iter().map(|ward| WardRow {
            ward,
            buffer: &self.sizes,
        }))
    }
}

impl<'de> Deserialize<'de> for WardUpdates<'_> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let rows = Vec::deserialize(deserializer)?;
        Ok(Self {
            rows,
            sizes: Vec::new(),
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct CensusUpdate<'a> {
    next_resident: u64,
    year: u64,
    totals: Census,
    wards: WardUpdates<'a>,
    #[serde(serialize_with = "serialize_ward_rows")]
    new_wards: Cow<'a, [Ward]>,
}

// Make the durable append compact without changing Ward's portable serialization.
fn serialize_ward_rows<S: Serializer>(wards: &[Ward], serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(wards.iter().map(|ward| {
        let Ward {
            id,
            parent,
            road_to,
            gate,
            x,
            y,
            buildings,
            cohorts,
            residents,
            stores,
            birth_credit,
            infant_risk,
            fertility_credit,
        } = ward;
        (
            id,
            parent,
            road_to,
            gate,
            x,
            y,
            PlotRows(buildings),
            CohortRows(cohorts, 0),
            residents,
            StoreRow(stores),
            birth_credit,
            infant_risk,
            fertility_credit,
        )
    }))
}

impl<'a> CensusUpdate<'a> {
    pub(crate) fn capture(anchor: &CensusAnchor, town: &'a Town) -> Result<Self, &'static str> {
        let new_wards = town
            .wards
            .get(anchor.wards.len()..)
            .ok_or("ward history shrank")?;
        let mut rows = Vec::with_capacity(anchor.wards.len());
        let mut sizes = Vec::new();
        for (prior, ward) in anchor.wards.iter().zip(&town.wards) {
            rows.push(WardUpdate::capture(
                prior,
                &anchor.cohorts,
                ward,
                &mut sizes,
            )?);
        }
        Ok(Self {
            next_resident: town.next_resident,
            year: town.year,
            totals: town.totals,
            wards: WardUpdates { rows, sizes },
            new_wards: Cow::Borrowed(new_wards),
        })
    }

    pub(crate) fn matches(&self, town: &Town) -> bool {
        self.wards.rows.len() == town.wards.len()
            && self.year > town.year
            && self
                .wards
                .rows
                .iter()
                .zip(&town.wards)
                .all(|(update, ward)| update.matches(ward, &self.wards.sizes))
    }

    pub(crate) fn apply(self, town: &mut Town) {
        for (update, ward) in self.wards.rows.into_iter().zip(&mut town.wards) {
            update.apply(ward, &self.wards.sizes);
        }
        town.wards.extend(self.new_wards.into_owned());
        town.next_resident = self.next_resident;
        town.year = self.year;
        town.totals = self.totals;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::town::WardBuildingKind;
    use crate::Place;

    #[test]
    fn captured_edits_share_one_buffer_and_keep_each_ward_local() {
        let mut before = Town {
            year: 195,
            ..Town::default()
        };
        for (id, first) in [(1, 10), (2, 20), (3, 30)] {
            let mut ward = Ward::new(id, None, None, Place::Hut, 0, 0);
            for offset in 0..3 {
                ward.add_people(Cohort {
                    first_id: first + 3 * offset,
                    size: 3,
                    born: 172,
                    legacy_lifespan: 60,
                });
            }
            before.wards.push(ward);
        }
        let anchor = CensusAnchor::capture(&before, YEAR_TURNS).unwrap();
        let mut after = before.clone();
        after.year += 1;
        after.next_resident = 102;
        let first = &mut after.wards[0];
        first.cohorts.set_size(0, 0);
        first.cohorts.set_size(1, 1);
        first.cohorts.retain_sizes(|cohort| cohort.size);
        first.residents = 4;
        first.add_people(Cohort {
            first_id: 100,
            size: 2,
            born: 196,
            legacy_lifespan: 55,
        });
        after.wards[2].cohorts.set_size(0, 2);
        after.wards[2].residents = 8;

        let captured = CensusUpdate::capture(&anchor, &after).unwrap();
        assert_eq!(captured.wards.sizes, [(0, 0), (1, 1), (0, 2)]);
        for (row, range) in captured.wards.rows.iter().zip([0..2, 2..2, 2..3]) {
            assert!(matches!(&row.cohort_sizes, CohortEdits::Captured(old) if *old == range));
        }
        let encoded = serde_json::to_value(&captured).unwrap();
        assert_eq!(encoded["wards"][0][1], serde_json::json!([[0, 0], [1, 1]]));
        assert_eq!(encoded["wards"][1][1], serde_json::json!([]));
        assert_eq!(encoded["wards"][2][1], serde_json::json!([[0, 2]]));
        let loaded: CensusUpdate<'static> = serde_json::from_value(encoded.clone()).unwrap();
        for update in [captured, loaded] {
            assert!(update.matches(&before));
            let mut replayed = before.clone();
            update.apply(&mut replayed);
            assert_eq!(replayed, after);
        }

        for bad in [
            serde_json::json!([[1, 1], [0, 2]]),
            serde_json::json!([[0, 1], [0, 2]]),
            serde_json::json!([[usize::MAX, 1]]),
        ] {
            let mut corrupt = encoded.clone();
            corrupt["wards"][0][1] = bad;
            let delta: CensusUpdate<'static> = serde_json::from_value(corrupt).unwrap();
            assert!(!delta.matches(&before));
        }
    }

    #[test]
    fn prior_cohorts_preserve_values_at_and_beyond_the_packed_limits() {
        let base = 1_u64 << 48;
        let max_offset = u64::from(CohortAnchor::ID_MASK);
        let original = [
            (base, 2),
            (base + max_offset, 127),
            (base + max_offset + 1, 3),
            (base + 2, 128),
            (u64::MAX, u32::MAX),
            (base - 1, 3),
        ];
        let mut anchor = CohortAnchor::with_capacity(original.len());
        for (id, size) in original {
            anchor.push(base, id, size);
        }
        anchor.push(u64::MAX, 0, 2);
        anchor.push(u64::MAX, u64::MAX, 2);
        assert_eq!(anchor.wide.len(), 5);
        assert_eq!(
            anchor.range(0..original.len(), base).collect::<Vec<_>>(),
            original
        );
        assert_eq!(
            anchor.range(1..4, base).collect::<Vec<_>>(),
            &original[1..4]
        );
        assert_eq!(
            anchor
                .range(original.len()..original.len() + 2, u64::MAX)
                .collect::<Vec<_>>(),
            [(0, 2), (u64::MAX, 2)]
        );
    }

    #[test]
    fn legacy_census_and_positional_rows_restore_the_same_ward() {
        let legacy = r#"{
            "prior_cohorts":2,"cohort_sizes":[[0,0],[1,3]],
            "new_cohorts":[{"first_id":13,"size":2,"born":200,"lifespan":61}],
            "plot_from":1,"new_plots":[{"plot":2,"kind":"farm","begun_year":199,
               "finished_year":null,"labor_left":7}],"residents":5,
            "stores":{"grain":220,"water":73,"timber":4},"birth_credit":3,"infant_risk":42
        }"#;
        let named = serde_json::from_str::<WardUpdate<'static>>(legacy).unwrap();
        let encoded = serde_json::to_string(&WardRow {
            ward: &named,
            buffer: &[],
        })
        .unwrap();
        assert_eq!(
            encoded,
            "[2,[[0,0],[1,3]],[[13,2,200,61]],1,[[2,\"farm\",199,null,7]],5,[220,73,4],3,42,null]"
        );
        let compact = serde_json::from_str::<WardUpdate<'static>>(&encoded).unwrap();

        let mut prior = Ward::new(1, None, None, Place::Hut, 0, 0);
        prior.add_people(Cohort {
            first_id: 1,
            size: 2,
            born: 140,
            legacy_lifespan: 56,
        });
        prior.add_people(Cohort {
            first_id: 3,
            size: 4,
            born: 170,
            legacy_lifespan: 58,
        });
        prior.buildings.push(WardBuilding {
            plot: 1,
            kind: WardBuildingKind::Rowhouses,
            begun_year: 198,
            finished_year: Some(199),
            labor_left: 0,
        });
        assert!(named.matches(&prior, &[]) && compact.matches(&prior, &[]));
        let mut expected = prior.clone();
        named.apply(&mut expected, &[]);
        compact.apply(&mut prior, &[]);
        assert_eq!(prior, expected);
        assert_eq!(prior.cohorts.get(0).unwrap().size, 3);
        assert_eq!(prior.cohorts.get(1).unwrap().first_id, 13);
        assert_eq!(prior.stores.water, 73);
        assert_eq!(prior.birth_credit, 3);
        assert_eq!(prior.infant_risk, 42);
        assert_eq!(prior.buildings[1].labor_left, 7);
        assert!(
            serde_json::from_str::<WardUpdate<'static>>("[2,[],[],1,[],5,[],3,42,null]").is_err()
        );
    }

    #[test]
    fn new_ward_uses_positional_rows_with_the_same_fields_as_a_checkpoint() {
        let mut ward = Ward::new(4, Some(1), Some(2), Place::Hut, -2, 3);
        ward.add_people(Cohort {
            first_id: u64::MAX - 2,
            size: 2,
            born: 199,
            legacy_lifespan: 62,
        });
        ward.buildings.push(WardBuilding {
            plot: 1,
            kind: WardBuildingKind::Farm,
            begun_year: 200,
            finished_year: None,
            labor_left: 17,
        });
        ward.stores.grain = 22;
        ward.stores.water = 19;
        ward.stores.timber = 16;
        ward.birth_credit = 3;
        ward.infant_risk = 42;
        ward.fertility_credit = NonZeroU16::new(7777);
        let update = CensusUpdate {
            next_resident: u64::MAX,
            year: 200,
            totals: Census::default(),
            wards: WardUpdates::default(),
            new_wards: Cow::Borrowed(std::slice::from_ref(&ward)),
        };
        let encoded = serde_json::to_value(&update).unwrap();
        let row = encoded["new_wards"][0].as_array().unwrap();
        assert_eq!(row.len(), 13);
        assert_eq!(row[6][0], serde_json::json!([1, "farm", 200, null, 17]));
        assert_eq!(row[7][0], serde_json::json!([u64::MAX - 2, 2, 199, 62]));
        assert_eq!(row[9], serde_json::json!([22, 19, 16]));
        let decoded: CensusUpdate<'static> = serde_json::from_value(encoded.clone()).unwrap();
        assert_eq!(decoded.new_wards.as_ref(), std::slice::from_ref(&ward));

        let mut earlier = encoded;
        earlier["new_wards"] = serde_json::json!([ward]);
        assert!(earlier["new_wards"][0].is_object());
        let decoded: CensusUpdate<'static> = serde_json::from_value(earlier).unwrap();
        assert_eq!(decoded.new_wards.as_ref(), std::slice::from_ref(&ward));
    }

    #[test]
    fn grain_shortfall_survives_checkpoints_and_census_deltas() {
        use std::num::NonZeroU8;

        #[derive(Deserialize)]
        struct LegacyStores {
            grain: u32,
            water: u32,
            timber: u32,
        }

        let mut world = Town {
            year: 200,
            wards: vec![Ward::new(1, None, None, Place::Hut, 0, 0)],
            ..Town::default()
        };
        let before = world.clone();
        let anchor = CensusAnchor::capture(&world, YEAR_TURNS).unwrap();
        world.wards[0].stores.grain_shortfall_pct = NonZeroU8::new(60);

        let checkpoint = serde_json::to_vec(&world).unwrap();
        let checkpoint_world: Town = serde_json::from_slice(&checkpoint).unwrap();
        assert_eq!(checkpoint_world, world);

        let update = CensusUpdate::capture(&anchor, &world).unwrap();
        let data = serde_json::to_value(&update).unwrap();
        let stores = &data["wards"][0][6];
        assert_eq!(stores["grain_shortfall_pct"], 60);
        let legacy: LegacyStores = serde_json::from_value(stores.clone()).unwrap();
        assert_eq!((legacy.grain, legacy.water, legacy.timber), (0, 0, 0));
        let mut replayed = before.clone();
        let loaded: CensusUpdate<'static> = serde_json::from_value(data).unwrap();
        loaded.apply(&mut replayed);
        assert_eq!(replayed, world);

        world.wards[0].stores.grain_shortfall_pct = None;
        let cleared = CensusUpdate::capture(&anchor, &world).unwrap();
        let data = serde_json::to_value(&cleared).unwrap();
        assert_eq!(data["wards"][0][6], serde_json::json!([0, 0, 0]));
        let loaded: CensusUpdate<'static> = serde_json::from_value(data).unwrap();
        loaded.apply(&mut replayed);
        assert_eq!(replayed, before);
    }

    #[test]
    fn old_delta_can_widen_existing_rows_before_appending_a_full_width_tail() {
        let legacy = serde_json::json!({
            "prior_cohorts": 2,
            "cohort_sizes": [[0, 400], [1, 0]],
            "new_cohorts": [
                {"first_id": u64::MAX - 1, "size": 1, "born": u64::MAX, "lifespan": 243}
            ],
            "plot_from": 0,
            "new_plots": [],
            "residents": 401,
            "stores": {"grain": 220, "water": 73, "timber": 4},
            "birth_credit": 3,
            "infant_risk": 42
        });
        let named: WardUpdate<'static> = serde_json::from_value(legacy).unwrap();
        let encoded = serde_json::to_value(WardRow {
            ward: &named,
            buffer: &[],
        })
        .unwrap();
        assert_eq!(
            encoded[2][0],
            serde_json::json!([u64::MAX - 1, 1, u64::MAX, 243])
        );
        let positional: WardUpdate<'static> = serde_json::from_value(encoded).unwrap();

        let mut prior = Ward::new(1, None, None, Place::Hut, 0, 0);
        let first = Cohort {
            first_id: 1,
            size: 2,
            born: 140,
            legacy_lifespan: 55,
        };
        prior.add_people(first);
        prior.add_people(Cohort {
            first_id: 500,
            ..first
        });
        assert!(named.matches(&prior, &[]) && positional.matches(&prior, &[]));
        let mut restored = prior.clone();
        named.apply(&mut restored, &[]);
        positional.apply(&mut prior, &[]);
        assert_eq!(prior, restored);
        assert_eq!(restored.cohorts.get(0), Some(Cohort { size: 400, ..first }));
        assert_eq!(
            restored.cohorts.get(1),
            Some(Cohort {
                first_id: u64::MAX - 1,
                size: 1,
                born: u64::MAX,
                legacy_lifespan: 243,
            })
        );
        assert_eq!(restored.cohorts.len(), 2);
        assert_eq!(restored.residents, 401);
    }
}
