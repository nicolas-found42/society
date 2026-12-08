//! Raw 8-Channel Interoceptive Homeostatic Error Vector (Issue #52 Phase 4, US #28 & Decision §6).
//!
//! Replaces domain-tagged survival goals with pure physiological error signals directly from the
//! 8-compartment human anatomy:
//! `energy_deficit`, `hydration_deficit`, `thermal_cold_error`, `thermal_heat_error`,
//! `nociceptive_pain`, `fatigue`, `oxygen_stress`, `social_affiliation_drive`.

use serde::{Deserialize, Serialize};
use soc_core::CanonicalHasher;

pub const INTERO_DIM: usize = 8;

/// Pure physiological interoceptive state sensed internally by an agent (ZERO domain concepts!).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Interoception {
    /// Caloric / glycogen / tissue depletion deficit `[0..1]`.
    pub energy_deficit: f32,
    /// Body water / plasma osmotic deficit `[0..1]`.
    pub hydration_deficit: f32,
    /// Core + peripheral skin hypothermia error `[0..1]`.
    pub thermal_cold_error: f32,
    /// Core hyperthermia / heat-stress error `[0..1]`.
    pub thermal_heat_error: f32,
    /// Aggregate nociceptive wound, fracture, burn, and toxin pain `[0..1]`.
    pub nociceptive_pain: f32,
    /// Neuromuscular & metabolic exertion fatigue `[0..1]`.
    pub fatigue: f32,
    /// Blood oxygen desaturation / smoke / hypoxia stress `[0..1]`.
    pub oxygen_stress: f32,
    /// Mammalian social proximity & kin/mate affiliation drive `[0..1]`.
    pub social_affiliation_drive: f32,
    /// Threat/startle autonomic arousal `[0..1]` (pure sensory looming/predator/scorch reflex).
    pub threat_arousal: f32,
    /// Derived physiological surplus margin `[0..1]` (high when all homeostatic errors are small).
    pub surplus_margin: f32,
}

impl Interoception {
    /// The 8 canonical homeostatic error channels as a fixed array.
    #[inline]
    pub fn as_array(&self) -> [f32; INTERO_DIM] {
        [
            self.energy_deficit,
            self.hydration_deficit,
            self.thermal_cold_error,
            self.thermal_heat_error,
            self.nociceptive_pain,
            self.fatigue,
            self.oxygen_stress,
            self.social_affiliation_drive,
        ]
    }

    /// Quadratic homeostatic free-energy cost (`F = sum w_i * e_i^2`): the SOLE intrinsic objective
    /// of Active-Inference planning and fast-habit reinforcement!
    #[inline]
    pub fn free_energy_cost(&self) -> f32 {
        let e = self.energy_deficit;
        let h = self.hydration_deficit;
        let c = self.thermal_cold_error;
        let ht = self.thermal_heat_error;
        let p = self.nociceptive_pain;
        let f = self.fatigue;
        let o = self.oxygen_stress;
        let s = self.social_affiliation_drive;
        let t = self.threat_arousal;
        2.4 * h * h
            + 2.0 * e * e
            + 1.8 * c * c
            + 1.8 * ht * ht
            + 2.6 * o * o
            + 1.6 * p * p
            + 2.5 * t * t
            + 0.7 * f * f
            + 0.35 * s * s
    }

    /// Peak immediate physiological survival urgency `[0..1]`.
    #[inline]
    pub fn max_urgency(&self) -> f32 {
        self.energy_deficit
            .max(self.hydration_deficit)
            .max(self.thermal_cold_error)
            .max(self.thermal_heat_error)
            .max(self.oxygen_stress)
            .max(self.nociceptive_pain * 0.85)
            .max(self.threat_arousal)
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        for v in [
            self.energy_deficit,
            self.hydration_deficit,
            self.thermal_cold_error,
            self.thermal_heat_error,
            self.nociceptive_pain,
            self.fatigue,
            self.oxygen_stress,
            self.social_affiliation_drive,
            self.threat_arousal,
            self.surplus_margin,
        ] {
            hasher.write_f32(v);
        }
    }
}
