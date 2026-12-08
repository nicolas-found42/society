//! Masked 10-Channel Exteroceptive Perception & Ego-Centric [`PerceptualField`] (`INV-05` strict).
//!
//! Never exposes material IDs, object names, species IDs, or exact unmasked physical properties.
//! Hidden sensory channels (`6..=9`: thermal conductivity, magnetism, electrical conductivity,
//! semiconductor bandgap) start strictly at `precision = 0.0` (blind) until woken by physical events.

use crate::interoception::Interoception;
use serde::{Deserialize, Serialize};
use soc_core::{CanonicalHasher, SplitMix64};
use soc_matter::MaterialProps;

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct PerceivedChannel {
    pub value: f32,
    /// `0.0` = blind, `1.0` = lab-grade precision.
    pub precision: f32,
}

impl PerceivedChannel {
    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_f32(self.value);
        hasher.write_f32(self.precision);
    }
}

/// 10-channel masked perception vector (`INV-05` compliant: zero IDs, zero English labels).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct ObsVec {
    pub channels: [PerceivedChannel; 10],
}

impl ObsVec {
    pub const DENSITY: usize = 0;
    pub const HARDNESS: usize = 1;
    pub const BRITTLENESS: usize = 2;
    pub const TEMP: usize = 3;
    pub const OPTICAL: usize = 4;
    pub const BIO: usize = 5;
    // Hidden channels (precision starts strictly at 0.0):
    pub const THERMAL_K: usize = 6;
    pub const MAGNETIC: usize = 7;
    pub const ELECTRICAL: usize = 8;
    pub const BANDGAP: usize = 9;

    pub const CHANNEL_SPANS: [f32; 10] = [22.0, 10.0, 1.0, 3000.0, 1.0, 2.0, 500.0, 9.0, 26.0, 10.0];

    /// Normalized `[0..1]` projection respecting `precision == 0.0 => 0.0` (strict `INV-05` mask).
    pub fn normalized_masked(&self) -> [f32; 10] {
        let mut out = [0.0f32; 10];
        for ((dst, ch), &span) in out.iter_mut().zip(&self.channels).zip(&Self::CHANNEL_SPANS) {
            if ch.precision > 0.0 {
                *dst = (ch.value / span).clamp(-1.0, 1.0);
            }
        }
        out
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        for c in &self.channels {
            c.hash_into(hasher);
        }
    }
}

/// Per-agent sensory precision profile across the 6 bare + 4 hidden sensory channels.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SenseProfile {
    pub precision: [f32; 10],
}

impl Default for SenseProfile {
    fn default() -> Self {
        Self {
            precision: [0.30, 0.35, 0.30, 0.35, 0.40, 0.35, 0.0, 0.0, 0.0, 0.0],
        }
    }
}

impl SenseProfile {
    pub fn can_observe_axis(&self, axis: usize) -> bool {
        let sense = match axis {
            3 => ObsVec::THERMAL_K,
            4 => ObsVec::ELECTRICAL,
            5 => ObsVec::BANDGAP,
            _ => return true,
        };
        self.precision[sense] > 0.0
    }

    /// Wake a hidden channel (`6..=9`) when a physical event crosses the wake threshold.
    pub fn try_wake_hidden(&mut self, channel: usize, stimulus_strength: f32, threshold: f32) -> bool {
        if !(6..=9).contains(&channel) {
            return false;
        }
        if self.precision[channel] == 0.0 && stimulus_strength >= threshold {
            self.precision[channel] = 0.25;
            true
        } else {
            false
        }
    }

    /// Instruments or repeated focused orientation raise precision toward `1.0`.
    pub fn improve_precision(&mut self, channel: usize, delta: f32) {
        if channel < 10 && self.precision[channel] > 0.0 {
            self.precision[channel] = (self.precision[channel] + delta).clamp(0.0, 0.99);
        }
    }

    /// Generate a masked, noisy [`ObsVec`] for a physical part (`INV-05` compliant).
    pub fn observe(
        &self,
        props: &MaterialProps,
        temp_k: f32,
        instrument_bonus: [f32; 10],
        rng: &mut SplitMix64,
    ) -> ObsVec {
        let true_vals = [
            props.density_g_cm3,
            props.hardness_mohs,
            props.brittleness_0_1,
            temp_k,
            props.optical_clarity_0_1,
            props.bio_utility,
            props.thermal_cond_w_mk,
            props.magnetic_index_0_9,
            props.log10_elec_cond_s_m,
            props.bandgap_ev,
        ];
        let mut channels = [PerceivedChannel::default(); 10];
        for i in 0..10 {
            let eff_prec = if self.precision[i] == 0.0 {
                0.0
            } else {
                (self.precision[i] + instrument_bonus[i]).clamp(0.0, 0.99)
            };
            if eff_prec <= 0.0 {
                channels[i] = PerceivedChannel {
                    value: 0.0,
                    precision: 0.0,
                };
            } else {
                let noise_std = (1.0 - eff_prec) * ObsVec::CHANNEL_SPANS[i] * 0.12;
                let noisy = true_vals[i] + rng.next_normal_f32() * noise_std;
                channels[i] = PerceivedChannel {
                    value: noisy,
                    precision: eff_prec,
                };
            }
        }
        ObsVec { channels }
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        for p in self.precision {
            hasher.write_f32(p);
        }
    }
}

/// Ego-centric polar bearing `(azimuth_rad, distance_m)` of a sensed stimulus (zero entity IDs!).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Bearing {
    pub dir_rad: f32,
    pub dist_m: f32,
}

/// Complete ego-centric sensory snapshot passed into [`crate::AgentMind::decide_motor`] in Stage 4.
/// Strictly `INV-05` compliant: zero entity IDs, zero material IDs, zero domain goals.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PerceptualField {
    pub intero: Interoception,
    pub at_hand: ObsVec,
    pub nearest_edible: Option<Bearing>,
    pub nearest_water: Option<Bearing>,
    pub nearest_shelter: Option<Bearing>,
    pub nearest_threat: Option<Bearing>,
    pub nearest_peer: Option<Bearing>,
    pub nearest_fauna: Option<Bearing>,
    pub nearest_loose_solid: Option<Bearing>,
    pub nearest_marked: Option<Bearing>,
    pub held_count: u8,
    pub holding_edible: bool,
    pub holding_liquid: bool,
    pub dry_ground_with_plants: bool,
    pub holding_insulating_wrap: bool,
    pub holding_seed: bool,
    pub holding_hard_stylus: bool,
    pub has_uncovered_zone: bool,
    pub near_fire_ember: bool,
    pub surface_water_underfoot: bool,
    pub ambient_temp_k: f32,
    pub ambient_wind_m_s: f32,
    pub ambient_light_0_1: f32,
    /// Attenuated physical `[pitch_band, formant0..3]` received from `soc_world::AcousticPacket`.
    pub heard_acoustic: Option<[f32; 5]>,
    /// Raw 8-D visual spatial features from a nearby `SurfaceMarkGrid` (ZERO internal structs!).
    pub seen_mark_features: Option<[f32; 8]>,
}
