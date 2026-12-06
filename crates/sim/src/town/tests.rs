use std::collections::HashSet;

use super::*;

#[test]
fn town_production_supports_demographic_growth() {
    let mut town = Town::default();
    town.found(YEAR_TURNS);
    for year in 2..=2_200 {
        town.census(100, year * YEAR_TURNS, 7);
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
        totals.arrivals + totals.births - totals.deaths - totals.departures,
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
fn harvest_varies_by_area_within_the_same_growing_season() {
    let mut years_with_local_variation = 0;
    let mut severe_years = 0;
    let mut total_yield = 0;
    for year in 1..=512 {
        let season_seed = Rng::new(7 ^ (year * YEAR_TURNS)).next_u64();
        let center = local_harvest(0, 0, 100, season_seed);
        let outer = local_harvest(-11, 12, 100, season_seed);
        assert_eq!(center, local_harvest(-1, 1, 100, season_seed));
        assert_eq!(outer, local_harvest(-10, 13, 100, season_seed));
        assert!((62..=116).contains(&center) && (62..=116).contains(&outer));
        assert_eq!(local_harvest(-12, 12, 0, season_seed), 0);
        years_with_local_variation += usize::from(center != outer);
        severe_years += usize::from(center < 80);
        total_yield += center;
    }
    assert!(years_with_local_variation >= 470);
    assert!((6..=32).contains(&severe_years));
    assert!((99..=102).contains(&(total_yield / 512)));
}

#[test]
fn a_regional_failure_uses_up_surplus_across_two_growing_seasons() {
    let start = 243 * YEAR_TURNS;
    assert_eq!(regional_harvest(100, 7, start), 65);
    assert_eq!(regional_harvest(100, 7, start + YEAR_TURNS), 75);
    assert_eq!(regional_harvest(100, 7, start + 2 * YEAR_TURNS), 100);

    let mut town = Town::default();
    for (id, x) in [(1, 0), (2, 12)] {
        let mut ward = Ward::new(id, (id > 1).then_some(1), None, Place::Hut, x, 0);
        ward.add_people(allocate(&mut town.next_resident, 250, 317));
        let projects = [WardBuildingKind::Farm, WardBuildingKind::Cistern]
            .into_iter()
            .chain(std::iter::repeat_n(WardBuildingKind::Rowhouses, 12));
        ward.buildings = projects
            .enumerate()
            .map(|(index, kind)| WardBuilding {
                plot: index + 1,
                kind,
                begun_year: 341,
                finished_year: Some(342),
                labor_left: 0,
            })
            .collect();
        ward.stores.grain = 100;
        town.wards.push(ward);
    }
    town.totals.arrivals = 500;
    town.census(100, start, 7);
    assert!(town
        .wards
        .iter()
        .all(|ward| { (1..100).contains(&ward.stores.grain) && ward.stores.water > 80 }));

    let before = town.living();
    let report = town.census(100, start + YEAR_TURNS, 7);
    assert_eq!(report.births, 0);
    assert!(report.deaths > 0);
    assert!(town.wards.iter().all(|w| w.stores.grain == 0));
    assert_eq!(town.living() + report.deaths + report.departures, before);

    town.census(100, start + 2 * YEAR_TURNS, 7);
    assert!(town.wards.iter().all(|w| w.stores.grain > 0));
}

#[test]
fn stored_water_cushions_one_dry_year_before_rationing() {
    let mut town = Town::default();
    // An isolated ward with enough grain and water-handling labor, so the
    // test exercises water collection and reserves without road relief.
    let mut ward = Ward::new(1, Some(2), None, Place::Hut, 0, 0);
    ward.add_people(allocate(&mut town.next_resident, 330, 100));
    ward.stores.grain = 700;
    ward.stores.water = 70;
    ward.buildings = [
        WardBuildingKind::Cistern,
        WardBuildingKind::Farm,
        WardBuildingKind::Farm,
    ]
    .into_iter()
    .chain(std::iter::repeat_n(WardBuildingKind::Rowhouses, 14))
    .enumerate()
    .map(|(index, kind)| WardBuilding {
        plot: index + 1,
        kind,
        begun_year: 151,
        finished_year: Some(152),
        labor_left: 0,
    })
    .collect();
    town.totals.arrivals = 330;
    town.wards.push(ward);
    let mut normal = town.clone();
    let mut wetter = town.clone();
    let mut only_spring = town.clone();
    only_spring.wards[0].buildings.remove(0);
    let mut dry_spring = only_spring.clone();

    let normal_first = normal.census(100, 54 * YEAR_TURNS, 7);
    let dry_first = town.census(72, 54 * YEAR_TURNS, 7);
    wetter.census(120, 54 * YEAR_TURNS, 7);
    assert_eq!(normal.wards[0].stores.water, wetter.wards[0].stores.water);
    let spring_normal = only_spring.census(100, 54 * YEAR_TURNS, 7);
    let spring_dry = dry_spring.census(72, 54 * YEAR_TURNS, 7);
    assert_eq!(spring_normal.deaths, spring_dry.deaths);
    assert_eq!(dry_spring.wards[0].stores.water, 0);
    assert!(spring_dry.deaths > dry_first.deaths);
    assert_eq!(normal_first.deaths, dry_first.deaths);
    assert_eq!(normal.living(), town.living());
    assert!(town.wards[0].stores.water < 20);
    assert!(normal.wards[0].stores.water > 70);

    let normal_second = normal.census(100, 55 * YEAR_TURNS, 7);
    let dry_second = town.census(72, 55 * YEAR_TURNS, 7);
    assert!(dry_second.deaths > normal_second.deaths);
    assert_eq!(town.wards[0].stores.water, 0);
    assert!(town.wards[0].stores.grain >= town.wards[0].residents);

    town.census(100, 56 * YEAR_TURNS, 7);
    assert!(town.wards[0].stores.water > 0);
    assert_eq!(town.living(), u64::from(town.wards[0].residents));
}

#[test]
fn a_cistern_finished_at_census_serves_the_following_year() {
    let mut beginning = Town::default();
    let mut ward = Ward::new(1, None, None, Place::Hut, 0, 0);
    ward.add_people(allocate(&mut beginning.next_resident, 108, 100));
    ward.stores.grain = 220;
    ward.stores.water = 220;
    ward.buildings = [WardBuildingKind::Tenement, WardBuildingKind::Cistern]
        .into_iter()
        .enumerate()
        .map(|(index, kind)| WardBuilding {
            plot: index + 1,
            kind,
            begun_year: 125,
            finished_year: Some(126),
            labor_left: 0,
        })
        .collect();
    beginning.totals.arrivals = 108;
    beginning.wards.push(ward);
    let mut additional_deaths = 0;
    for seed in 0..128 {
        let mut early = beginning.clone();
        let mut late = beginning.clone();
        let cistern = &mut late.wards[0].buildings[1];
        cistern.finished_year = None;
        cistern.labor_left = 1;
        assert_eq!(late.wards[0].capacity().infant_crowding_risk(108), 800);
        let early_report = early.census(100, 27 * YEAR_TURNS, seed);
        let late_report = late.census(100, 27 * YEAR_TURNS, seed);
        assert_eq!(late.wards[0].buildings[1].finished_year, Some(127));
        let exposure_next_year = |town: &Town| town.wards[0].capacity().infant_crowding_risk(108);
        assert_eq!(exposure_next_year(&late), exposure_next_year(&early));
        assert_eq!(early_report.births, late_report.births);
        additional_deaths += late_report.deaths - early_report.deaths;
    }
    assert!(additional_deaths > 0);
}

#[test]
fn limited_reserves_reduce_births_before_famine() {
    let mut ample = Ward::new(1, None, None, Place::Hut, 0, 0);
    let mut next_id = 1;
    ample.add_people(allocate(&mut next_id, 20, 100));
    ample.add_people(allocate(&mut next_id, 2, 131));
    ample.stores.grain = 28;
    ample.stores.water = 28;
    let mut thin = ample.clone();
    thin.stores.grain = 25;
    assert_eq!(
        ample
            .census(132, 0, 0, &mut next_id, &mut Rng::new(7))
            .births,
        2
    );
    assert_eq!(
        thin.census(132, 0, 0, &mut next_id, &mut Rng::new(7))
            .births,
        1
    );
}

#[test]
fn a_grain_shortfall_delays_births_after_reserves_recover() {
    let mut next_id = 1;
    let mut hungry = Ward::new(1, None, None, Place::Hut, 0, 0);
    hungry.add_people(allocate(&mut next_id, 80, 100));
    hungry.buildings.push(WardBuilding {
        plot: 1,
        kind: WardBuildingKind::Tenement,
        begun_year: 129,
        finished_year: Some(130),
        labor_left: 0,
    });
    hungry.stores.grain = 32;
    hungry.stores.water = 160;
    let hardship = hungry.census(131, 0, 0, &mut next_id, &mut Rng::new(7));
    assert_eq!(hardship.births, 0);
    assert_eq!(hungry.stores.grain_shortfall_pct, NonZeroU8::new(60));

    let mut control = hungry.clone();
    control.stores = Stores::default();
    for ward in [&mut hungry, &mut control] {
        ward.stores.grain = 160;
        ward.stores.water = 160;
    }
    let recovered = hungry.census(132, 0, 0, &mut next_id, &mut Rng::new(7));
    let supplied = control.census(132, 0, 0, &mut next_id, &mut Rng::new(7));
    assert!(
        recovered.births < supplied.births,
        "{recovered:?} vs {supplied:?}"
    );
    assert_eq!(hungry.stores.grain_shortfall_pct, None);

    control.stores.grain = 160;
    control.stores.water = 1;
    assert!(control.ration(133, &mut Rng::new(7)).1 > 0);
    assert_eq!(control.stores.grain_shortfall_pct, None);
}

#[test]
fn a_small_ward_varies_births_and_gives_a_pair_time_to_care_for_an_infant() {
    let mut pair = Ward::new(1, None, None, Place::Hut, 0, 0);
    let mut next_id = 1;
    pair.add_people(allocate(&mut next_id, 2, 100));
    let mut with_infant = pair.clone();
    with_infant.add_people(allocate(&mut next_id, 1, 131));
    let count = |ward: &Ward, year, security| {
        (0..2_000)
            .map(|seed| {
                ward.clone()
                    .potential_births(year, security, &mut Rng::new(seed))
            })
            .sum::<u32>()
    };

    assert!((680..815).contains(&count(&pair, 132, RATE_SCALE)));
    assert!((310..440).contains(&count(&pair, 132, RATE_SCALE / 2)));
    assert_eq!(count(&with_infant, 132, RATE_SCALE), 0);
    assert_eq!(
        count(&with_infant, 133, RATE_SCALE),
        count(&pair, 133, RATE_SCALE)
    );
}

#[test]
fn a_surviving_infant_takes_one_birth_opportunity_at_both_sampling_scales() {
    let count = |pairs, infants, security| {
        let mut ward = Ward::new(1, None, None, Place::Hut, 0, 0);
        let mut next_id = 1;
        ward.add_people(allocate(&mut next_id, pairs * 2, 100));
        if infants > 0 {
            ward.add_people(allocate(&mut next_id, infants, 131));
        }
        let mut rng = Rng::new(501);
        (0..10_000)
            .map(|_| ward.potential_births(132, security, &mut rng))
            .sum::<u32>()
    };

    for pairs in [8, 9, 40] {
        assert_eq!(count(pairs, pairs, RATE_SCALE), 0);
        assert_eq!(count(pairs, 0, 0), 0);
        let births_per_available_pair = count(pairs, pairs - 2, RATE_SCALE) / 2;
        assert!((3_600..3_880).contains(&births_per_available_pair));
        let at_half_reserves = count(pairs, pairs - 2, RATE_SCALE / 2) / 2;
        assert!((1_760..1_980).contains(&at_half_reserves));
    }
}

#[test]
fn an_isolated_adult_needs_a_partner_to_build_fertility_credit() {
    let mut ward = Ward::new(1, None, None, Place::Hut, 0, 0);
    let mut next_id = 1;
    ward.add_people(allocate(&mut next_id, 1, 100));
    let mut rng = Rng::new(7);
    for year in 125..135 {
        ward.stores.grain = 8;
        ward.stores.water = 8;
        assert_eq!(ward.census(year, 0, 0, &mut next_id, &mut rng).births, 0);
        assert!(ward.fertility_credit.is_none());
    }
    ward.add_people(allocate(&mut next_id, 1, 110));
    assert!((0..64).any(|seed| ward.potential_births(135, RATE_SCALE, &mut Rng::new(seed)) > 0));
}

#[test]
fn tenement_crowding_risk_rises_with_occupancy() {
    let tenement = Capacity {
        tenements: 1,
        cisterns: 1,
        ..Capacity::default()
    };
    let housing = tenement.housing();
    let at = |residents| tenement.infant_crowding_risk(residents);
    assert_eq!(at(housing / 2), 0);
    assert_eq!(at(housing * 3 / 4), 200);
    assert!(at(housing * 3 / 4 - 1) < at(housing * 3 / 4));
    assert!(at(housing * 3 / 4 + 1) > at(housing * 3 / 4));
    assert_eq!(at(housing), INFANT_CROWDING_RISK);
    assert_eq!(at(housing + 1), at(housing));
    assert_eq!(Capacity::default().infant_crowding_risk(CAMP_BEDS), 0);
}

#[test]
fn water_infrastructure_protects_children_in_busy_tenements() {
    let crowded = Capacity {
        tenements: 1,
        ..Capacity::default()
    };
    let supplied = Capacity {
        cisterns: 1,
        ..crowded
    };
    let beds = crowded.housing();
    assert_eq!(crowded.infant_crowding_risk(beds / 2), 0);
    assert_eq!(crowded.infant_crowding_risk(beds), 1_000);
    assert_eq!(supplied.infant_crowding_risk(beds), 400);
    let limited = Capacity {
        tenements: 4,
        cisterns: 1,
        ..Capacity::default()
    };
    assert!(limited.infant_crowding_risk(340) > supplied.infant_crowding_risk(beds));
    assert!(limited.infant_crowding_risk(340) < crowded.infant_crowding_risk(beds));
}

#[test]
fn shortages_expose_people_by_age_instead_of_cohort_position() {
    let mut ward = Ward::new(1, None, None, Place::Hut, 0, 0);
    let mut next_id = 1;
    for age in [3, 27, 70, 11, 3] {
        ward.add_people(allocate(&mut next_id, 200, 200 - age));
    }
    let mut partial = ward.clone();
    partial.stores.grain = 1_000;
    partial.stores.water = 500;
    let (deaths, shortage) = partial.ration(200, &mut Rng::new(7));
    assert_eq!(shortage, 500);
    assert!((53..=55).contains(&deaths));
    assert_eq!(partial.stores.grain, 0);
    assert_eq!(partial.stores.water, 0);
    assert_eq!(u64::from(partial.residents) + deaths, 1_000);

    let (deaths, shortage) = ward.ration(200, &mut Rng::new(7));
    assert_eq!((deaths, shortage), (108, 1_000));
    let survivors: Vec<_> = ward.cohorts.iter().map(|cohort| cohort.size).collect();
    assert_eq!(survivors, [170, 189, 178, 185, 170]);
    assert_eq!(ward.residents, survivors.iter().sum::<u32>());
}

#[test]
fn reserves_cushion_one_crop_failure_and_run_short_in_the_next() {
    let mut ward = Ward::new(1, None, None, Place::Hut, 0, 0);
    let mut next_id = 1;
    ward.add_people(allocate(&mut next_id, 100, 170));
    ward.stores.grain = 30;
    let capacity = Capacity {
        farms: 1,
        cisterns: 1,
        ..Capacity::default()
    };
    let mut rng = Rng::new(7);

    ward.harvest(100, capacity, 45, CISTERN_REFILL);
    assert_eq!(ward.ration(200, &mut rng), (0, 0));
    assert_eq!(ward.stores.grain, 5);
    ward.harvest(100, capacity, 45, CISTERN_REFILL);
    let (deaths, shortage) = ward.ration(201, &mut rng);
    assert_eq!(shortage, 20);
    assert!(deaths > 0);
    assert_eq!(ward.stores.grain, 0);
    ward.harvest(ward.residents, capacity, 100, CISTERN_REFILL);
    assert_eq!(ward.ration(202, &mut rng), (0, 0));
    assert!(ward.stores.grain > 0);
}

#[test]
fn settling_ward_moves_generation_spanning_ranges_without_duplicating_ids() {
    let mut source = Ward::new(1, None, None, Place::Hut, 0, 0);
    let mut destination = Ward::new(2, Some(1), Some(1), Place::Hut, 1, 0);
    let mut next_id = 1;
    for (age, size) in [(62, 10), (40, 10), (24, 30), (12, 10), (3, 20)] {
        source.add_people(allocate(&mut next_id, size, 100 - age));
    }
    source.stores = Stores {
        grain: 2 * MIGRANTS,
        water: 2 * MIGRANTS,
        timber: 16,
        grain_shortfall_pct: None,
    };
    source.send_settlers(
        &mut destination,
        100,
        Settlers {
            children: 30,
            adults: 40,
        },
    );
    assert_eq!(source.residents + destination.residents, 80);
    assert_eq!(destination.residents, MIGRANTS);
    let destination_sizes: Vec<_> = destination.cohorts.iter().map(|c| c.size).collect();
    assert_eq!(destination_sizes, [4, 12, 2, 6]);
    for id in 1..next_id {
        assert_ne!(
            source.cohorts.iter().any(|c| c.contains(id)),
            destination.cohorts.iter().any(|c| c.contains(id))
        );
    }
    assert_eq!(source.stores.grain + destination.stores.grain, 2 * MIGRANTS);
}

#[test]
fn a_failed_harvest_blocks_births_even_if_everyone_survives() {
    let mut founding = Town::default();
    founding.found(YEAR_TURNS);
    founding.wards[0].stores.grain = 0;
    let mut years_with_deaths = 0;
    for seed in 0..32 {
        let mut town = founding.clone();
        let census = town.census(0, 2 * YEAR_TURNS, seed);
        assert_eq!(census.births, 0);
        years_with_deaths += usize::from(census.deaths > 0);
        assert_eq!(
            town.living(),
            founding.living() - census.deaths - census.departures
        );
        assert_eq!(
            town.living(),
            town.resident_ranges()
                .map(|r| u64::from(r.len))
                .sum::<u64>()
        );
    }
    assert!((16..32).contains(&years_with_deaths));
}
