//! Wards are the city-scale simulation. Residents have stable identities; the
//! annual census updates their age groups and assigns local labor in batches.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

pub(crate) mod delta;

use crate::{Event, EventKind, Place, World};

const YEAR_TURNS: u64 = 12 * 12;
const ADULT_AGE: u64 = 16;
const CAMP_BEDS: u32 = 24;
const ROWHOUSE_BEDS: u32 = 24;
const TENEMENT_BEDS: u32 = 96;
const MAX_HOUSES: u32 = 16;
const MIGRANTS: u32 = 24;
const INFANT_MORTALITY_DIVISOR: u32 = 12;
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
    lifespan: u64,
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
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
struct Stores {
    grain: u32,
    water: u32,
    timber: u32,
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
    cohorts: Vec<Cohort>,
    residents: u32,
    stores: Stores,
    birth_credit: u32,
    #[serde(default)]
    infant_risk: u32,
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

    const fn food(self) -> u32 {
        36 + self.farms * 256
    }

    const fn water(self) -> u32 {
        36 + self.cisterns * 320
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
            cohorts: Vec::new(),
            residents: 0,
            stores: Stores::default(),
            birth_credit: 0,
            infant_risk: 0,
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

    fn remove_natural_deaths(&mut self, year: u64) -> u64 {
        let before = self.residents;
        self.cohorts.retain(|cohort| {
            let alive = cohort.age(year) < cohort.lifespan;
            if !alive {
                self.residents -= cohort.size;
            }
            alive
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

    fn harvest(&mut self, workers: u32, capacity: Capacity, rain: u32) -> u32 {
        let food_hands = (self.residents + 12).div_ceil(10).min(workers);
        let water_hands = (self.residents + 12).div_ceil(20).min(workers - food_hands);
        let forestry = (workers / 8).min(workers - food_hands - water_hands);
        // Foundations include a spring and garden. Farms provide additional
        // land, and workforce and seasonal weather determine actual output.
        self.stores.grain = (self.stores.grain
            + (food_hands * 14).min(capacity.food()) * rain / 100)
            .min(self.residents * 2 + 84);
        self.stores.water = (self.stores.water + (water_hands * 28).min(capacity.water()))
            .min(self.residents * 2 + 84);
        self.stores.timber =
            (self.stores.timber + (forestry * 4).min(24 + capacity.timber_yards * 80)).min(160);
        workers - food_hands - water_hands - forestry
    }

    fn ration(&mut self, year: u64) -> (u32, u64) {
        let supplied = self.stores.grain.min(self.stores.water).min(self.residents);
        let short = self.residents - supplied;
        self.stores.grain = self.stores.grain.saturating_sub(self.residents);
        self.stores.water = self.stores.water.saturating_sub(self.residents);
        let mut deaths = short.div_ceil(12);
        let lost = deaths;
        // Most vulnerable residents first: older people, then the youngest.
        for cohort in self.cohorts.iter_mut().rev() {
            if deaths == 0 {
                break;
            }
            let oldest = cohort.lifespan.saturating_sub(8);
            if cohort.age(year) >= oldest {
                let take = cohort.size.min(deaths);
                cohort.size -= take;
                deaths -= take;
            }
        }
        for cohort in self.cohorts.iter_mut().rev() {
            let take = cohort.size.min(deaths);
            cohort.size -= take;
            deaths -= take;
            if deaths == 0 {
                break;
            }
        }
        self.cohorts.retain(|c| c.size > 0);
        self.residents -= lost;
        (short, u64::from(lost))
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

    fn fertile_population(&self, year: u64) -> u32 {
        self.cohorts
            .iter()
            .filter(|c| (18..45).contains(&c.age(year)))
            .map(|c| c.size)
            .sum()
    }

    fn census(&mut self, year: u64, builders: u32, next_resident: &mut u64) -> Census {
        let (shortage, hunger_deaths) = self.ration(year);
        self.build(builders * 2, year);

        let mut births = 0;
        let mut infant_deaths = 0;
        if shortage == 0 {
            let reproductive = self.fertile_population(year);
            let headroom = self.capacity().housing().saturating_sub(self.residents);
            // A finite number of births per reproductive-age population.
            // Hold over only fractional births, never a backlog from full homes.
            let potential = reproductive + self.birth_credit;
            let supply = self.stores.grain.min(self.stores.water);
            births = (potential / 9).min(headroom).min(supply);
            self.birth_credit = potential % 9;
            if births > 0 {
                self.stores.grain -= births;
                self.stores.water -= births;
                // Birth and infant loss use separate ledger entries. Even
                // the smallest ward accrues risk across censuses.
                let risk = births + self.infant_risk;
                infant_deaths = risk / INFANT_MORTALITY_DIVISOR;
                self.infant_risk = risk % INFANT_MORTALITY_DIVISOR;
                let mut newborns = allocate(next_resident, births, year);
                newborns.size -= infant_deaths;
                if newborns.size > 0 {
                    self.add_people(newborns);
                }
            }
        }

        Census {
            births: u64::from(births),
            deaths: hunger_deaths + u64::from(infant_deaths),
            ..Census::default()
        }
    }

    fn emigrates(&self, year: u64) -> bool {
        self.residents >= self.capacity().housing() - MIGRANTS
            && self.capacity().homes() == MAX_HOUSES
            && self.stores.grain >= 2 * MIGRANTS
            && self.stores.water >= 2 * MIGRANTS
            && self.stores.timber >= 16
            && self
                .cohorts
                .iter()
                .filter(|c| (20..42).contains(&c.age(year)))
                .map(|c| c.size)
                .sum::<u32>()
                >= MIGRANTS
    }

    fn send_settlers(&mut self, destination: &mut Self, year: u64) {
        let mut remaining = MIGRANTS;
        for cohort in self
            .cohorts
            .iter_mut()
            .filter(|c| (20..42).contains(&c.age(year)))
        {
            let people = cohort.size.min(remaining);
            destination.add_people(cohort.split(people));
            remaining -= people;
            if remaining == 0 {
                break;
            }
        }
        self.cohorts.retain(|c| c.size > 0);
        self.residents -= MIGRANTS;
        destination.stores = Stores {
            grain: MIGRANTS,
            water: MIGRANTS,
            timber: 16,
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
        lifespan: 55 + first_id % 13,
    }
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
        self.totals.arrivals + self.totals.births - self.totals.deaths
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
        for age in [39, 34, 30, 26, 22, 18] {
            ward.add_people(allocate(&mut self.next_resident, 4, self.year - age));
        }
        ward.stores = Stores {
            grain: 24,
            water: 24,
            timber: 16,
        };
        self.totals.arrivals = u64::from(CAMP_BEDS);
        self.wards.push(ward);
    }

    fn census(&mut self, rain: u32, turn: u64) -> Census {
        self.year = 100 + turn / YEAR_TURNS;
        let mut census = Census::default();
        let builders: Vec<_> = self
            .wards
            .iter_mut()
            .map(|ward| {
                census.deaths += ward.remove_natural_deaths(self.year);
                ward.harvest(ward.workers(self.year), ward.capacity(), rain)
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
        let occupied: HashSet<_> = self.wards.iter().map(|w| (w.x, w.y)).collect();
        let mut frontier = BTreeMap::new();
        for ward in &self.wards {
            for (dx, dy) in MAP_DIRECTIONS {
                let plot = (ward.x + dx, ward.y + dy);
                if !occupied.contains(&plot) {
                    frontier.entry(plot).or_insert((ward.id, ward.gate));
                }
            }
        }
        let mut new_wards = Vec::new();
        let first_id = self.wards.len() + 1;
        for (ward, labor) in self.wards.iter_mut().zip(builders) {
            let report = ward.census(self.year, labor, &mut self.next_resident);
            census.births += report.births;
            census.deaths += report.deaths;
            if !ward.emigrates(self.year) {
                continue;
            }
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
            ward.send_settlers(&mut next, self.year);
            census.transferred += u64::from(MIGRANTS);
            new_wards.push(next);
        }
        self.wards.extend(new_wards);
        self.totals.births += census.births;
        self.totals.deaths += census.deaths;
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
            let census = self.town.census(rain, turn);
            let people = self.town.living();
            let settled = census.transferred / u64::from(MIGRANTS);
            format!("The ward census found {people} residents, {} births, {} deaths and {settled} new wards.", census.births, census.deaths)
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
mod tests {
    use super::*;

    #[test]
    fn town_production_supports_demographic_growth() {
        let mut town = Town::default();
        town.found(YEAR_TURNS);
        for year in 2..=600 {
            town.census(100, year * YEAR_TURNS);
            if year % 100 == 0 || town.living() > 1_000_000 {
                println!(
                    "year={year} population={} wards={} buildings={}",
                    town.living(),
                    town.wards.len(),
                    town.completed_buildings()
                );
            }
            if town.living() > 1_000_000 {
                break;
            }
        }
        assert!(town.living() > 1_000_000);
        let mut ranges: Vec<_> = town.resident_ranges().collect();
        ranges.sort_unstable_by_key(|r| r.first_id);
        assert!(ranges
            .windows(2)
            .all(|pair| pair[0].first_id + u64::from(pair[0].len) <= pair[1].first_id));
        let occupied: u64 = ranges.iter().map(|r| u64::from(r.len)).sum();
        assert_eq!(occupied, town.living());
        assert!(town.completed_buildings() > 10_000);
        let coordinates: HashSet<_> = town.wards.iter().map(|w| (w.x, w.y)).collect();
        assert_eq!(coordinates.len(), town.wards.len());
        for ward in &town.wards {
            assert_eq!(
                ward.residents,
                ward.cohorts.iter().map(|c| c.size).sum::<u32>()
            );
            assert!(ward.residents <= ward.capacity().housing());
            for (index, building) in ward.buildings.iter().enumerate() {
                assert_eq!(building.plot, index + 1);
                assert_eq!(building.finished_year.is_some(), building.labor_left == 0);
            }
            if let Some(road) = ward.road_to {
                let neighbor = &town.wards[road - 1];
                assert_eq!(ward.x.abs_diff(neighbor.x) + ward.y.abs_diff(neighbor.y), 1);
            }
        }
        for range in ranges.iter().step_by(503) {
            assert_eq!(town.resident(range.first_id).unwrap().ward, range.ward);
            assert_eq!(
                town.resident(range.first_id + u64::from(range.len) - 1)
                    .unwrap()
                    .ward,
                range.ward
            );
        }
        let totals = town.totals();
        assert_eq!(
            totals.arrivals + totals.births - totals.deaths,
            town.living()
        );
    }
    #[test]
    fn road_relief_conserves_food_and_leaves_a_reserve() {
        let mut farm = 250;
        let mut town = 35;
        assert_eq!(deliver(&mut farm, 100, &mut town, 120), 85);
        assert_eq!((farm, town), (165, 120));
        assert_eq!(deliver(&mut farm, 100, &mut town, 200), 15);
        assert_eq!((farm, town), (150, 135));
    }

    #[test]
    fn a_failed_harvest_removes_residents_and_blocks_births() {
        let mut town = Town::default();
        town.found(YEAR_TURNS);
        town.wards[0].stores.grain = 0;
        let prior = town.living();
        let census = town.census(0, 2 * YEAR_TURNS);
        assert_eq!(census.births, 0);
        assert!(census.deaths > 0);
        assert_eq!(town.living(), prior - census.deaths);
        assert_eq!(
            town.living(),
            town.resident_ranges()
                .map(|r| u64::from(r.len))
                .sum::<u64>()
        );
    }
}
