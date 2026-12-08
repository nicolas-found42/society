use serde::{Deserialize, Serialize};
use soc_core::CanonicalHasher;

/// Three cache formats from PRD 5.3 Subsystem G & objects_and_language_spec.md.
/// These are formats, never named tech tiers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum BehaviorCacheKind {
    /// Continuous map for analog machines (waterwheel torque, dynamo voltage).
    ContinuousMap {
        gain: f32,
        offset: f32,
        max_input: f32,
        wear_per_step: f32,
    },
    /// Lookup table for circuits with clear on/off states.
    LookupTable {
        /// Maps quantized input bitmask (0..16) -> output bitmask.
        table: [u8; 16],
        switching_freq_hz: f64,
    },
    /// Channel model for signal links over wire, radio, or fiber.
    ChannelModel {
        signal_strength_db: f32,
        noise_floor_db: f32,
        delay_s: f32,
        throughput_bps: f64,
        range_m: f32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CacheStatus {
    Uncached,
    Active,
    Invalidated,
}

/// Cached input-to-output behavior for a stable assembly (Subsystem G).
/// Dropped immediately if temperature, fatigue, or physical contact disturbs any part.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BehaviorCache {
    /// Functional observer label, e.g. "voltage-controlled switch 14" — never a human invention name.
    pub functional_tag: String,
    pub kind: BehaviorCacheKind,
    pub status: CacheStatus,
    pub stable_steps: u32,
    pub baseline_temp_k: f32,
    pub baseline_fatigue: f32,
    pub baseline_part_count: u16,
}

impl BehaviorCache {
    pub const STABLE_OBSERVATIONS: u32 = 10;
    pub fn new(
        functional_tag: String,
        kind: BehaviorCacheKind,
        baseline_temp_k: f32,
        baseline_fatigue: f32,
        baseline_part_count: u16,
    ) -> Self {
        Self {
            functional_tag,
            kind,
            status: CacheStatus::Active,
            stable_steps: Self::STABLE_OBSERVATIONS,
            baseline_temp_k,
            baseline_fatigue,
            baseline_part_count,
        }
    }

    pub fn observe_stable_behavior(&mut self) {
        self.stable_steps = self.stable_steps.saturating_add(1);
        if self.status == CacheStatus::Uncached && self.stable_steps >= Self::STABLE_OBSERVATIONS {
            self.status = CacheStatus::Active;
        }
    }

    /// Check whether disturbance invalidates the cache (PRD 5.3 Subsystem G).
    pub fn check_valid(
        &mut self,
        current_temp_k: f32,
        current_fatigue: f32,
        current_part_count: u16,
    ) -> bool {
        let disturbed = (current_temp_k - self.baseline_temp_k).abs() > 15.0
            || (current_fatigue - self.baseline_fatigue).abs() > 0.05
            || current_part_count != self.baseline_part_count;
        if disturbed {
            self.status = CacheStatus::Invalidated;
            false
        } else {
            self.status != CacheStatus::Invalidated
        }
    }

    /// Evaluate cached output for a scalar analog input.
    pub fn eval_continuous(&self, input: f32) -> Option<f32> {
        if self.status != CacheStatus::Active {
            return None;
        }
        match self.kind {
            BehaviorCacheKind::ContinuousMap {
                gain,
                offset,
                max_input,
                ..
            } => Some(input.clamp(0.0, max_input) * gain + offset),
            _ => None,
        }
    }

    /// Evaluate cached output for a 4-bit digital input state.
    pub fn eval_lut(&self, input_bits: u8) -> Option<u8> {
        if self.status != CacheStatus::Active {
            return None;
        }
        match self.kind {
            BehaviorCacheKind::LookupTable { table, .. } => Some(table[(input_bits & 0x0F) as usize]),
            _ => None,
        }
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u8(self.status as u8);
        hasher.write_u32(self.stable_steps);
        hasher.write_f32(self.baseline_temp_k);
        hasher.write_f32(self.baseline_fatigue);
        hasher.write_u16(self.baseline_part_count);
        match &self.kind {
            BehaviorCacheKind::ContinuousMap {
                gain,
                offset,
                max_input,
                wear_per_step,
            } => {
                hasher.write_u8(1);
                hasher.write_f32(*gain);
                hasher.write_f32(*offset);
                hasher.write_f32(*max_input);
                hasher.write_f32(*wear_per_step);
            }
            BehaviorCacheKind::LookupTable {
                table,
                switching_freq_hz,
            } => {
                hasher.write_u8(2);
                hasher.write_bytes(table);
                hasher.write_f64(*switching_freq_hz);
            }
            BehaviorCacheKind::ChannelModel {
                signal_strength_db,
                noise_floor_db,
                delay_s,
                throughput_bps,
                range_m,
            } => {
                hasher.write_u8(3);
                hasher.write_f32(*signal_strength_db);
                hasher.write_f32(*noise_floor_db);
                hasher.write_f32(*delay_s);
                hasher.write_f64(*throughput_bps);
                hasher.write_f32(*range_m);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn behavior_cache_matches_uncached_and_invalidates_on_disturbance() {
        let mut lut = [0u8; 16];
        for (i, slot) in lut.iter_mut().enumerate() {
            *slot = (!(i as u8)) & 0x0F;
        }
        let mut cache = BehaviorCache::new(
            "voltage-controlled switch 1".into(),
            BehaviorCacheKind::LookupTable {
                table: lut,
                switching_freq_hz: 1000.0,
            },
            295.0,
            0.0,
            3,
        );
        for inp in 0..16u8 {
            assert_eq!(cache.eval_lut(inp), Some((!inp) & 0x0F));
        }
        assert!(cache.check_valid(300.0, 0.01, 3));
        // Thermal disturbance invalidates the cache immediately (PRD 5.3 Subsystem G).
        assert!(!cache.check_valid(340.0, 0.01, 3));
        assert_eq!(cache.status, CacheStatus::Invalidated);
        assert_eq!(cache.eval_lut(0), None);
    }
}
