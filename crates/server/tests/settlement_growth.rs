#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use society_server::persistence;
    use society_sim::{step, Place, World};

    #[test]
    #[ignore = "headless founding-to-growth trajectory"]
    fn founding_village_reaches_a_growth_milestone_after_reloading() {
        let mut world = World::founding(7);
        let path =
            std::env::temp_dir().join(format!("society-village-growth-{}.soc", std::process::id()));
        let mut previous = (world.population(), world.completed_buildings());
        assert_eq!(previous, (9, 0));
        let mut reloaded = false;

        while world.population() < 1_000 && world.completed_buildings() < 100 {
            assert!(world.turn < 160_000, "growth stalled at {previous:?}");
            previous = (world.population(), world.completed_buildings());
            if !reloaded && previous.0 >= 100 && world.turn % 144 == 143 {
                persistence::save(&world, &path).unwrap();
                let mut resumed = persistence::load(&path).unwrap().unwrap();
                std::fs::remove_file(&path).unwrap();
                for _ in 0..3 {
                    let uninterrupted = step(&mut world).unwrap();
                    let loaded = step(&mut resumed).unwrap();
                    assert_eq!(
                        serde_json::to_vec(&uninterrupted).unwrap(),
                        serde_json::to_vec(&loaded).unwrap()
                    );
                }
                assert_eq!(world.town, resumed.town);
                assert_eq!(world.buildings, resumed.buildings);
                world = resumed;
                reloaded = true;
            } else {
                step(&mut world).unwrap();
            }
        }

        assert!(reloaded);
        assert!(previous.0 < 1_000 && previous.1 < 100);
        assert!(world.town.wards().len() > 1);
        assert!(world.core_completed_buildings() <= 18);
        assert!(world.buildings.iter().all(|building| {
            building
                .completed_turn
                .is_none_or(|finished| building.started_turn < finished)
        }));
        println!(
            "seed {} turn {} population {} buildings {} core {} wards {} previous {previous:?}",
            world.seed,
            world.turn,
            world.population(),
            world.completed_buildings(),
            world.core_completed_buildings(),
            world.town.wards().len(),
        );
    }

    #[test]
    #[ignore = "full founding-to-city run with a real save and reload"]
    fn the_same_village_exceeds_both_growth_thresholds() {
        let mut world = World::founding(7);
        let target = (1_000_001, 10_001);
        let mut previous = (world.population(), world.completed_buildings());
        assert_eq!(previous, (9, 0));
        let mut reloaded = false;
        let path =
            std::env::temp_dir().join(format!("society-million-test-{}.json", std::process::id()));

        while world.population() < target.0 || world.completed_buildings() < target.1 {
            assert!(world.turn < 320_000, "growth stalled at {previous:?}");
            previous = (world.population(), world.completed_buildings());
            if !reloaded && world.population() >= 100_000 && world.turn % 144 == 143 {
                persistence::save(&world, &path).unwrap();
                let mut resumed = persistence::load(&path).unwrap().unwrap();
                assert_eq!(world.town, resumed.town);
                assert_eq!(world.buildings, resumed.buildings);
                for _ in 0..3 {
                    let expected = step(&mut world).unwrap();
                    let got = step(&mut resumed).unwrap();
                    assert_eq!(
                        serde_json::to_vec(&expected).unwrap(),
                        serde_json::to_vec(&got).unwrap()
                    );
                }
                assert_eq!(resumed.town, world.town);
                assert_eq!(resumed.buildings, world.buildings);
                world = resumed;
                reloaded = true;
                std::fs::remove_file(&path).unwrap();
            } else {
                step(&mut world).unwrap();
            }
        }
        assert!(reloaded, "the census boundary was exercised after a reload");
        assert!(previous.0 < target.0 || previous.1 < target.1);

        let mut ranges: Vec<_> = world.town.resident_ranges().collect();
        ranges.sort_unstable_by_key(|range| range.first_id);
        assert!(ranges
            .windows(2)
            .all(|pair| pair[0].first_id + u64::from(pair[0].len) <= pair[1].first_id));
        let town_living: u64 = ranges.iter().map(|range| u64::from(range.len)).sum();
        let census = world.town.totals();
        assert!(
            census.arrivals > 24,
            "the town continued to receive settlers"
        );
        assert!(census.departures > 0, "some residents left the town");
        assert_eq!(
            town_living,
            census.arrivals + census.births - census.deaths - census.departures
        );
        assert_eq!(
            world.population(),
            town_living + u64::try_from(world.living().count()).unwrap()
        );

        let mut plots = HashSet::new();
        for district in Place::ALL {
            for building in world
                .buildings
                .at(district)
                .iter()
                .filter(|b| b.is_complete())
            {
                assert!(plots.insert((district.ring_index(), building.plot)));
                assert_eq!(building.work_done, building.kind.work_required());
            }
        }
        let mut ward_plots = HashSet::new();
        let mut total_occupancy = 0;
        for ward in world.town.wards() {
            let summary = ward.summary();
            assert!(summary.residents <= summary.housing);
            total_occupancy += u64::from(summary.residents);
            for building in ward.buildings.iter().filter(|b| b.finished_year.is_some()) {
                assert_eq!(building.labor_left, 0);
                assert!(ward_plots.insert((ward.id, building.plot)));
            }
        }
        assert_eq!(town_living, total_occupancy);
        assert_eq!(world.completed_buildings(), plots.len() + ward_plots.len());

        println!(
        "seed {} turn {}: {} living residents and {} completed buildings in {} wards; prior = {previous:?}; replay crosses a census after loading",
        world.seed, world.turn, world.population(), world.completed_buildings(), world.town.wards().len()
    );
    }
}
