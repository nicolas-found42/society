//! Internal-only solver memoization over unchanged linear/digital sub-islands (Issue #52 Phase 2).
//!
//! Stores strictly numerical transfer coefficients / truth tables memoized by the Port-Hamiltonian
//! and MNA solvers for steady sub-islands, with **zero** leaked tech-tier names or `functional_tag`
//! strings. Invalidated immediately on any thermal (`> 15 K`), fatigue (`> 0.05`), or topological
//! disturbance.

use serde::{Deserialize, Serialize};
use soc_core::CanonicalHasher;

/// Pure numerical response memoization format for a steady physical sub-island.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SolverMemoKind {
    /// Linearized analog effort-flow response (`y = clamp(x, 0, max_in) * gain + offset`).
    LinearTransfer {
        gain: f32,
        offset: f32,
        max_input: f32,
        dissipation_per_step: f32,
    },
    /// Quantized 4-bit switching response of a steady nonlinear semiconductor network.
    SwitchingMap {
        table: [u8; 16],
        cutoff_freq_hz: f64,
    },
    /// Radiative EM coupling response between a steady transmitter/receiver geometry.
    RadiativeLink {
        signal_db: f32,
        noise_floor_db: f32,
        delay_s: f32,
        capacity_bps: f64,
        range_m: f32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CacheStatus {
    Uncached,
    Active,
    Invalidated,
}

/// Internal solver memoization state attached to a steady `AssemblyInstance` sub-island.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BehaviorCache {
    pub kind: SolverMemoKind,
    pub status: CacheStatus,
    pub stable_steps: u32,
    pub baseline_temp_k: f32,
    pub baseline_fatigue: f32,
    pub baseline_part_count: u16,
    pub baseline_joint_count: u16,
}

impl BehaviorCache {
    pub const STABLE_OBSERVATIONS: u32 = 10;

    pub fn new(
        kind: SolverMemoKind,
        baseline_temp_k: f32,
        baseline_fatigue: f32,
        baseline_part_count: u16,
        baseline_joint_count: u16,
    ) -> Self {
        Self {
            kind,
            status: CacheStatus::Active,
            stable_steps: Self::STABLE_OBSERVATIONS,
            baseline_temp_k,
            baseline_fatigue,
            baseline_part_count,
            baseline_joint_count,
        }
    }

    pub fn observe_stable_behavior(&mut self) {
        self.stable_steps = self.stable_steps.saturating_add(1);
        if self.status == CacheStatus::Uncached && self.stable_steps >= Self::STABLE_OBSERVATIONS {
            self.status = CacheStatus::Active;
        }
    }

    /// Invalidate immediately on any thermal, fatigue, or topological disturbance.
    pub fn check_valid(
        &mut self,
        current_temp_k: f32,
        current_fatigue: f32,
        current_part_count: u16,
        current_joint_count: u16,
    ) -> bool {
        let disturbed = (current_temp_k - self.baseline_temp_k).abs() > 15.0
            || (current_fatigue - self.baseline_fatigue).abs() > 0.05
            || current_part_count != self.baseline_part_count
            || current_joint_count != self.baseline_joint_count;
        if disturbed {
            self.status = CacheStatus::Invalidated;
            false
        } else {
            self.status != CacheStatus::Invalidated
        }
    }

    pub fn eval_linear(&self, input: f32) -> Option<f32> {
        if self.status != CacheStatus::Active {
            return None;
        }
        match self.kind {
            SolverMemoKind::LinearTransfer {
                gain,
                offset,
                max_input,
                ..
            } => Some(input.clamp(0.0, max_input) * gain + offset),
            _ => None,
        }
    }

    pub fn eval_switching(&self, input_bits: u8) -> Option<u8> {
        if self.status != CacheStatus::Active {
            return None;
        }
        match self.kind {
            SolverMemoKind::SwitchingMap { table, .. } => Some(table[(input_bits & 0x0F) as usize]),
            _ => None,
        }
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u8(self.status as u8);
        hasher.write_u32(self.stable_steps);
        hasher.write_f32(self.baseline_temp_k);
        hasher.write_f32(self.baseline_fatigue);
        hasher.write_u16(self.baseline_part_count);
        hasher.write_u16(self.baseline_joint_count);
        match &self.kind {
            SolverMemoKind::LinearTransfer {
                gain,
                offset,
                max_input,
                dissipation_per_step,
            } => {
                hasher.write_u8(1);
                hasher.write_f32(*gain);
                hasher.write_f32(*offset);
                hasher.write_f32(*max_input);
                hasher.write_f32(*dissipation_per_step);
            }
            SolverMemoKind::SwitchingMap {
                table,
                cutoff_freq_hz,
            } => {
                hasher.write_u8(2);
                hasher.write_bytes(table);
                hasher.write_f64(*cutoff_freq_hz);
            }
            SolverMemoKind::RadiativeLink {
                signal_db,
                noise_floor_db,
                delay_s,
                capacity_bps,
                range_m,
            } => {
                hasher.write_u8(3);
                hasher.write_f32(*signal_db);
                hasher.write_f32(*noise_floor_db);
                hasher.write_f32(*delay_s);
                hasher.write_f64(*capacity_bps);
                hasher.write_f32(*range_m);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn solver_memo_matches_and_invalidates_on_disturbance() {
        let mut lut = [0u8; 16];
        for (i, slot) in lut.iter_mut().enumerate() {
            *slot = (!(i as u8)) & 0x0F;
        }
        let mut cache = BehaviorCache::new(
            SolverMemoKind::SwitchingMap {
                table: lut,
                cutoff_freq_hz: 1000.0,
            },
            295.0,
            0.0,
            3,
            2,
        );
        for inp in 0..16u8 {
            assert_eq!(cache.eval_switching(inp), Some((!inp) & 0x0F));
        }
        assert!(cache.check_valid(300.0, 0.01, 3, 2));
        assert!(!cache.check_valid(340.0, 0.01, 3, 2));
        assert_eq!(cache.status, CacheStatus::Invalidated);
        assert_eq!(cache.eval_switching(0), None);
    }
}
