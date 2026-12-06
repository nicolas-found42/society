//! Households arriving from the region and young adults moving away for work.

use super::{allocate, losses, Census, HashMap, Rng, Town, Ward, MAP_DIRECTIONS};

// The surrounding countryside supplies a limited number of households each
// year. A larger street network reaches more of that pool.
const WARDS_PER_HOUSEHOLD: usize = 16;
const REGIONAL_HOUSEHOLDS: usize = 24;

impl Town {
    pub(super) fn welcome_households(
        &mut self,
        occupied: &HashMap<(i32, i32), usize>,
        census: &mut Census,
        rng: &mut Rng,
    ) {
        let active = self.wards.iter().filter(|ward| ward.residents > 0).count();
        let opportunities = (active + rng.below(WARDS_PER_HOUSEHOLD)) / WARDS_PER_HOUSEHOLD;
        let mut remaining = opportunities.min(REGIONAL_HOUSEHOLDS);
        if remaining == 0 {
            return;
        }

        let count = self.wards.len();
        let start = rng.below(count);
        let mut children = rng.range_u32(0, 2);
        for index in (start..count).chain(0..start) {
            if self.receive_household(index, children, occupied, census, rng) {
                remaining -= 1;
                if remaining == 0 {
                    break;
                }
                children = rng.range_u32(0, 2);
            }
        }
    }

    fn receive_household(
        &mut self,
        index: usize,
        children: u32,
        occupied: &HashMap<(i32, i32), usize>,
        census: &mut Census,
        rng: &mut Rng,
    ) -> bool {
        let ward = &self.wards[index];
        let people = 2 + children;
        let Some((grain, water)) = ward.household_supply_gap(people) else {
            return false;
        };
        if grain > 0 || water > 0 {
            // Reopen a vacant ward with a stocked neighbor. Existing households
            // still rely on their own reserves when taking in more people.
            if ward.residents != 0 {
                return false;
            }
            let sponsor = MAP_DIRECTIONS
                .iter()
                .filter_map(|&(dx, dy)| occupied.get(&(ward.x + dx, ward.y + dy)))
                .copied()
                .find(|&neighbor| {
                    let donor = &self.wards[neighbor];
                    (ward.road_to == Some(donor.id) || donor.road_to == Some(ward.id))
                        && donor.can_spare(grain, water)
                });
            let Some(sponsor) = sponsor else {
                return false;
            };
            let sponsor = &mut self.wards[sponsor];
            sponsor.stores.grain -= grain;
            sponsor.stores.water -= water;
            census.grain_delivered += u64::from(grain);
            census.water_delivered += u64::from(water);
        }
        let ward = &mut self.wards[index];
        ward.stores.grain += grain;
        ward.stores.water += water;
        ward.settle_household(self.year, children, &mut self.next_resident, rng);
        census.arrivals += u64::from(people);
        true
    }
}

impl Ward {
    fn household_supply_gap(&self, people: u32) -> Option<(u32, u32)> {
        // The first ward connects to the founding village. Later wards need a road.
        if self.parent.is_some() && self.road_to.is_none() {
            return None;
        }
        let capacity = self.capacity();
        if capacity.homes() == 0 || people > capacity.housing().saturating_sub(self.residents) {
            return None;
        }
        let needed = people + (self.residents + people).div_ceil(4);
        Some((
            needed.saturating_sub(self.stores.grain),
            needed.saturating_sub(self.stores.water),
        ))
    }

    const fn can_spare(&self, grain: u32, water: u32) -> bool {
        let protected = self.residents.div_ceil(2);
        self.residents > 0
            && grain <= self.stores.grain.saturating_sub(protected)
            && water <= self.stores.water.saturating_sub(protected)
    }

    fn settle_household(&mut self, year: u64, children: u32, next_id: &mut u64, rng: &mut Rng) {
        if self.residents == 0 {
            self.birth_credit = 0;
            self.fertility_credit = None;
        }
        let mut ages = [0; 4];
        let people = 2 + children;
        let (adults, children) = ages[..people as usize].split_at_mut(2);
        for age in children.iter_mut() {
            *age = rng.range_u32(1, 8);
        }
        let oldest_child = children.iter().copied().max().unwrap_or(0);
        for age in adults {
            *age = rng.range_u32(22.max(oldest_child + 18), 35);
        }
        for &age in &ages[..people as usize] {
            self.add_people(allocate(next_id, 1, year - u64::from(age)));
        }
        self.stores.grain -= people;
        self.stores.water -= people;
    }

    pub(super) fn depart(&mut self, year: u64, shortfall: u32, rng: &mut Rng) -> u64 {
        const WORK_DEPARTURE_RATE: u32 = 4;
        const SHORTAGE_DEPARTURE_RATE: u32 = 250;
        if self.cohorts.is_empty() {
            return 0;
        }
        let ordinary_departures = if self.parent.is_none() || self.road_to.is_some() {
            losses(self.residents, WORK_DEPARTURE_RATE, rng)
        } else {
            0
        };
        let mut seeking_work =
            ordinary_departures + losses(shortfall, SHORTAGE_DEPARTURE_RATE, rng);
        if seeking_work == 0 {
            return 0;
        }
        let start = rng.below(self.cohorts.len());
        let (earlier, later) = self.cohorts.split_at_mut(start);
        let before = self.residents;
        for cohort in later.iter_mut().chain(earlier) {
            if (18..=39).contains(&cohort.age(year)) {
                let leaving = seeking_work.min(cohort.size);
                cohort.size -= leaving;
                self.residents -= leaving;
                seeking_work -= leaving;
                if seeking_work == 0 {
                    break;
                }
            }
        }
        self.cohorts.retain(|cohort| cohort.size > 0);
        u64::from(before - self.residents)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::town::{Stores, WardBuilding, WardBuildingKind};
    use crate::Place;

    #[test]
    fn households_need_a_road_beds_and_enough_reserves_for_everyone() {
        let mut ward = Ward::new(2, Some(1), None, Place::Hut, 1, 0);
        let mut ids = 1;
        ward.add_people(allocate(&mut ids, 22, 170));
        ward.stores = Stores {
            grain: 15,
            water: 15,
            timber: 0,
        };
        ward.buildings.push(WardBuilding {
            plot: 1,
            kind: WardBuildingKind::Rowhouses,
            begun_year: 199,
            finished_year: Some(200),
            labor_left: 0,
        });
        assert_eq!(ward.household_supply_gap(4), None);
        ward.road_to = Some(1);
        ward.stores.water = 10;
        assert_eq!(ward.household_supply_gap(4), Some((0, 1)));
        ward.stores.water = 11;
        assert_eq!(ward.household_supply_gap(4), Some((0, 0)));
        ward.settle_household(200, 2, &mut ids, &mut Rng::new(42));
        assert_eq!((ward.residents, ward.stores.water, ids), (26, 7, 27));
        let ages: Vec<_> = ward.cohorts[1..].iter().map(|c| c.age(200)).collect();
        assert!(ages[..2].iter().all(|age| (22..=35).contains(age)));
        assert!(ages[2..].iter().all(|age| (1..=8).contains(age)));
        ward.add_people(allocate(&mut ids, 20, 170));
        ward.stores.water = 50;
        ward.stores.grain = 50;
        assert_eq!(ward.household_supply_gap(4), None);
        assert_eq!((ward.residents, ward.stores.water, ids), (46, 50, 47));
    }

    #[test]
    fn a_road_neighbor_can_reopen_vacant_homes_with_protected_surplus() {
        let mut town = Town {
            year: 200,
            next_resident: 1,
            ..Town::default()
        };
        let mut vacant = Ward::new(1, None, None, Place::Hut, 0, 0);
        vacant.stores.grain = 1;
        vacant.birth_credit = 7;
        vacant.fertility_credit = std::num::NonZeroU16::new(8_000);
        vacant.buildings.push(WardBuilding {
            plot: 1,
            kind: WardBuildingKind::Rowhouses,
            begun_year: 199,
            finished_year: Some(200),
            labor_left: 0,
        });
        let mut donor = Ward::new(2, Some(1), None, Place::Hut, 1, 0);
        donor.add_people(allocate(&mut town.next_resident, 24, 173));
        donor.stores.grain = 16;
        donor.stores.water = 16;
        town.wards = vec![vacant, donor];
        let occupied = HashMap::from([((0, 0), 0), ((1, 0), 1)]);
        let mut census = Census::default();
        let mut rng = Rng::new(42);
        let prior = town.clone();
        assert!(!town.receive_household(0, 1, &occupied, &mut census, &mut rng));
        assert_eq!(
            town, prior,
            "an adjacent ward without a road cannot sponsor"
        );

        town.wards[1].road_to = Some(1);
        town.wards[1].stores.water = 15;
        let prior = town.clone();
        assert!(!town.receive_household(0, 1, &occupied, &mut census, &mut rng));
        assert_eq!(town, prior, "one scarce supply prevents either debit");
        assert_eq!(census, Census::default());

        town.wards[1].stores.water = 16;
        assert!(town.receive_household(0, 1, &occupied, &mut census, &mut rng));
        assert_eq!(
            (
                census.arrivals,
                census.grain_delivered,
                census.water_delivered
            ),
            (3, 3, 4)
        );
        assert_eq!(
            (town.wards[1].stores.grain, town.wards[1].stores.water),
            (13, 12)
        );
        let ward = &mut town.wards[0];
        assert_eq!(
            (ward.residents, ward.stores.grain, ward.stores.water),
            (3, 1, 1)
        );
        assert_eq!((ward.birth_credit, ward.fertility_credit), (0, None));
        assert_eq!((ward.workers(201), town.next_resident), (2, 28));

        let labor = ward.harvest(ward.workers(201), ward.capacity(), 100);
        let (deaths, shortage) = ward.ration(201, &mut rng);
        assert_eq!((labor, deaths, shortage), (0, 0, 0));
        assert_eq!(ward.residents, 3);
    }

    #[test]
    fn departure_reduces_living_ranges_but_preserves_other_ages() {
        let mut ward = Ward::new(1, None, None, Place::Hut, 0, 0);
        let mut ids = 1;
        for (age, people) in [(75, 52), (27, 49), (3, 48)] {
            ward.add_people(allocate(&mut ids, people, 200 - age));
        }
        assert_eq!(ward.depart(200, 0, &mut Rng::new(42)), 0);
        let departures = ward.depart(200, 120, &mut Rng::new(42));
        assert_eq!(departures, 3);
        assert_eq!(ward.residents, 146);
        let sizes: Vec<_> = ward.cohorts.iter().map(|cohort| cohort.size).collect();
        assert_eq!(sizes, [52, 46, 48]);
        assert_eq!(ids, 150);
    }

    #[test]
    fn arrival_ages_allow_adults_to_have_raised_the_children() {
        for seed in 0..512 {
            let mut ward = Ward::new(1, None, None, Place::Hut, 0, 0);
            ward.stores.grain = 20;
            ward.stores.water = 20;
            ward.buildings.push(WardBuilding {
                plot: 1,
                kind: WardBuildingKind::Rowhouses,
                begun_year: 199,
                finished_year: Some(200),
                labor_left: 0,
            });
            assert_eq!(ward.household_supply_gap(4), Some((0, 0)));
            ward.settle_household(200, 2, &mut 1, &mut Rng::new(seed));
            for adult in &ward.cohorts[..2] {
                for child in &ward.cohorts[2..] {
                    assert!(adult.age(200) >= child.age(200) + 18);
                }
            }
        }
    }
}
