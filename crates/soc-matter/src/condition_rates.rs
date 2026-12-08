use crate::mix::MaterialProps;
use serde::{Deserialize, Serialize};

/// Per-material rates driving Subsystem E (Condition & Decay) — OQ-07.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ConditionRates {
    /// Rate of moisture uptake from ambient humidity (1/day at 100% RH).
    pub hygroscopic_rate_per_day: f32,
    /// Rate of microbial/biological spoilage at optimal warm/wet conditions (1/day).
    pub decay_rate_per_day: f32,
    /// Rate of chemical oxidation/rust/corrosion in moist oxygen (1/day).
    pub corrosion_rate_per_day: f32,
    /// Rate of thermal chemical change (cooking, charring, firing) above threshold T (1/s).
    pub thermal_change_rate_per_s: f32,
    /// Temperature above which thermal chemical transformation begins (K).
    pub thermal_change_onset_k: f32,
}

impl ConditionRates {
    /// Derive physically grounded condition rates from the 13 material properties and group.
    pub fn derive(props: &MaterialProps, group_no: u8) -> Self {
        let is_fluid = props.hardness_mohs == 0.0;
        let is_organic = matches!(group_no, 2 | 3) && props.combustion_mj_kg > 0.0;
        let is_food_like = props.bio_utility > 0.25 && !is_fluid;
        let is_metal = props.bandgap_ev == 0.0 && props.log10_elec_cond_s_m > 3.0 && !is_fluid;

        let hygroscopic_rate_per_day = if is_fluid {
            0.0
        } else if group_no == 1 && props.hardness_mohs <= 2.0 {
            // Raw clay / porous earths absorb/lose water rapidly.
            0.35
        } else if is_organic {
            0.18
        } else if group_no == 1 || group_no == 9 {
            0.005
        } else {
            0.02
        };

        let decay_rate_per_day = if is_food_like {
            // Raw meat & soft fruit spoil fast when warm and wet; dry grain spoils much slower.
            let softness = (1.0 - (props.hardness_mohs / 3.0).clamp(0.0, 1.0)).max(0.15);
            0.45 * softness
        } else if is_organic {
            // Wood, hide, fiber decay slowly in damp warm conditions.
            0.015 * (1.0 - (props.hardness_mohs / 5.0).clamp(0.0, 0.85))
        } else {
            0.0
        };

        let corrosion_rate_per_day = if is_metal && props.rx_polarity < -0.05 {
            // Reactive metals (Fe, Zn, Al, Li, Na) oxidize proportionally to |Rx|.
            0.02 * (-props.rx_polarity).clamp(0.0, 1.0)
        } else if group_no == 4 && props.rx_polarity.abs() > 0.2 {
            0.005 * props.rx_polarity.abs()
        } else {
            0.0
        };

        let thermal_change_onset_k = if is_food_like {
            // Cooking onset around 335 K (62 C)
            335.0f32.min(props.thermal_ceiling_k)
        } else if group_no == 1 && props.hardness_mohs <= 2.0 {
            // Clay firing / sintering onset around 900 K
            900.0
        } else {
            (props.thermal_ceiling_k * 0.72).max(320.0)
        };

        let thermal_change_rate_per_s = if is_food_like {
            0.004
        } else if is_organic {
            0.002
        } else {
            0.001
        };

        Self {
            hygroscopic_rate_per_day,
            decay_rate_per_day,
            corrosion_rate_per_day,
            thermal_change_rate_per_s,
            thermal_change_onset_k,
        }
    }

    /// Derive condition rates directly from a continuous 24-element [`crate::elements::MatterSample`].
    pub fn from_sample(sample: &crate::elements::MatterSample) -> Self {
        let props = sample.derive_props();
        Self::from_props_and_sample(&props, sample)
    }

    /// Zero-recomputation variant using pre-derived [`MaterialProps`] cached on [`PhysicalPart`].
    #[inline]
    pub fn from_props_and_sample(props: &MaterialProps, sample: &crate::elements::MatterSample) -> Self {
        let group_no = if sample.bonds.organic_frac() > 0.3 {
            3
        } else if sample.bonds.metallic > 0.5 {
            5
        } else {
            1
        };
        Self::derive(props, group_no)
    }
}
