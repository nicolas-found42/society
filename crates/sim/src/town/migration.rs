//! Families and workers moving between the town and the surrounding region.

use super::{allocate, losses, Census, Rng, Town, Ward, WardLocations, MAP_DIRECTIONS};

// An annual quota for the region outside the map. More connected residents
// support a larger labor and marriage market.
const WARDS_PER_ARRIVAL: usize = 16;
const RESIDENTS_PER_ARRIVAL: usize = 1_150;

#[derive(Clone, Copy)]
enum Arrival {
    Worker,
    Household(u32),
}

impl Arrival {
    const BY_SIZE: [Self; 4] = [
        Self::Worker,
        Self::Household(0),
        Self::Household(1),
        Self::Household(2),
    ];

    fn draw(population: u64, rng: &mut Rng) -> Self {
        // Larger towns draw a greater share of independent young workers.
        const MIN_WORKER_WEIGHT: u64 = 3_750;
        const MAX_WORKER_WEIGHT: u64 = 20_000;
        let growth = population.saturating_sub(1_000).min(10_000);
        let worker_weight =
            MIN_WORKER_WEIGHT + growth * (MAX_WORKER_WEIGHT - MIN_WORKER_WEIGHT) / 10_000;
        if (rng.below(30_000) as u64) < worker_weight {
            Self::Worker
        } else {
            Self::Household(rng.range_u32(0, 2))
        }
    }

    const fn people(self) -> u32 {
        match self {
            Self::Worker => 1,
            Self::Household(children) => 2 + children,
        }
    }
}

impl Town {
    pub(super) fn welcome_arrivals(
        &mut self,
        occupied: &WardLocations,
        census: &mut Census,
        rng: &mut Rng,
    ) {
        let (active, population) = self
            .wards
            .iter()
            .filter(|ward| ward.residents > 0 && ward.has_migration_route())
            .fold((0, 0), |(active, population), ward| {
                (active + 1, population + u64::from(ward.residents))
            });
        let groups = if population * WARDS_PER_ARRIVAL as u64
            > active as u64 * RESIDENTS_PER_ARRIVAL as u64
        {
            (population + rng.below(RESIDENTS_PER_ARRIVAL) as u64) / RESIDENTS_PER_ARRIVAL as u64
        } else {
            ((active + rng.below(WARDS_PER_ARRIVAL)) / WARDS_PER_ARRIVAL) as u64
        };
        if groups == 0 {
            return;
        }

        // Draw the finite regional pool before looking at any destinations.
        // An applicant who cannot find space does not become a different group.
        let mut offered = [0; Arrival::BY_SIZE.len()];
        for _ in 0..groups {
            let people = Arrival::draw(population, rng).people() as usize;
            offered[people - 1] += 1;
        }
        self.place_arrivals(offered, occupied, census, rng);
    }

    fn place_arrivals(
        &mut self,
        mut offered: [u64; Arrival::BY_SIZE.len()],
        occupied: &WardLocations,
        census: &mut Census,
        rng: &mut Rng,
    ) {
        let mut remaining = offered.iter().sum::<u64>();
        let count = self.wards.len();
        let start = rng.below(count);
        for index in (start..count).chain(0..start) {
            // Fit the largest intact household first. Smaller groups can fit
            // elsewhere, and a worker can take a ward's last free bed.
            for (available, arrival) in offered.iter_mut().zip(Arrival::BY_SIZE).rev() {
                if *available > 0 && self.receive_arrival(index, arrival, occupied, census, rng) {
                    *available -= 1;
                    remaining -= 1;
                    if remaining == 0 {
                        return;
                    }
                    break;
                }
            }
        }
    }

    fn receive_arrival(
        &mut self,
        index: usize,
        arrival: Arrival,
        occupied: &WardLocations,
        census: &mut Census,
        rng: &mut Rng,
    ) -> bool {
        let ward = &self.wards[index];
        // A family can reopen a vacant ward with help from its neighbors.
        // A lone worker goes where there is an existing community.
        if ward.residents == 0 && matches!(arrival, Arrival::Worker) {
            return false;
        }
        let people = arrival.people();
        let Some((grain, water)) = ward.arrival_supply_gap(people) else {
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
                .filter_map(|&(dx, dy)| occupied.get(ward.x + dx, ward.y + dy))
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
        ward.settle_arrival(self.year, arrival, &mut self.next_resident, rng);
        census.arrivals += u64::from(people);
        true
    }
}

impl Ward {
    const fn has_migration_route(&self) -> bool {
        // The first ward connects to the founding village. Later wards need a road.
        self.parent.is_none() || self.road_to.is_some()
    }

    fn arrival_supply_gap(&self, people: u32) -> Option<(u32, u32)> {
        if !self.has_migration_route() {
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

    fn settle_arrival(&mut self, year: u64, arrival: Arrival, next_id: &mut u64, rng: &mut Rng) {
        if self.residents == 0 {
            self.birth_credit = 0;
            self.fertility_credit = None;
            self.stores.grain_shortfall_pct = None;
        }
        match arrival {
            Arrival::Worker => {
                let age = rng.range_u32(16, 24);
                self.add_people(allocate(next_id, 1, year - u64::from(age)));
            },
            Arrival::Household(child_count) => {
                let mut ages = [0; 4];
                let ages = &mut ages[..(2 + child_count) as usize];
                let (adults, children) = ages.split_at_mut(2);
                for age in children.iter_mut() {
                    *age = rng.range_u32(1, 8);
                }
                let oldest_child = children.iter().copied().max().unwrap_or(0);
                for age in adults {
                    *age = rng.range_u32(22.max(oldest_child + 18), 35);
                }
                for &age in ages.iter() {
                    self.add_people(allocate(next_id, 1, year - u64::from(age)));
                }
            },
        }
        let people = arrival.people();
        self.stores.grain -= people;
        self.stores.water -= people;
    }

    pub(super) fn depart(&mut self, year: u64, shortfall: u32, rng: &mut Rng) -> u64 {
        const WORK_DEPARTURE_RATE: u32 = 4;
        const SHORTAGE_DEPARTURE_RATE: u32 = 250;
        let len = self.cohorts.len();
        if len == 0 {
            return 0;
        }
        let ordinary_departures = if self.has_migration_route() {
            losses(self.residents, WORK_DEPARTURE_RATE, rng)
        } else {
            0
        };
        let mut seeking_work =
            ordinary_departures + losses(shortfall, SHORTAGE_DEPARTURE_RATE, rng);
        if seeking_work == 0 {
            return 0;
        }
        let start = rng.below(len);
        let before = self.residents;
        for index in (start..len).chain(0..start) {
            let cohort = self.cohorts.get(index).expect("cohort index is in range");
            if (18..=39).contains(&cohort.age(year)) {
                let leaving = seeking_work.min(cohort.size);
                self.cohorts.set_size(index, cohort.size - leaving);
                self.residents -= leaving;
                seeking_work -= leaving;
                if seeking_work == 0 {
                    break;
                }
            }
        }
        self.cohorts.retain_sizes(|cohort| cohort.size);
        u64::from(before - self.residents)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::town::{Stores, WardBuilding, WardBuildingKind, CISTERN_REFILL};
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
            grain_shortfall_pct: None,
        };
        ward.buildings.push(WardBuilding {
            plot: 1,
            kind: WardBuildingKind::Rowhouses,
            begun_year: 199,
            finished_year: Some(200),
            labor_left: 0,
        });
        assert_eq!(ward.arrival_supply_gap(4), None);
        ward.road_to = Some(1);
        ward.stores.water = 10;
        assert_eq!(ward.arrival_supply_gap(4), Some((0, 1)));
        ward.stores.water = 11;
        assert_eq!(ward.arrival_supply_gap(4), Some((0, 0)));
        ward.settle_arrival(200, Arrival::Household(2), &mut ids, &mut Rng::new(42));
        assert_eq!((ward.residents, ward.stores.water, ids), (26, 7, 27));
        let ages: Vec<_> = ward.cohorts.iter_from(1).map(|c| c.age(200)).collect();
        assert!(ages[..2].iter().all(|age| (22..=35).contains(age)));
        assert!(ages[2..].iter().all(|age| (1..=8).contains(age)));
        ward.add_people(allocate(&mut ids, 20, 170));
        ward.stores.water = 50;
        ward.stores.grain = 50;
        assert_eq!(ward.arrival_supply_gap(4), None);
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
        vacant.stores.grain_shortfall_pct = std::num::NonZeroU8::new(50);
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
        let occupied = WardLocations::new(&town.wards);
        let mut census = Census::default();
        let mut rng = Rng::new(42);
        let prior = town.clone();
        assert!(!town.receive_arrival(0, Arrival::Household(1), &occupied, &mut census, &mut rng));
        assert_eq!(
            town, prior,
            "an adjacent ward without a road cannot sponsor"
        );

        town.wards[1].road_to = Some(1);
        town.wards[1].stores.water = 15;
        let prior = town.clone();
        assert!(!town.receive_arrival(0, Arrival::Household(1), &occupied, &mut census, &mut rng));
        assert_eq!(town, prior, "one scarce supply prevents either debit");
        assert_eq!(census, Census::default());

        town.wards[1].stores.water = 16;
        assert!(town.receive_arrival(0, Arrival::Household(1), &occupied, &mut census, &mut rng));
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
        assert_eq!(ward.stores.grain_shortfall_pct, None);
        assert_eq!((ward.workers(201), town.next_resident), (2, 28));

        let labor = ward.harvest(ward.workers(201), ward.capacity(), 100, CISTERN_REFILL);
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
            assert_eq!(ward.arrival_supply_gap(4), Some((0, 0)));
            ward.settle_arrival(200, Arrival::Household(2), &mut 1, &mut Rng::new(seed));
            for adult in ward.cohorts.iter().take(2) {
                for child in ward.cohorts.iter_from(2) {
                    assert!(adult.age(200) >= child.age(200) + 18);
                }
            }
        }
    }

    #[test]
    fn a_worker_can_fill_one_bed_but_cannot_open_an_empty_ward() {
        let mut town = Town {
            year: 200,
            next_resident: 1,
            ..Town::default()
        };
        let mut ward = Ward::new(1, None, None, Place::Hut, 0, 0);
        ward.buildings.push(home(1, WardBuildingKind::Rowhouses));
        ward.stores.grain = 20;
        ward.stores.water = 20;
        town.wards.push(ward);
        let occupied = WardLocations::new(&town.wards);
        let mut census = Census::default();
        let mut rng = Rng::new(42);
        assert!(!town.receive_arrival(0, Arrival::Worker, &occupied, &mut census, &mut rng));
        town.wards[0].add_people(allocate(&mut town.next_resident, 47, 170));
        assert!(!town.receive_arrival(0, Arrival::Household(0), &occupied, &mut census, &mut rng));
        assert!(town.receive_arrival(0, Arrival::Worker, &occupied, &mut census, &mut rng));
        assert!(!town.receive_arrival(0, Arrival::Worker, &occupied, &mut census, &mut rng));
        assert_eq!(
            (town.next_resident, town.wards[0].residents, census.arrivals),
            (49, 48, 1)
        );
        assert_eq!(
            (town.wards[0].stores.grain, town.wards[0].stores.water),
            (19, 19)
        );
        assert!((16..=24).contains(&town.resident(48).unwrap().age));
    }

    #[test]
    fn a_small_villages_annual_quota_can_send_a_worker_to_its_last_bed() {
        let mut town = Town {
            year: 200,
            next_resident: 1,
            ..Town::default()
        };
        let mut ward = Ward::new(1, None, None, Place::Hut, 0, 0);
        ward.buildings.push(home(1, WardBuildingKind::Rowhouses));
        ward.add_people(allocate(&mut town.next_resident, 47, 170));
        ward.stores.grain = 13;
        ward.stores.water = 13;
        town.wards.push(ward);
        let occupied = WardLocations::new(&town.wards);
        let mut accepted = 0;
        for seed in 0..2_048 {
            let mut sample = town.clone();
            let mut census = Census::default();
            sample.welcome_arrivals(&occupied, &mut census, &mut Rng::new(seed));
            if census.arrivals > 0 {
                accepted += 1;
                assert_eq!(census.arrivals, 1);
                let newcomer = sample.resident(48).unwrap();
                assert!((16..=24).contains(&newcomer.age));
                assert_eq!(sample.wards[0].stores.water, 12);
                assert_eq!(sample.wards[0].stores.grain, 12);
            }
        }
        assert!(accepted > 0, "no solo workers came from the annual quota");
    }

    #[test]
    fn a_fixed_pool_fills_different_vacancies_without_replacing_unplaced_groups() {
        let mut town = Town {
            year: 200,
            next_resident: 1,
            ..Town::default()
        };
        for (id, residents, road) in [
            (1, 48, None),
            (2, 47, Some(1)),
            (3, 0, Some(2)),
            (4, 44, None),
            (5, 46, Some(3)),
        ] {
            let mut ward = Ward::new(id, (id > 1).then_some(1), road, Place::Hut, id as i32, 0);
            ward.buildings.push(home(1, WardBuildingKind::Rowhouses));
            if residents > 0 {
                ward.add_people(allocate(&mut town.next_resident, residents, 170));
            }
            ward.stores.grain = 24;
            ward.stores.water = 24;
            town.wards.push(ward);
        }
        let occupied = WardLocations::new(&town.wards);
        let first_arrival = town.next_resident;
        let mut census = Census::default();
        // Two workers, no childless families, no three-person families,
        // and one four-person family. One worker can take the unused bed in
        // ward five after the full and disconnected wards reject everyone.
        town.place_arrivals([2, 0, 0, 1], &occupied, &mut census, &mut Rng::new(7));
        let populations: Vec<_> = town.wards.iter().map(|ward| ward.residents).collect();
        assert_eq!(populations, [48, 48, 4, 44, 47]);
        assert_eq!(census.arrivals, 6);
        assert_eq!(town.next_resident, first_arrival + census.arrivals);

        let mut census = Census::default();
        // The last bed cannot admit a three-person family, and their rejection
        // cannot be converted into a worker filling that bed.
        town.place_arrivals([0, 0, 1, 0], &occupied, &mut census, &mut Rng::new(17));
        assert_eq!(town.wards[4].residents, 47);
        assert_eq!(town.wards[3].residents, 44);
        assert_eq!(town.wards[2].residents, 7);
        assert_eq!(census.arrivals, 3);

        // The ward that could house the family now lacks water. Rejection
        // leaves the population, reserve, and resident ID cursor intact.
        town.wards[2].stores.water = 1;
        let prior = town.clone();
        let mut census = Census::default();
        town.place_arrivals([0, 0, 1, 0], &occupied, &mut census, &mut Rng::new(7));
        assert_eq!(town, prior);
        assert_eq!(census, Census::default());
    }

    #[test]
    fn connected_population_can_draw_more_than_twenty_four_arrival_groups() {
        let simulate = |connected| {
            let mut town = Town {
                year: 200,
                next_resident: 1,
                ..Town::default()
            };
            for id in 1_usize..=40 {
                let parent = (id > 1).then_some(id - 1);
                let road = if connected { parent } else { None };
                let mut ward = Ward::new(id, parent, road, Place::Hut, id as i32, 0);
                ward.buildings = (1..=10)
                    .map(|plot| home(plot, WardBuildingKind::Tenement))
                    .collect();
                ward.add_people(allocate(&mut town.next_resident, 900, 170));
                ward.stores.grain = 300;
                ward.stores.water = 300;
                town.wards.push(ward);
            }
            let occupied = WardLocations::new(&town.wards);
            let mut census = Census::default();
            let first_arrival_id = town.next_resident;
            town.welcome_arrivals(&occupied, &mut census, &mut Rng::new(7));
            let residents: u64 = town
                .wards
                .iter()
                .map(|ward| u64::from(ward.residents))
                .sum();
            assert_eq!(residents, 36_000 + census.arrivals);
            assert_eq!(town.next_resident, first_arrival_id + census.arrivals);
            (town, census)
        };
        let (connected, _) = simulate(true);
        let admitted: Vec<_> = connected
            .wards
            .iter()
            .filter(|ward| ward.residents > 900)
            .map(|ward| ward.residents - 900)
            .collect();
        assert!((31..=32).contains(&admitted.len()));
        assert!(admitted.contains(&1));
        assert!(admitted.iter().any(|&people| people > 1));
        let (disconnected, census) = simulate(false);
        assert!(census.arrivals <= 4);
        assert!(disconnected.wards[1..]
            .iter()
            .all(|ward| ward.residents == 900));
    }

    fn home(plot: usize, kind: WardBuildingKind) -> WardBuilding {
        WardBuilding {
            plot,
            kind,
            begun_year: 199,
            finished_year: Some(200),
            labor_left: 0,
        }
    }
}
