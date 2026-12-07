//! Wards are the city-scale simulation. Residents have stable identities; the
//! annual census updates their age groups and assigns local labor in batches.

use std::collections::BTreeMap;
use std::num::{NonZeroU16, NonZeroU8};

use serde::{Deserialize, Serialize};

mod cohorts;
pub(crate) mod delta;
mod demography;
mod locations;
mod migration;

use crate::rng::Rng;
use crate::{Event, EventKind, Place, World};

use self::cohorts::Cohorts;
use self::demography::{
    fertility, fertility_without_infant, losses, mortality, INFANT_MORTALITY, RATE_SCALE,
    SMALL_GROUP,
};
use self::locations::WardLocations;

const YEAR_TURNS: u64 = 12 * 12;
const ADULT_AGE: u64 = 16;
const CAMP_BEDS: u32 = 24;
const ROWHOUSE_BEDS: u32 = 24;
const TENEMENT_BEDS: u32 = 96;
const MAX_HOUSES: u32 = 16;
const CISTERN_REFILL: u32 = 320;
const INFANT_CROWDING_RISK: u32 = 400;
const INFANT_WATER_STRESS_RISK: u32 = 600;
const MIGRANTS: u32 = 24;
const MIGRANT_CHILDREN: u32 = MIGRANTS / 3;
const MAP_DIRECTIONS: [(i32, i32); 4] = [(1, 0), (0, 1), (-1, 0), (0, -1)];

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WardBuildingKind {
    Rowhouses,
    Tenement,
    Farm,
    Cistern,
    TimberYard,
}

impl WardBuildingKind {
    const fn labor(self) -> u32 {
        match self {
            Self::Tenement => 48,
            Self::Rowhouses | Self::Farm | Self::Cistern => 24,
            Self::TimberYard => 16,
        }
    }

    const fn timber(self) -> u32 {
        match self {
            Self::Tenement => 28,
            Self::Rowhouses | Self::Farm | Self::Cistern => 12,
            Self::TimberYard => 6,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WardBuilding {
    pub plot: usize,
    pub kind: WardBuildingKind,
    pub begun_year: u64,
    pub finished_year: Option<u64>,
    pub labor_left: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct Cohort {
    first_id: u64,
    size: u32,
    born: u64,
    // Older checkpoints stored one expiry age per cohort.
    #[serde(rename = "lifespan")]
    legacy_lifespan: u8,
}

impl Cohort {
    const fn age(self, year: u64) -> u64 {
        year.saturating_sub(self.born)
    }

    fn contains(self, id: u64) -> bool {
        id >= self.first_id && id - self.first_id < u64::from(self.size)
    }

    fn split(&mut self, size: u32) -> Self {
        self.size -= size;
        Self {
            first_id: self.first_id + u64::from(self.size),
            size,
            ..*self
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Census {
    pub births: u64,
    pub deaths: u64,
    pub arrivals: u64,
    pub transferred: u64,
    pub grain_delivered: u64,
    pub water_delivered: u64,
    #[serde(default, skip_serializing_if = "zero")]
    pub departures: u64,
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "Serde passes predicates a reference, and Clippy varies by target ABI"
)]
const fn zero(value: &u64) -> bool {
    *value == 0
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
struct Stores {
    grain: u32,
    water: u32,
    timber: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    grain_shortfall_pct: Option<NonZeroU8>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Ward {
    pub id: usize,
    pub parent: Option<usize>,
    pub road_to: Option<usize>,
    pub gate: Place,
    pub x: i32,
    pub y: i32,
    pub buildings: Vec<WardBuilding>,
    cohorts: Cohorts,
    residents: u32,
    stores: Stores,
    // Both fields are carried through version 2 exports and historical deltas.
    birth_credit: u32,
    #[serde(default)]
    infant_risk: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fertility_credit: Option<NonZeroU16>,
}

#[derive(Clone, Copy, Debug)]
struct Settlers {
    children: u32,
    adults: u32,
}

#[derive(Clone, Copy, Debug, Default)]
struct Capacity {
    rowhouses: u32,
    tenements: u32,
    farms: u32,
    cisterns: u32,
    timber_yards: u32,
}

impl Capacity {
    const fn housing(self) -> u32 {
        CAMP_BEDS + self.rowhouses * ROWHOUSE_BEDS + self.tenements * TENEMENT_BEDS
    }

    const fn homes(self) -> u32 {
        self.rowhouses + self.tenements
    }

    fn infant_crowding_risk(self, residents: u32) -> u32 {
        if self.tenements == 0 {
            return 0;
        }
        let beds = self.housing();
        // Exposure rises as the ward fills the second half of its beds.
        // Water capacity above current demand can meet the extra needs.
        let occupied = residents.min(beds);
        let crowding = (occupied * 2).saturating_sub(beds);
        if crowding == 0 {
            return 0;
        }
        let reserve = occupied.div_ceil(4);
        let water_stress = reserve.saturating_sub(self.water().saturating_sub(occupied));
        let risk = INFANT_CROWDING_RISK + INFANT_WATER_STRESS_RISK * water_stress / reserve;
        crowding * risk / beds
    }

    const fn food(self) -> u32 {
        36 + self.farms * 256
    }

    const fn water(self) -> u32 {
        self.water_supply(CISTERN_REFILL)
    }

    const fn water_supply(self, cistern_refill: u32) -> u32 {
        36 + self.cisterns * cistern_refill
    }

    const fn add(&mut self, kind: WardBuildingKind) {
        match kind {
            WardBuildingKind::Rowhouses => self.rowhouses += 1,
            WardBuildingKind::Tenement => self.tenements += 1,
            WardBuildingKind::Farm => self.farms += 1,
            WardBuildingKind::Cistern => self.cisterns += 1,
            WardBuildingKind::TimberYard => self.timber_yards += 1,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct WardSummary {
    pub id: usize,
    pub parent: Option<usize>,
    pub road_to: Option<usize>,
    pub gate: Place,
    pub x: i32,
    pub y: i32,
    pub residents: u32,
    pub housing: u32,
    pub grain: u32,
    pub water: u32,
    pub timber: u32,
    pub completed_buildings: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct Resident {
    pub id: u64,
    pub ward: usize,
    pub age: u64,
    pub birth_year: i64,
}

/// The contiguous IDs of live residents assigned to one ward and birth year.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResidentRange {
    pub ward: usize,
    pub first_id: u64,
    pub len: u32,
}

impl Ward {
    fn new(
        id: usize,
        parent: Option<usize>,
        road_to: Option<usize>,
        gate: Place,
        x: i32,
        y: i32,
    ) -> Self {
        Self {
            id,
            parent,
            road_to,
            gate,
            x,
            y,
            buildings: Vec::new(),
            cohorts: Cohorts::default(),
            residents: 0,
            stores: Stores::default(),
            birth_credit: 0,
            infant_risk: 0,
            fertility_credit: None,
        }
    }

    fn capacity(&self) -> Capacity {
        let mut capacity = Capacity::default();
        for building in self.buildings.iter().filter(|b| b.finished_year.is_some()) {
            capacity.add(building.kind);
        }
        capacity
    }

    #[must_use]
    pub fn summary(&self) -> WardSummary {
        WardSummary {
            id: self.id,
            parent: self.parent,
            road_to: self.road_to,
            gate: self.gate,
            x: self.x,
            y: self.y,
            residents: self.residents,
            housing: self.capacity().housing(),
            grain: self.stores.grain,
            water: self.stores.water,
            timber: self.stores.timber,
            completed_buildings: self.complete_buildings(),
        }
    }

    fn complete_buildings(&self) -> usize {
        self.buildings.len()
            - usize::from(
                self.buildings
                    .last()
                    .is_some_and(|b| b.finished_year.is_none()),
            )
    }

    fn add_people(&mut self, cohort: Cohort) {
        self.residents += cohort.size;
        self.cohorts.push(cohort);
    }

    fn remove_natural_deaths(&mut self, year: u64, child_crowding: u32, rng: &mut Rng) -> u64 {
        let before = self.residents;
        self.cohorts.retain_sizes(|cohort| {
            let age = cohort.age(year);
            let crowding_risk = u32::from((1..5).contains(&age)) * child_crowding;
            let deaths = losses(cohort.size, mortality(age) + crowding_risk, rng);
            self.residents -= deaths;
            cohort.size - deaths
        });
        u64::from(before - self.residents)
    }

    fn workers(&self, year: u64) -> u32 {
        self.cohorts
            .iter()
            .filter(|c| (ADULT_AGE..60).contains(&c.age(year)))
            .map(|c| c.size)
            .sum()
    }

    fn harvest(
        &mut self,
        workers: u32,
        capacity: Capacity,
        crop_yield: u32,
        cistern_refill: u32,
    ) -> u32 {
        // Even a single household can divide its labor between the fields and water.
        let water_hands = (self.residents + 12).div_ceil(20).min(workers / 2);
        let food_hands = (self.residents + 12).div_ceil(4).min(workers - water_hands);
        let forestry = (workers / 8).min(workers - food_hands - water_hands);
        // Foundations include a spring and garden. Farms provide additional
        // land, and workforce and seasonal weather determine actual output.
        self.stores.grain = (self.stores.grain
            + (food_hands * 6).min(capacity.food()) * crop_yield / 100)
            .min(self.residents * 2 + 84);
        self.stores.water = (self.stores.water
            + (water_hands * 28).min(capacity.water_supply(cistern_refill)))
        .min(self.residents * 2 + 84);
        self.stores.timber =
            (self.stores.timber + (forestry * 4).min(24 + capacity.timber_yards * 80)).min(160);
        workers - food_hands - water_hands - forestry
    }

    fn ration(&mut self, year: u64, rng: &mut Rng) -> (u64, u32) {
        let grain_short = self.residents.saturating_sub(self.stores.grain);
        self.stores.grain_shortfall_pct = if grain_short == 0 {
            None
        } else {
            NonZeroU8::new((u64::from(grain_short) * 100 / u64::from(self.residents)) as u8)
        };
        let supplied = self.stores.grain.min(self.stores.water).min(self.residents);
        let short = self.residents - supplied;
        self.stores.grain = self.stores.grain.saturating_sub(self.residents);
        self.stores.water = self.stores.water.saturating_sub(self.residents);
        if short == 0 {
            return (0, 0);
        }
        // A ward-wide supply gap raises the risk for every age, with the
        // largest increases for young children and older residents.
        let before = self.residents;
        let [young, school_age, adult, older] = [1_500_u64, 750, 550, 1_100]
            .map(|rate| (rate * u64::from(short) / u64::from(before)) as u32);
        self.cohorts.retain_sizes(|cohort| {
            let rate = match cohort.age(year) {
                ..5 => young,
                5..15 => school_age,
                15..60 => adult,
                _ => older,
            };
            let deaths = losses(cohort.size, rate, rng);
            self.residents -= deaths;
            cohort.size - deaths
        });
        (u64::from(before - self.residents), short)
    }

    const fn next_project(&self, capacity: Capacity) -> Option<WardBuildingKind> {
        let residents = self.residents;
        if capacity.food() < residents + 24 {
            Some(WardBuildingKind::Farm)
        } else if capacity.water() < residents + 24 {
            Some(WardBuildingKind::Cistern)
        } else if capacity.housing() <= residents + 16 && capacity.homes() < MAX_HOUSES {
            Some(if residents < 180 {
                WardBuildingKind::Rowhouses
            } else {
                WardBuildingKind::Tenement
            })
        } else if residents >= 200 && capacity.timber_yards == 0 {
            Some(WardBuildingKind::TimberYard)
        } else {
            None
        }
    }

    fn build(&mut self, mut labor: u32, year: u64) {
        while labor > 0 {
            if self
                .buildings
                .last()
                .is_none_or(|b| b.finished_year.is_some())
            {
                let Some(kind) = self.next_project(self.capacity()) else {
                    break;
                };
                if self.stores.timber < kind.timber() {
                    break;
                }
                self.stores.timber -= kind.timber();
                self.buildings.push(WardBuilding {
                    plot: self.buildings.len() + 1,
                    kind,
                    begun_year: year,
                    finished_year: None,
                    labor_left: kind.labor(),
                });
            }
            let site = self.buildings.last_mut().expect("work requires a site");
            let worked = labor.min(site.labor_left);
            site.labor_left -= worked;
            labor -= worked;
            if site.labor_left == 0 {
                site.finished_year = Some(year);
            }
        }
    }

    fn potential_births(&mut self, year: u64, security: u32, rng: &mut Rng) -> u32 {
        let (adults, infants, age_weighted_rate) =
            self.cohorts
                .iter()
                .fold((0, 0, 0), |(adults, infants, expected), cohort| {
                    let age = cohort.age(year);
                    let rate = fertility(age);
                    (
                        adults + u32::from(rate > 0) * cohort.size,
                        infants + u32::from(age < 2) * cohort.size,
                        expected + cohort.size * rate,
                    )
                });
        let pairs = adults / 2;
        // An unpaired adult does not create another birth opportunity. The
        // ages of potential pairs are represented by the ward's average rate.
        let average_pair_rate = 2 * (age_weighted_rate / adults.max(1));
        let rate = fertility_without_infant(average_pair_rate) * security / RATE_SCALE;
        let opportunities = pairs.saturating_sub(infants);
        let (births, remainder) = if pairs <= SMALL_GROUP {
            // Sample small wards individually so births can cluster or skip a year.
            (losses(opportunities, rate, rng), 0)
        } else {
            let credit = self.fertility_credit.map_or_else(
                || (self.birth_credit % 9) * RATE_SCALE / 9,
                |carry| u32::from(carry.get()),
            );
            let potential = opportunities * rate + credit;
            (potential / RATE_SCALE, potential % RATE_SCALE)
        };
        // Older saves carry the same fraction on a nine-point scale.
        self.birth_credit = remainder * 9 / RATE_SCALE;
        self.fertility_credit = NonZeroU16::new(remainder as u16);
        births
    }

    fn census(
        &mut self,
        year: u64,
        builders: u32,
        infant_crowding: u32,
        next_resident: &mut u64,
        rng: &mut Rng,
    ) -> Census {
        let prior_grain_shortfall = self.stores.grain_shortfall_pct;
        let (hunger_deaths, shortfall) = self.ration(year, rng);
        let departures = self.depart(year, shortfall, rng);
        self.build(builders * 2, year);

        let capacity = self.capacity();
        let supply = self.stores.grain.min(self.stores.water);
        let headroom = capacity.housing().saturating_sub(self.residents);
        let reserve = self.residents.div_ceil(4).max(1);
        let security = supply.min(reserve) * RATE_SCALE / reserve;
        // Allow household plans to recover for one census after a grain gap.
        // A wholly unmet ration reduces the next year's birth rate by a quarter.
        let fertility_security = prior_grain_shortfall.map_or(security, |gap| {
            security * (RATE_SCALE - u32::from(gap.get().min(100)) * 25) / RATE_SCALE
        });
        let births = self
            .potential_births(year, fertility_security, rng)
            .min(headroom)
            .min(supply);
        let mut infant_deaths = 0;
        if births > 0 {
            self.stores.grain -= births;
            self.stores.water -= births;
            let infant_risk = INFANT_MORTALITY + infant_crowding + (RATE_SCALE - security) / 10;
            infant_deaths = losses(births, infant_risk, rng);
            let mut newborns = allocate(next_resident, births, year);
            newborns.size -= infant_deaths;
            if newborns.size > 0 {
                self.add_people(newborns);
            }
        }

        Census {
            births: u64::from(births),
            deaths: hunger_deaths + u64::from(infant_deaths),
            departures,
            ..Census::default()
        }
    }

    fn settlement_party(&self, year: u64) -> Option<Settlers> {
        let capacity = self.capacity();
        if self.residents < capacity.housing() - MIGRANTS
            || capacity.homes() < MAX_HOUSES
            || self.stores.grain < 2 * MIGRANTS
            || self.stores.water < 2 * MIGRANTS
            || self.stores.timber < 16
        {
            return None;
        }
        let mut party = Settlers {
            adults: 0,
            children: 0,
        };
        for cohort in self.cohorts.iter() {
            match cohort.age(year) {
                ..ADULT_AGE => party.children += cohort.size,
                20..=41 => party.adults += cohort.size,
                _ => (),
            }
        }
        (party.adults >= MIGRANTS - party.children.min(MIGRANT_CHILDREN)).then_some(party)
    }

    fn send_settlers(&mut self, destination: &mut Self, year: u64, party: Settlers) {
        let children = party.children.min(MIGRANT_CHILDREN);
        let adults = MIGRANTS - children;
        let mut seen_children = 0;
        let mut seen_adults = 0;
        self.cohorts.retain_sizes(|mut cohort| {
            // Take proportional shares across birth years and retain ID order
            // in both wards. The split transfers the original resident IDs.
            let (total, quota, seen) = match cohort.age(year) {
                ..ADULT_AGE => (party.children, children, &mut seen_children),
                20..=41 => (party.adults, adults, &mut seen_adults),
                _ => return cohort.size,
            };
            let moved = *seen * quota / total;
            *seen += cohort.size;
            let people = *seen * quota / total - moved;
            if people > 0 {
                destination.add_people(cohort.split(people));
            }
            cohort.size
        });
        self.residents -= MIGRANTS;
        destination.stores = Stores {
            grain: MIGRANTS,
            water: MIGRANTS,
            timber: 16,
            grain_shortfall_pct: None,
        };
        self.stores.grain -= MIGRANTS;
        self.stores.water -= MIGRANTS;
        self.stores.timber -= 16;
    }
}

fn deliver(left: &mut u32, left_demand: u32, right: &mut u32, right_demand: u32) -> u32 {
    // Move only the surplus that can cover a neighbor's shortfall, with
    // half a year's reserve protected for the donor.
    let to_right = left
        .saturating_sub(left_demand + left_demand / 2)
        .min(right_demand.saturating_sub(*right));
    let to_left = right
        .saturating_sub(right_demand + right_demand / 2)
        .min(left_demand.saturating_sub(*left));
    *left = *left - to_right + to_left;
    *right = *right - to_left + to_right;
    to_left + to_right
}

fn allocate(next_id: &mut u64, size: u32, born: u64) -> Cohort {
    let first_id = *next_id;
    *next_id += u64::from(size);
    Cohort {
        first_id,
        size,
        born,
        legacy_lifespan: 55 + (first_id % 13) as u8,
    }
}

fn regional_harvest(rain: u32, seed: u64, turn: u64) -> u32 {
    // A bad growing spell begins about once in 48 years and can continue
    // into the next harvest. Reconstruct both draws from the calendar so
    // reloading in the middle of a spell needs no additional saved state.
    let starts_failure = |turn| Rng::new(seed ^ turn ^ 0xC69B_2965_6547_A408).below(48) == 0;
    if starts_failure(turn) {
        rain * 65 / 100
    } else if turn.checked_sub(YEAR_TURNS).is_some_and(starts_failure) {
        rain * 75 / 100
    } else {
        rain
    }
}

fn local_harvest(x: i32, y: i32, regional_yield: u32, season_seed: u64) -> u32 {
    // Nearby farms share local growing conditions within each eight-ward area.
    let area = |coordinate| (i64::from(coordinate) + 4).div_euclid(8) as u32;
    let location = (u64::from(area(x)) << 32) | u64::from(area(y));
    // Four of 128 outcomes are crop failures. The other outcomes put an
    // ordinary harvest near its regional forecast, with a combined mean of 100%.
    let draw = Rng::new(season_seed ^ location).range_u32(0, 127);
    let local_yield = if draw < 4 {
        62 + 5 * draw
    } else {
        86 + (draw - 4) / 4
    };
    regional_yield * local_yield / 100
}

/// Saved separately from the founding cast's social graph. The graph remains
/// local to that cast; ward births do not allocate a matrix of strangers.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Town {
    wards: Vec<Ward>,
    next_resident: u64,
    year: u64,
    totals: Census,
    pub(crate) rain_sum: u32,
    pub(crate) rain_days: u8,
}

impl Town {
    #[must_use]
    pub fn wards(&self) -> &[Ward] {
        &self.wards
    }

    #[must_use]
    pub const fn living(&self) -> u64 {
        self.totals.arrivals + self.totals.births - self.totals.deaths - self.totals.departures
    }

    #[must_use]
    pub fn completed_buildings(&self) -> usize {
        self.wards.iter().map(Ward::complete_buildings).sum()
    }

    #[must_use]
    pub const fn census_year(&self) -> u64 {
        self.year.saturating_sub(100)
    }

    #[must_use]
    pub const fn totals(&self) -> Census {
        self.totals
    }

    pub fn resident_ranges(&self) -> impl Iterator<Item = ResidentRange> + '_ {
        self.wards.iter().flat_map(|ward| {
            ward.cohorts.iter().map(|cohort| ResidentRange {
                ward: ward.id,
                first_id: cohort.first_id,
                len: cohort.size,
            })
        })
    }

    #[must_use]
    pub fn resident(&self, id: u64) -> Option<Resident> {
        self.wards.iter().find_map(|ward| {
            ward.cohorts
                .iter()
                .find(|c| c.contains(id))
                .map(|c| Resident {
                    id,
                    ward: ward.id,
                    age: c.age(self.year),
                    birth_year: c.born as i64 - 100,
                })
        })
    }

    fn found(&mut self, turn: u64) {
        self.year = 100 + turn / YEAR_TURNS;
        self.next_resident = 1;
        let mut ward = Ward::new(1, None, None, Place::Hut, 0, 0);
        for (age, count) in [
            (42, 3),
            (35, 3),
            (30, 4),
            (25, 4),
            (20, 4),
            (11, 2),
            (6, 2),
            (2, 2),
        ] {
            ward.add_people(allocate(&mut self.next_resident, count, self.year - age));
        }
        ward.stores = Stores {
            grain: 24,
            water: 24,
            timber: 16,
            grain_shortfall_pct: None,
        };
        self.totals.arrivals = u64::from(CAMP_BEDS);
        self.wards.push(ward);
    }

    fn census(&mut self, rain: u32, turn: u64, seed: u64) -> Census {
        let year = 100 + turn / YEAR_TURNS;
        self.year = year;
        let mut rng = Rng::new(seed ^ turn);
        let season_seed = rng.clone().next_u64();
        // Stored water carries over. The seasonal weather proxy changes only
        // incoming cistern water. A crop failure can have other causes.
        let cistern_refill = CISTERN_REFILL * rain.min(100) / 100;
        let regional_yield = regional_harvest(rain, seed, turn);
        let mut census = Census::default();
        let builders: Vec<_> = self
            .wards
            .iter_mut()
            .map(|ward| {
                let capacity = ward.capacity();
                let infant_crowding = capacity.infant_crowding_risk(ward.residents);
                census.deaths +=
                    ward.remove_natural_deaths(year, infant_crowding * 3 / 8, &mut rng);
                let yield_percent = local_harvest(ward.x, ward.y, regional_yield, season_seed);
                let builders =
                    ward.harvest(ward.workers(year), capacity, yield_percent, cistern_refill);
                (builders, infant_crowding)
            })
            .collect();
        for i in 0..self.wards.len() {
            if let Some(index) = self.wards[i]
                .road_to
                .and_then(|id| id.checked_sub(1))
                .filter(|&road| road < i)
            {
                let (older, newer) = self.wards.split_at_mut(i);
                let neighbor = &mut older[index];
                let ward = &mut newer[0];
                census.grain_delivered += u64::from(deliver(
                    &mut neighbor.stores.grain,
                    neighbor.residents,
                    &mut ward.stores.grain,
                    ward.residents,
                ));
                census.water_delivered += u64::from(deliver(
                    &mut neighbor.stores.water,
                    neighbor.residents,
                    &mut ward.stores.water,
                    ward.residents,
                ));
            }
        }
        let occupied = WardLocations::new(&self.wards);
        let mut frontier = BTreeMap::new();
        for ward in &self.wards {
            for (dx, dy) in MAP_DIRECTIONS {
                let plot = (ward.x + dx, ward.y + dy);
                if occupied.get(plot.0, plot.1).is_none() {
                    frontier.entry(plot).or_insert((ward.id, ward.gate));
                }
            }
        }
        let mut new_wards = Vec::new();
        let first_id = self.wards.len() + 1;
        let next_resident = &mut self.next_resident;
        for (ward, (labor, infant_crowding)) in self.wards.iter_mut().zip(builders) {
            // Completed projects can house new residents, but did not serve
            // children or provide the harvest during the preceding year.
            let report = ward.census(year, labor, infant_crowding, next_resident, &mut rng);
            census.births += report.births;
            census.deaths += report.deaths;
            census.departures += report.departures;
            let Some(party) = ward.settlement_party(year) else {
                continue;
            };
            // Crowded inner wards can send households through established
            // streets to the nearest vacant plot connected to the town.
            let Some((plot, &(road_id, gate))) = frontier
                .iter()
                .min_by_key(|&(&(x, y), _)| x.abs_diff(ward.x) + y.abs_diff(ward.y))
            else {
                continue;
            };
            let (x, y) = *plot;
            frontier.remove(&(x, y));
            let mut next = Ward::new(
                first_id + new_wards.len(),
                Some(ward.id),
                Some(road_id),
                gate,
                x,
                y,
            );
            ward.send_settlers(&mut next, year, party);
            census.transferred += u64::from(MIGRANTS);
            new_wards.push(next);
        }
        self.wards.extend(new_wards);
        self.welcome_arrivals(&occupied, &mut census, &mut rng);
        self.totals.arrivals += census.arrivals;
        self.totals.births += census.births;
        self.totals.deaths += census.deaths;
        self.totals.departures += census.departures;
        self.totals.transferred += census.transferred;
        self.totals.grain_delivered += census.grain_delivered;
        self.totals.water_delivered += census.water_delivered;
        census
    }
}

impl World {
    #[must_use]
    pub fn population(&self) -> u64 {
        self.living().count() as u64 + self.town.living()
    }

    pub(crate) fn settle_town(&mut self, turn: u64) {
        // Sample the actual weather across the growing seasons. Year-end
        // snowfall does not stand in for the harvest.
        if !self.town.wards.is_empty()
            && (turn + 1).is_multiple_of(12)
            && self.season() != crate::Season::Winter
        {
            self.town.rain_sum += self.weather.mul_add(35.0, 65.0) as u32;
            self.town.rain_days += 1;
        }
        if turn == 0 || !turn.is_multiple_of(YEAR_TURNS) {
            return;
        }
        let narrative = if self.town.wards.is_empty() {
            if self.buildings.completed_at(Place::Hut) == 0
                || self.place_state(Place::Granary).food < 8
                || self.living().count() == 0
            {
                return;
            }
            self.place_state_mut(Place::Granary).food -= 4;
            self.town.found(turn);
            format!("{CAMP_BEDS} settlers arrived after the harvest and opened the first ward.")
        } else {
            let rain = if self.town.rain_days == 0 {
                100
            } else {
                self.town.rain_sum / u32::from(self.town.rain_days)
            };
            self.town.rain_days = 0;
            self.town.rain_sum = 0;
            let census = self.town.census(rain, turn, self.seed);
            let people = self.town.living();
            let settled = census.transferred / u64::from(MIGRANTS);
            format!("The ward census found {people} residents, {} births, {} deaths, {} arrivals, {} departures and {settled} new wards.", census.births, census.deaths, census.arrivals, census.departures)
        };
        self.push_event(Event {
            turn,
            actor: "Census".into(),
            place: Place::Hut,
            kind: EventKind::System,
            action: "ward_census".into(),
            text: narrative.into(),
            spoken: false,
            social: None,
            intensity: None,
            grounded: None,
            divine: false,
        });
    }
}

#[cfg(test)]
mod tests;
