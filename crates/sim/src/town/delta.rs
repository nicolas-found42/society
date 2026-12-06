//! The annual census saves changed cohorts and plots, in addition to the
//! balances and totals that change on every census.

use std::borrow::Cow;
use std::num::NonZeroU16;

use serde::{Deserialize, Serialize};

use super::{Census, Cohort, Stores, Town, Ward, WardBuilding, YEAR_TURNS};

#[derive(Debug)]
struct WardAnchor {
    completed_plots: usize,
    people: Vec<(u64, u32)>,
}

#[derive(Debug)]
pub(crate) struct CensusAnchor(Vec<WardAnchor>);

impl CensusAnchor {
    pub(crate) fn capture(town: &Town, turn: u64) -> Option<Self> {
        (turn > 0 && turn.is_multiple_of(YEAR_TURNS)).then(|| {
            Self(
                town.wards
                    .iter()
                    .map(|ward| WardAnchor {
                        completed_plots: ward.complete_buildings(),
                        people: ward.cohorts.iter().map(|c| (c.first_id, c.size)).collect(),
                    })
                    .collect(),
            )
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fertility_credit: Option<NonZeroU16>,
}

impl<'a> WardUpdate<'a> {
    fn capture(anchor: &WardAnchor, ward: &'a Ward) -> Result<Self, &'static str> {
        let mut sizes = Vec::new();
        let mut current = ward.cohorts.iter().peekable();
        let mut kept = 0;
        for (i, &(id, old_size)) in anchor.people.iter().enumerate() {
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
            prior_cohorts: anchor.people.len(),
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
            .get(anchor.0.len()..)
            .ok_or("ward history shrank")?;
        let wards = anchor
            .0
            .iter()
            .zip(&town.wards)
            .map(|(anchor, ward)| WardUpdate::capture(anchor, ward))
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
