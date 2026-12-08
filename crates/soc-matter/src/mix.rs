use crate::table::MaterialTable;
use serde::{Deserialize, Serialize};
use soc_core::CanonicalHasher;

/// The 13 continuous physical properties of a material or blend (PRD 4.1).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct MaterialProps {
    pub density_g_cm3: f32,
    pub hardness_mohs: f32,
    pub brittleness_0_1: f32,
    pub tensile_mpa: f32,
    pub thermal_ceiling_k: f32,
    pub combustion_mj_kg: f32,
    pub thermal_cond_w_mk: f32,
    pub log10_elec_cond_s_m: f32,
    pub bandgap_ev: f32,
    pub optical_clarity_0_1: f32,
    pub magnetic_index_0_9: f32,
    pub rx_polarity: f32,
    pub bio_utility: f32,
}

impl MaterialProps {
    pub fn is_valid(&self) -> bool {
        self.density_g_cm3.is_finite()
            && self.density_g_cm3 > 0.0
            && self.hardness_mohs.is_finite()
            && (0.0..=10.0).contains(&self.hardness_mohs)
            && self.brittleness_0_1.is_finite()
            && (0.0..=1.0).contains(&self.brittleness_0_1)
            && self.tensile_mpa.is_finite()
            && self.tensile_mpa >= 0.0
            && self.thermal_ceiling_k.is_finite()
            && self.thermal_ceiling_k >= 2.7
            && self.combustion_mj_kg.is_finite()
            && self.combustion_mj_kg >= 0.0
            && self.thermal_cond_w_mk.is_finite()
            && self.thermal_cond_w_mk > 0.0
            && self.log10_elec_cond_s_m.is_finite()
            && self.bandgap_ev.is_finite()
            && (0.0..=12.0).contains(&self.bandgap_ev)
            && self.optical_clarity_0_1.is_finite()
            && (0.0..=1.0).contains(&self.optical_clarity_0_1)
            && self.magnetic_index_0_9.is_finite()
            && (0.0..=9.0).contains(&self.magnetic_index_0_9)
            && self.rx_polarity.is_finite()
            && (-1.0..=1.0).contains(&self.rx_polarity)
            && self.bio_utility.is_finite()
            && (-1.0..=1.0).contains(&self.bio_utility)
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_f32(self.density_g_cm3);
        hasher.write_f32(self.hardness_mohs);
        hasher.write_f32(self.brittleness_0_1);
        hasher.write_f32(self.tensile_mpa);
        hasher.write_f32(self.thermal_ceiling_k);
        hasher.write_f32(self.combustion_mj_kg);
        hasher.write_f32(self.thermal_cond_w_mk);
        hasher.write_f32(self.log10_elec_cond_s_m);
        hasher.write_f32(self.bandgap_ev);
        hasher.write_f32(self.optical_clarity_0_1);
        hasher.write_f32(self.magnetic_index_0_9);
        hasher.write_f32(self.rx_polarity);
        hasher.write_f32(self.bio_utility);
    }
}

/// Up to 4 blended materials from the 200-material basis (objects_and_language_spec.md).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MaterialMix {
    pub mat_ids: [u16; 4],
    pub mass_fracs: [f32; 4],
}

impl MaterialMix {
    pub const fn pure(mat_id: u16) -> Self {
        Self {
            mat_ids: [mat_id, 0, 0, 0],
            mass_fracs: [1.0, 0.0, 0.0, 0.0],
        }
    }

    pub fn binary(mat_a: u16, frac_a: f32, mat_b: u16) -> Self {
        let a = frac_a.clamp(0.0, 1.0);
        let b = 1.0 - a;
        let mut mix = Self {
            mat_ids: [mat_a, mat_b, 0, 0],
            mass_fracs: [a, b, 0.0, 0.0],
        };
        mix.normalize();
        mix
    }

    pub fn normalize(&mut self) {
        // Merge duplicate material IDs and sort descending by mass fraction (canonical layout).
        for i in 0..4 {
            if self.mass_fracs[i] <= 1e-6 || self.mat_ids[i] == 0 {
                self.mat_ids[i] = 0;
                self.mass_fracs[i] = 0.0;
            }
        }
        for i in 0..4 {
            if self.mat_ids[i] == 0 {
                continue;
            }
            for j in (i + 1)..4 {
                if self.mat_ids[j] == self.mat_ids[i] {
                    self.mass_fracs[i] += self.mass_fracs[j];
                    self.mat_ids[j] = 0;
                    self.mass_fracs[j] = 0.0;
                }
            }
        }
        let sum: f32 = self.mass_fracs.iter().sum();
        if sum > 0.0 {
            for f in &mut self.mass_fracs {
                *f /= sum;
            }
        }
        // Canonical sort by mat_id ascending for non-zero slots so identical mixes hash identically.
        let mut pairs: [(u16, f32); 4] = [
            (self.mat_ids[0], self.mass_fracs[0]),
            (self.mat_ids[1], self.mass_fracs[1]),
            (self.mat_ids[2], self.mass_fracs[2]),
            (self.mat_ids[3], self.mass_fracs[3]),
        ];
        pairs.sort_by(|a, b| match (a.0 == 0, b.0 == 0) {
            (true, false) => std::cmp::Ordering::Greater,
            (false, true) => std::cmp::Ordering::Less,
            _ => a.0.cmp(&b.0),
        });
        for (i, &(mat_id, frac)) in pairs.iter().enumerate() {
            self.mat_ids[i] = mat_id;
            self.mass_fracs[i] = frac;
        }
    }

    /// INV-03: blend fractions sum to 1.0 within 0.00001 and all fractions are non-negative finite.
    pub fn is_valid(&self) -> bool {
        let mut sum = 0.0f32;
        for i in 0..4 {
            let f = self.mass_fracs[i];
            if !f.is_finite() || f < 0.0 {
                return false;
            }
            if f > 0.0 && (self.mat_ids[i] == 0 || self.mat_ids[i] > 200) {
                return false;
            }
            sum += f;
        }
        (sum - 1.0).abs() <= 1e-5
    }

    /// Highest single-material fraction in this blend (used for telemetry `max_solid_purity`).
    pub fn max_purity(&self) -> f32 {
        self.mass_fracs
            .iter()
            .copied()
            .fold(0.0f32, f32::max)
    }

    /// Primary material ID (largest mass fraction).
    pub fn primary_id(&self) -> u16 {
        let mut best_idx = 0;
        let mut best_f = -1.0f32;
        for i in 0..4 {
            if self.mat_ids[i] != 0 && self.mass_fracs[i] > best_f {
                best_f = self.mass_fracs[i];
                best_idx = i;
            }
        }
        self.mat_ids[best_idx]
    }

    /// Compute effective 13 physical properties of this blend from the 200-material table.
    pub fn effective_props(&self, table: &MaterialTable) -> MaterialProps {
        let mut inv_rho = 0.0f32;
        let mut hardness = 0.0f32;
        let mut brittleness = 0.0f32;
        let mut tensile = 0.0f32;
        let mut thermal_ceiling = 0.0f32;
        let mut combustion = 0.0f32;
        let mut thermal_cond = 0.0f32;
        let mut log_elec = 0.0f32;
        let mut bandgap = 0.0f32;
        let mut clarity = 0.0f32;
        let mut magnetic = 0.0f32;
        let mut rx = 0.0f32;
        let mut bio = 0.0f32;

        for i in 0..4 {
            let f = self.mass_fracs[i];
            if f <= 0.0 || self.mat_ids[i] == 0 {
                continue;
            }
            let p = &table.get(self.mat_ids[i]).props;
            inv_rho += f / p.density_g_cm3;
            hardness += f * p.hardness_mohs;
            brittleness += f * p.brittleness_0_1;
            tensile += f * p.tensile_mpa;
            thermal_ceiling += f * p.thermal_ceiling_k;
            combustion += f * p.combustion_mj_kg;
            thermal_cond += f * p.thermal_cond_w_mk;
            log_elec += f * p.log10_elec_cond_s_m;
            bandgap += f * p.bandgap_ev;
            clarity += f * p.optical_clarity_0_1;
            magnetic += f * p.magnetic_index_0_9;
            rx += f * p.rx_polarity;
            bio += f * p.bio_utility;
        }

        let density = if inv_rho > 0.0 { 1.0 / inv_rho } else { 1.0 };

        MaterialProps {
            density_g_cm3: density,
            hardness_mohs: hardness.clamp(0.0, 10.0),
            brittleness_0_1: brittleness.clamp(0.0, 1.0),
            tensile_mpa: tensile.max(0.0),
            thermal_ceiling_k: thermal_ceiling.max(2.7),
            combustion_mj_kg: combustion.max(0.0),
            thermal_cond_w_mk: thermal_cond.max(0.001),
            log10_elec_cond_s_m: log_elec,
            bandgap_ev: bandgap.clamp(0.0, 12.0),
            optical_clarity_0_1: clarity.clamp(0.0, 1.0),
            magnetic_index_0_9: magnetic.clamp(0.0, 9.0),
            rx_polarity: rx.clamp(-1.0, 1.0),
            bio_utility: bio.clamp(-1.0, 1.0),
        }
    }

    /// Quantized physical mix hash for telemetry `unique_mix_hashes_created`.
    pub fn physical_hash(&self) -> u64 {
        let mut h = CanonicalHasher::new();
        for i in 0..4 {
            h.write_u16(self.mat_ids[i]);
            let q = (self.mass_fracs[i] * 100.0).round() as u16;
            h.write_u16(q);
        }
        let bytes = h.finalize();
        u64::from_le_bytes(bytes[0..8].try_into().unwrap_or([0; 8]))
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        for i in 0..4 {
            hasher.write_u16(self.mat_ids[i]);
            hasher.write_f32(self.mass_fracs[i]);
        }
    }
}
