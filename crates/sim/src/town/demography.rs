//! Annual rates per 10,000 residents. These approximate a well-supplied
//! preindustrial population with high childhood losses and a long adult tail.

use crate::rng::Rng;

pub(super) const RATE_SCALE: u32 = 10_000;
pub(super) const INFANT_MORTALITY: u32 = 1_800;
pub(super) const SMALL_GROUP: u32 = 8;

/// Convert the observed average across all pairs to the chance for a pair
/// without a child born at the previous census. About three quarters of
/// newborns survive to the next census in a well-supplied ward.
pub(super) const fn fertility_without_infant(average_pair_rate: u32) -> u32 {
    average_pair_rate * RATE_SCALE / (RATE_SCALE - average_pair_rate * 3 / 4)
}

pub(super) const fn fertility(age: u64) -> u32 {
    // Cohorts represent both sexes, so the rates already account for the
    // fraction able to bear children. Partnership and spacing are averaged.
    match age {
        16..=19 => 50,
        20..=24 => 250,
        25..=29 => 950,
        30..=34 => 1_460,
        35..=39 => 1_125,
        40..=44 => 585,
        45..=49 => 90,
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
        _ if people <= SMALL_GROUP => (0..people)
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
    }

    #[test]
    fn fertility_peaks_in_the_early_thirties_at_about_four_and_a_half_births() {
        let peak = (0..100).map(fertility).max().unwrap();
        assert!((30..=34).all(|age| fertility(age) == peak));
        assert!(fertility(22) < fertility(27) && fertility(37) < peak);
        let lifetime_births = 2 * (0..100).map(fertility).sum::<u32>();
        assert!((44_000..46_000).contains(&lifetime_births));
    }

    #[test]
    fn translating_age_rates_preserves_the_average_at_ordinary_infant_survival() {
        for age in 16..50 {
            let average = 2 * fertility(age);
            let available = RATE_SCALE - average * 3 / 4;
            let calibrated = fertility_without_infant(average) * available / RATE_SCALE;
            assert!(average.abs_diff(calibrated) <= 1);
        }
    }
}
