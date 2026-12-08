use serde::{Deserialize, Serialize};
use th_core::{CanonicalHasher, SplitMix64};
use th_materials::MaterialProps;

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct PerceivedChannel {
    pub value: f32,
    /// 0.0 = blind, 1.0 = lab-grade precision.
    pub precision: f32,
}

impl PerceivedChannel {
    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_f32(self.value);
        hasher.write_f32(self.precision);
    }
}

/// 10-channel masked perception vector (mind_spec.md).
/// Never holds a material ID or exact unmasked property.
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
    // Hidden channels (precision starts at 0.0):
    pub const THERMAL_K: usize = 6;
    pub const MAGNETIC: usize = 7;
    pub const ELECTRICAL: usize = 8;
    pub const BANDGAP: usize = 9;

    /// Observable normalized ranges for each of the 10 channels (used for >70% span inactivation).
    pub const CHANNEL_SPANS: [f32; 10] = [22.0, 10.0, 1.0, 3000.0, 1.0, 2.0, 500.0, 9.0, 26.0, 10.0];

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        for c in &self.channels {
            c.hash_into(hasher);
        }
    }
}

/// Per-agent sensory precision profile across the 10 channels.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SenseProfile {
    pub precision: [f32; 10],
}

impl Default for SenseProfile {
    fn default() -> Self {
        Self {
            // 6 bare senses start low-to-medium; 4 hidden channels start strictly at 0.0 (blind).
            precision: [0.30, 0.35, 0.30, 0.35, 0.40, 0.35, 0.0, 0.0, 0.0, 0.0],
        }
    }
}

impl SenseProfile {
    /// Whether the person has the sense required to observe a control axis.
    pub fn can_observe_axis(&self, axis: usize) -> bool {
        let sense = match axis {
            3 => ObsVec::THERMAL_K,
            4 => ObsVec::ELECTRICAL,
            5 => ObsVec::BANDGAP,
            _ => return true,
        };
        self.precision[sense] > 0.0
    }

    /// Wake a hidden channel (6..=9) when a physical event crosses the wake threshold.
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

    /// Instruments in the person's workspace raise precision toward 1.0.
    pub fn improve_precision(&mut self, channel: usize, delta: f32) {
        if channel < 10 && self.precision[channel] > 0.0 {
            self.precision[channel] = (self.precision[channel] + delta).clamp(0.0, 0.99);
        }
    }

    /// Generate a masked, noisy ObsVec for a physical part (INV-05 compliant).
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
