//! The annual census saves changed cohorts and plots, in addition to the
//! balances and totals that change on every census.

use std::borrow::Cow;
use std::num::NonZeroU16;
use std::ops::Range;

use serde::{Deserialize, Serialize, Serializer};

use super::{Census, Cohort, Stores, Town, Ward, WardBuilding, YEAR_TURNS};

#[derive(Debug)]
struct WardAnchor {
    completed_plots: usize,
    cohorts: Range<usize>,
}

#[derive(Debug)]
pub(crate) struct CensusAnchor {
    wards: Vec<WardAnchor>,
    cohorts: CohortAnchor,
}

#[derive(Debug)]
struct CohortAnchor {
    entries: Vec<u64>,
    wide: Vec<(u64, u32)>,
}

impl CohortAnchor {
    const ID_BITS: u32 = 48;
    const ID_MASK: u64 = (1 << Self::ID_BITS) - 1;
    const WIDE: u64 = 1 << 63;

    fn with_capacity(cohorts: usize) -> Self {
        Self {
            entries: Vec::with_capacity(cohorts),
            wide: Vec::new(),
        }
    }

    fn push(&mut self, first_id: u64, size: u32) {
        let word = if first_id <= Self::ID_MASK && u64::from(size) < (Self::WIDE >> Self::ID_BITS) {
            first_id | (u64::from(size) << Self::ID_BITS)
        } else {
            // Keep large IDs and sizes lossless without widening the usual
            // entry. The high bit tags an index into the side table.
            let index = self.wide.len() as u64;
            self.wide.push((first_id, size));
            Self::WIDE | index
        };
        self.entries.push(word);
    }

    fn range(&self, range: Range<usize>) -> impl Iterator<Item = (u64, u32)> + '_ {
        self.entries[range].iter().map(|&word| {
            if word & Self::WIDE == 0 {
                (word & Self::ID_MASK, (word >> Self::ID_BITS) as u32)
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
                for cohort in &ward.cohorts {
                    anchor.cohorts.push(cohort.first_id, cohort.size);
                }
                anchor.wards.push(WardAnchor {
                    completed_plots: ward.complete_buildings(),
                    cohorts: start..anchor.cohorts.entries.len(),
                });
            }
            anchor
        })
    }
}

#[derive(Debug, Deserialize)]
struct WardUpdate<'a> {
    prior_cohorts: usize,
    cohort_sizes: Vec<(usize, u32)>,
    new_cohorts: Cow<'a, [Cohort]>,
    plot_from: usize,
    new_plots: Cow<'a, [WardBuilding]>,
    residents: u32,
    stores: Stores,
    birth_credit: u32,
    infant_risk: u32,
    #[serde(default)]
    fertility_credit: Option<NonZeroU16>,
}

// A derived struct decoder accepts both named fields and positional records.
// Keep the positional fields in declaration order, including legacy values.
impl Serialize for WardUpdate<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Self {
            prior_cohorts,
            cohort_sizes,
            new_cohorts,
            plot_from,
            new_plots,
            residents,
            stores:
                Stores {
                    grain,
                    water,
                    timber,
                },
            birth_credit,
            infant_risk,
            fertility_credit,
        } = self;
        (
            prior_cohorts,
            cohort_sizes,
            CohortRows(new_cohorts),
            plot_from,
            PlotRows(new_plots),
            residents,
            (grain, water, timber),
            birth_credit,
            infant_risk,
            fertility_credit,
        )
            .serialize(serializer)
    }
}

struct CohortRows<'a>(&'a [Cohort]);

impl Serialize for CohortRows<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter().map(|cohort| {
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
    ) -> Result<Self, &'static str> {
        let mut sizes = Vec::new();
        let mut current = ward.cohorts.iter().peekable();
        let mut kept = 0;
        for (i, (id, old_size)) in cohorts.range(anchor.cohorts.clone()).enumerate() {
            if current.peek().is_some_and(|c| c.first_id < id) {
                return Err("census inserted a cohort inside an existing ward's history");
            }
            let size = current.next_if(|c| c.first_id == id).map_or(0, |cohort| {
                kept += 1;
                cohort.size
            });
            if size != old_size {
                sizes.push((i, size));
            }
        }
        Ok(Self {
            prior_cohorts: anchor.cohorts.len(),
            cohort_sizes: sizes,
            new_cohorts: Cow::Borrowed(&ward.cohorts[kept..]),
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

    fn matches(&self, ward: &Ward) -> bool {
        self.prior_cohorts == ward.cohorts.len()
            && self.plot_from == ward.complete_buildings()
            && self
                .cohort_sizes
                .iter()
                .all(|(i, _)| *i < self.prior_cohorts)
            && self
                .cohort_sizes
                .windows(2)
                .all(|pair| pair[0].0 < pair[1].0)
    }

    fn apply(self, ward: &mut Ward) {
        let mut sizes = self.cohort_sizes.into_iter().peekable();
        let mut offset = 0;
        ward.cohorts.retain_mut(|cohort| {
            if let Some((_, size)) = sizes.next_if(|(i, _)| *i == offset) {
                cohort.size = size;
            }
            offset += 1;
            cohort.size != 0
        });
        ward.cohorts.extend(self.new_cohorts.into_owned());

        ward.buildings.truncate(self.plot_from);
        ward.buildings.extend(self.new_plots.into_owned());
        ward.residents = self.residents;
        ward.stores = self.stores;
        ward.birth_credit = self.birth_credit;
        ward.infant_risk = self.infant_risk;
        ward.fertility_credit = self.fertility_credit;
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct CensusUpdate<'a> {
    next_resident: u64,
    year: u64,
    totals: Census,
    wards: Vec<WardUpdate<'a>>,
    new_wards: Cow<'a, [Ward]>,
}

impl<'a> CensusUpdate<'a> {
    pub(crate) fn capture(anchor: &CensusAnchor, town: &'a Town) -> Result<Self, &'static str> {
        let new_wards = town
            .wards
            .get(anchor.wards.len()..)
            .ok_or("ward history shrank")?;
        let wards = anchor
            .wards
            .iter()
            .zip(&town.wards)
            .map(|(prior, ward)| WardUpdate::capture(prior, &anchor.cohorts, ward))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            next_resident: town.next_resident,
            year: town.year,
            totals: town.totals,
            wards,
            new_wards: Cow::Borrowed(new_wards),
        })
    }

    pub(crate) fn matches(&self, town: &Town) -> bool {
        self.wards.len() == town.wards.len()
            && self.year > town.year
            && self
                .wards
                .iter()
                .zip(&town.wards)
                .all(|(update, ward)| update.matches(ward))
    }

    pub(crate) fn apply(self, town: &mut Town) {
        for (update, ward) in self.wards.into_iter().zip(&mut town.wards) {
            update.apply(ward);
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
    fn prior_cohorts_preserve_values_at_and_beyond_the_packed_limits() {
        let original = [
            (17, 2),
            (CohortAnchor::ID_MASK, 32_767),
            (CohortAnchor::ID_MASK + 1, 3),
            (2, 32_768),
            (u64::MAX, u32::MAX),
            (7, 3),
        ];
        let mut anchor = CohortAnchor::with_capacity(original.len());
        for (id, size) in original {
            anchor.push(id, size);
        }
        assert_eq!(anchor.wide.len(), 3);
        assert_eq!(
            anchor.range(0..original.len()).collect::<Vec<_>>(),
            original
        );
        assert_eq!(anchor.range(1..4).collect::<Vec<_>>(), &original[1..4]);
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
        let encoded = serde_json::to_string(&named).unwrap();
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
        assert!(named.matches(&prior) && compact.matches(&prior));
        let mut expected = prior.clone();
        named.apply(&mut expected);
        compact.apply(&mut prior);
        assert_eq!(prior, expected);
        assert_eq!(prior.cohorts[0].size, 3);
        assert_eq!(prior.cohorts[1].first_id, 13);
        assert_eq!(prior.stores.water, 73);
        assert_eq!(prior.birth_credit, 3);
        assert_eq!(prior.infant_risk, 42);
        assert_eq!(prior.buildings[1].labor_left, 7);
        assert!(
            serde_json::from_str::<WardUpdate<'static>>("[2,[],[],1,[],5,[],3,42,null]").is_err()
        );
    }
}
