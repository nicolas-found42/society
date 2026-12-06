//! Households arriving from the region and young adults moving away for work.

use super::{allocate, losses, Rng, Town, Ward};

// The surrounding countryside supplies a limited number of households each
// year. A larger street network reaches more of that pool.
const WARDS_PER_HOUSEHOLD: usize = 16;
const REGIONAL_HOUSEHOLDS: usize = 24;

impl Town {
    pub(super) fn welcome_households(&mut self, rng: &mut Rng) -> u64 {
        let active = self.wards.iter().filter(|ward| ward.residents > 0).count();
        let opportunities = (active + rng.below(WARDS_PER_HOUSEHOLD)) / WARDS_PER_HOUSEHOLD;
        let mut remaining = opportunities.min(REGIONAL_HOUSEHOLDS);
        if remaining == 0 {
            return 0;
        }

        let start = rng.below(self.wards.len());
        let (earlier, later) = self.wards.split_at_mut(start);
        let mut arrivals = 0;
        let mut children = rng.range_u32(0, 2);
        for ward in later.iter_mut().chain(earlier) {
            let received =
                ward.receive_household(self.year, children, &mut self.next_resident, rng);
            if received > 0 {
                arrivals += received;
                remaining -= 1;
                if remaining == 0 {
                    break;
                }
                children = rng.range_u32(0, 2);
            }
        }
        u64::from(arrivals)
    }
}

impl Ward {
    fn receive_household(
        &mut self,
        year: u64,
        children: u32,
        next_id: &mut u64,
        rng: &mut Rng,
    ) -> u32 {
        // The first ward connects to the founding village. Later wards need a road.
        if self.parent.is_some() && self.road_to.is_none() {
            return 0;
        }
        let capacity = self.capacity();
        if capacity.homes() == 0 {
            return 0;
        }
        let people = 2 + children;
        let supplies = self.stores.grain.min(self.stores.water);
        let reserve = (self.residents + people).div_ceil(4);
        let headroom = capacity.housing().saturating_sub(self.residents);
        // A household travels together. If the ward cannot fit all its members,
        // the household seeks another ward rather than leaving children behind.
        if people > headroom || people + reserve > supplies {
            return 0;
        }
        let mut ages = [0; 4];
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
        people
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
        let mut rng = Rng::new(42);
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
        assert_eq!(ward.receive_household(200, 2, &mut ids, &mut rng), 0);
        ward.road_to = Some(1);
        ward.stores.water = 10;
        assert_eq!(ward.receive_household(200, 2, &mut ids, &mut rng), 0);
        ward.stores.water = 11;
        assert_eq!(ward.receive_household(200, 2, &mut ids, &mut rng), 4);
        assert_eq!((ward.residents, ward.stores.water, ids), (26, 7, 27));
        let ages: Vec<_> = ward.cohorts[1..].iter().map(|c| c.age(200)).collect();
        assert!(ages[..2].iter().all(|age| (22..=35).contains(age)));
        assert!(ages[2..].iter().all(|age| (1..=8).contains(age)));
        ward.add_people(allocate(&mut ids, 20, 170));
        ward.stores.water = 50;
        ward.stores.grain = 50;
        assert_eq!(ward.receive_household(200, 2, &mut ids, &mut rng), 0);
        assert_eq!((ward.residents, ward.stores.water, ids), (46, 50, 47));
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
            assert_eq!(
                ward.receive_household(200, 2, &mut 1, &mut Rng::new(seed)),
                4
            );
            for adult in &ward.cohorts[..2] {
                for child in &ward.cohorts[2..] {
                    assert!(adult.age(200) >= child.age(200) + 18);
                }
            }
        }
    }
}
