//! Annual rates per 10,000 residents. These approximate a well-supplied
//! preindustrial population with high childhood losses and a long adult tail.

use crate::rng::Rng;

pub(super) const RATE_SCALE: u32 = 10_000;
pub(super) const INFANT_MORTALITY: u32 = 1_800;

pub(super) const fn fertility(age: u64) -> u32 {
    // Cohorts represent both sexes, so the rates already account for the
    // fraction able to bear children. Partnership and spacing are averaged.
    match age {
        16..=19 => 80,
        20..=24 => 670,
        25..=29 => 1_250,
        30..=34 => 1_180,
        35..=39 => 825,
        40..=44 => 420,
        45..=49 => 65,
        _ => 0,
    }
}

pub(super) const fn mortality(age: u64) -> u32 {
    // First-year mortality is charged in the census that records the birth.
    match age {
        0 => 0,
        1 => 650,
        2 => 400,
        3 => 280,
        4 => 220,
        5..=14 => 70,
        15..=24 => 60,
        25..=39 => 80,
        40..=49 => 130,
        50..=59 => 250,
        60..=69 => 550,
        70..=79 => 1_200,
        80..=89 => 2_300,
        90..=99 => 3_800,
        _ => RATE_SCALE,
    }
}

/// Sample each member of a small group. Round the expected losses for larger
/// groups with one draw so census work stays bounded by the number of cohorts.
pub(super) fn losses(people: u32, rate: u32, rng: &mut Rng) -> u32 {
    match rate {
        0 => 0,
        RATE_SCALE => people,
        _ if people <= 8 => (0..people)
            .filter(|_| rng.below(RATE_SCALE as usize) < rate as usize)
            .count() as u32,
        _ => (people * rate + rng.below(RATE_SCALE as usize) as u32) / RATE_SCALE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newborn_losses_allow_the_binomial_tail() {
        let samples = 20_000;
        let counts = (0..samples).map(|seed| losses(4, INFANT_MORTALITY, &mut Rng::new(seed)));
        let (total, multiple) = counts.fold((0, 0), |(total, multiple), count| {
            (total + count, multiple + u32::from(count >= 2))
        });
        // The expectation is 0.72 deaths and a 15.09% chance of two or more.
        assert!((14_000..14_800).contains(&total));
        assert!((2_800..3_250).contains(&multiple));
    }

    #[test]
    fn age_schedule_survives_childhood_and_maintains_a_long_adult_tail() {
        let mut survival = f64::from(RATE_SCALE - INFANT_MORTALITY) / f64::from(RATE_SCALE);
        let mut expected_years = 0.5;
        for age in 1..=100 {
            expected_years += survival;
            if age == 15 {
                assert!((0.60..0.70).contains(&survival));
            }
            if age == 70 {
                assert!((0.15..0.30).contains(&survival));
            }
            survival *= f64::from(RATE_SCALE - mortality(age)) / f64::from(RATE_SCALE);
        }
        assert!((30.0..41.0).contains(&expected_years));
        let lifetime_births = 2 * (0..100).map(fertility).sum::<u32>();
        assert!((43_000..50_000).contains(&lifetime_births));
    }
}
