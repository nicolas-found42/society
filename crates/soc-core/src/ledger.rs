//! Exact conservation ledgers (INV-01 / INV-02) with `i128` fixed-point microgram & microjoule
//! delta accounting.
//!
//! ## Exact `i128` Fixed-Point Units
//! - Mass: `1 kg = 1_000_000_000 µg` (`i128` range `±1.7 × 10^29 kg`, exceeding planetary mass).
//! - Energy: `1 J = 1_000_000 µJ` (`i128` range `±1.7 × 10^32 J`, eliminating `i64` planetary energy overflow).
//!
//! Every transfer, reaction, and boundary exchange commits balanced signed deltas (`sum == 0` for
//! internal reactions/transfers) via `O(1)` per-thread / per-island [`DeltaAccumulator`]s reduced
//! deterministically at stage commit — eliminating per-minute full-world scans while maintaining
//! exact full-inventory cross-checks on save/load, determinism audits, and deep verification sweeps.

use crate::CanonicalHasher;
use serde::{Deserialize, Serialize};

/// Material IDs run 1..=200 (and elemental pools in Phase 2); index 0 is unused.
pub const MATERIAL_SLOTS: usize = 201;

/// Fixed-point micrograms per kilogram (`10^9 µg/kg`).
pub const UG_PER_KG: i128 = 1_000_000_000;
/// Fixed-point microjoules per joule (`10^6 µJ/J`).
pub const UJ_PER_J: i128 = 1_000_000;

#[inline(always)]
pub fn kg_to_ug(kg: f64) -> i128 {
    if !kg.is_finite() {
        return 0;
    }
    let scaled = (kg * (UG_PER_KG as f64)).round();
    if scaled.abs() < 4.5e18 {
        i128::from(scaled as i64)
    } else {
        scaled as i128
    }
}

#[inline(always)]
pub fn ug_to_kg(ug: i128) -> f64 {
    (ug as f64) / (UG_PER_KG as f64)
}

#[inline(always)]
pub fn j_to_uj(j: f64) -> i128 {
    if !j.is_finite() {
        return 0;
    }
    let scaled = (j * (UJ_PER_J as f64)).round();
    if scaled.abs() < 4.5e18 {
        i128::from(scaled as i64)
    } else {
        scaled as i128
    }
}

#[inline]
pub fn uj_to_j(uj: i128) -> f64 {
    (uj as f64) / (UJ_PER_J as f64)
}

/// Per-material mass totals in kilograms.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Inventory {
    pub kg: Vec<f64>,
}

impl Default for Inventory {
    fn default() -> Self {
        Self {
            kg: vec![0.0; MATERIAL_SLOTS],
        }
    }
}

impl Inventory {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub fn add(&mut self, mat_id: u16, kg: f64) {
        let i = usize::from(mat_id);
        if i < MATERIAL_SLOTS {
            self.kg[i] += kg;
        }
    }

    pub fn total_kg(&self) -> f64 {
        self.kg.iter().sum()
    }

    pub fn total_ug(&self) -> i128 {
        self.kg.iter().map(|&k| kg_to_ug(k)).sum()
    }
}

/// One reaction term: material ID and signed mass change (negative = consumed).
pub type ReactionTerm = (u16, f64);

/// Per-thread or per-island `O(1)` delta accumulator reduced deterministically at stage commit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeltaAccumulator {
    pub boundary_mass_ug: Vec<(u16, i128)>,
    pub reacted_mass_ug: Vec<(u16, i128)>,
    pub internal_mass_imbalance_ug: i128,
    pub solar_in_uj: i128,
    pub radiation_out_uj: i128,
    pub boundary_energy_uj: i128,
    pub internal_energy_imbalance_uj: i128,
    pub reaction_count: u64,
}

impl DeltaAccumulator {
    pub fn clear(&mut self) {
        self.boundary_mass_ug.clear();
        self.reacted_mass_ug.clear();
        self.internal_mass_imbalance_ug = 0;
        self.solar_in_uj = 0;
        self.radiation_out_uj = 0;
        self.boundary_energy_uj = 0;
        self.internal_energy_imbalance_uj = 0;
        self.reaction_count = 0;
    }

    /// Commit a balanced internal mass transfer (`from_ug + to_ug` must equal 0).
    #[inline]
    pub fn book_internal_mass_transfer(&mut self, from_delta_ug: i128, to_delta_ug: i128) {
        self.internal_mass_imbalance_ug += from_delta_ug + to_delta_ug;
    }

    /// Commit a balanced internal energy transfer (`from_uj + to_uj` must equal 0).
    #[inline]
    pub fn book_internal_energy_transfer(&mut self, from_delta_uj: i128, to_delta_uj: i128) {
        self.internal_energy_imbalance_uj += from_delta_uj + to_delta_uj;
    }

    #[inline]
    pub fn book_boundary_mass_ug(&mut self, mat_id: u16, delta_ug: i128) {
        if delta_ug != 0 {
            self.boundary_mass_ug.push((mat_id, delta_ug));
        }
    }

    /// Book an exact `i128` microgram reaction; forces the last term to `-sum(head)` so total delta is 0.
    pub fn book_reaction_ug(&mut self, terms: &mut [(u16, i128)]) {
        let n = terms.len();
        if n == 0 {
            return;
        }
        let head: i128 = terms[..n - 1].iter().map(|t| t.1).sum();
        terms[n - 1].1 = -head;
        for &(id, dm) in terms.iter() {
            if dm != 0 {
                self.reacted_mass_ug.push((id, dm));
            }
        }
        self.reaction_count += 1;
    }

    /// Merge another accumulator into `self` in deterministic order.
    pub fn merge_from(&mut self, other: &Self) {
        self.boundary_mass_ug.extend_from_slice(&other.boundary_mass_ug);
        self.reacted_mass_ug.extend_from_slice(&other.reacted_mass_ug);
        self.internal_mass_imbalance_ug += other.internal_mass_imbalance_ug;
        self.solar_in_uj += other.solar_in_uj;
        self.radiation_out_uj += other.radiation_out_uj;
        self.boundary_energy_uj += other.boundary_energy_uj;
        self.internal_energy_imbalance_uj += other.internal_energy_imbalance_uj;
        self.reaction_count += other.reaction_count;
    }
}

/// Authoritative `i128` microgram mass ledger (`INV-01`) with `O(1)` delta tracking and exact
/// full-inventory verification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MassLedger {
    pub start_kg: Vec<f64>,
    pub boundary_kg: Vec<f64>,
    pub reacted_kg: Vec<f64>,
    /// Exact integer microgram ledger (`1 kg = 10^9 µg`).
    #[serde(default)]
    pub start_ug: Vec<i128>,
    #[serde(default)]
    pub boundary_ug: Vec<i128>,
    #[serde(default)]
    pub reacted_ug: Vec<i128>,
    /// Running sum of any unbooked internal delta mismatch (`0` in every conserving step).
    #[serde(default)]
    pub internal_imbalance_ug: i128,
    /// Running count of reactions booked (diagnostic only).
    pub reaction_count: u64,
}

impl Default for MassLedger {
    fn default() -> Self {
        Self {
            start_kg: vec![0.0; MATERIAL_SLOTS],
            boundary_kg: vec![0.0; MATERIAL_SLOTS],
            reacted_kg: vec![0.0; MATERIAL_SLOTS],
            start_ug: vec![0; MATERIAL_SLOTS],
            boundary_ug: vec![0; MATERIAL_SLOTS],
            reacted_ug: vec![0; MATERIAL_SLOTS],
            internal_imbalance_ug: 0,
            reaction_count: 0,
        }
    }
}

/// Result of a failed per-material conservation check.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MassDrift {
    pub mat_id: u16,
    pub drift_kg: f64,
}

impl MassLedger {
    pub fn from_start(inv: &Inventory) -> Self {
        let start_ug: Vec<i128> = inv.kg.iter().map(|&k| kg_to_ug(k)).collect();
        Self {
            start_kg: inv.kg.clone(),
            start_ug,
            ..Default::default()
        }
    }

    #[inline]
    fn ensure_ug_len(&mut self) {
        if self.start_ug.len() != MATERIAL_SLOTS {
            self.start_ug = self.start_kg.iter().map(|&k| kg_to_ug(k)).collect();
            self.boundary_ug = self.boundary_kg.iter().map(|&k| kg_to_ug(k)).collect();
            self.reacted_ug = self.reacted_kg.iter().map(|&k| kg_to_ug(k)).collect();
        }
    }

    /// Book mass crossing the region boundary (positive = entering).
    #[inline]
    pub fn boundary(&mut self, mat_id: u16, kg: f64) {
        let i = usize::from(mat_id);
        if i < MATERIAL_SLOTS {
            self.ensure_ug_len();
            self.boundary_kg[i] += kg;
            self.boundary_ug[i] += kg_to_ug(kg);
        }
    }

    /// Book a reaction. All terms except the last are taken as given; the last term is replaced by
    /// the exact remainder so the reaction conserves total mass both in `f64` and `i128` micrograms.
    pub fn react(&mut self, terms: &mut [ReactionTerm]) {
        let n = terms.len();
        if n == 0 {
            return;
        }
        self.ensure_ug_len();
        let head: f64 = terms[..n - 1].iter().map(|t| t.1).sum();
        terms[n - 1].1 = -head;

        let mut head_ug = 0i128;
        for (idx, &(id, dm)) in terms.iter().enumerate() {
            let i = usize::from(id);
            let dm_ug = if idx + 1 < n {
                let u = kg_to_ug(dm);
                head_ug += u;
                u
            } else {
                -head_ug
            };
            if i < MATERIAL_SLOTS {
                self.reacted_kg[i] += dm;
                self.reacted_ug[i] += dm_ug;
            }
        }
        self.reaction_count += 1;
    }

    /// Apply a deterministic `DeltaAccumulator` into the exact `i128` microgram ledger in `O(|deltas|)`.
    pub fn commit_deltas(&mut self, acc: &DeltaAccumulator) {
        self.ensure_ug_len();
        for &(id, dm_ug) in &acc.boundary_mass_ug {
            let i = usize::from(id);
            if i < MATERIAL_SLOTS {
                self.boundary_ug[i] += dm_ug;
                self.boundary_kg[i] += ug_to_kg(dm_ug);
            }
        }
        for &(id, dm_ug) in &acc.reacted_mass_ug {
            let i = usize::from(id);
            if i < MATERIAL_SLOTS {
                self.reacted_ug[i] += dm_ug;
                self.reacted_kg[i] += ug_to_kg(dm_ug);
            }
        }
        self.internal_imbalance_ug += acc.internal_mass_imbalance_ug;
        self.reaction_count += acc.reaction_count;
    }

    /// `O(1)` runtime check on the exact `i128` delta ledger: confirms total reacted delta is 0 µg
    /// and internal transfer imbalance is 0 µg.
    #[inline]
    pub fn delta_drift_ug(&self) -> i128 {
        let reacted_sum: i128 = self.reacted_ug.iter().sum();
        reacted_sum + self.internal_imbalance_ug
    }

    /// Worst per-material drift, if any exceeds `tol_kg`.
    pub fn check(&self, now: &Inventory, tol_kg: f64) -> Option<MassDrift> {
        let mut worst: Option<MassDrift> = None;
        for i in 1..MATERIAL_SLOTS {
            let expect = self.start_kg[i] + self.boundary_kg[i] + self.reacted_kg[i];
            let drift = now.kg[i] - expect;
            if !drift.is_finite() {
                return Some(MassDrift { mat_id: i as u16, drift_kg: drift });
            }
            let scale_tol = tol_kg.max(expect.abs() * 1e-12);
            if drift.abs() > scale_tol && worst.is_none_or(|w| drift.abs() > w.drift_kg.abs()) {
                worst = Some(MassDrift {
                    mat_id: i as u16,
                    drift_kg: drift,
                });
            }
        }
        worst
    }

    /// Net mass created or destroyed by all reactions (must be ~0; exact 0 in `i128` micrograms).
    pub fn reaction_net_kg(&self) -> f64 {
        self.reacted_kg.iter().sum()
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        for masses in [&self.start_kg, &self.boundary_kg, &self.reacted_kg] {
            h.write_u64(masses.len() as u64);
            for &mass in masses {
                h.write_f64(mass);
            }
        }
        h.write_u64(self.reaction_count);
        for bytes in self.internal_imbalance_ug.to_le_bytes() {
            h.write_u8(bytes);
        }
    }
}

/// Authoritative world energy ledger (`INV-02`) combining `f64` compatibility with exact `i128`
/// microjoule (`1 J = 10^6 µJ`) delta accounting immune to `i64` planetary overflow.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct EnergyLedger {
    pub start_j: f64,
    pub solar_in_j: f64,
    /// Net longwave radiation lost to space (may be negative at night under back-radiation).
    pub radiation_out_j: f64,
    /// Energy carried in (+) or out (-) with boundary mass, e.g. latent heat of imported vapour.
    pub boundary_j: f64,
    /// Exact integer microjoule start & boundary/flux ledgers (`±1.7 × 10^32 J`).
    #[serde(default)]
    pub start_uj: i128,
    #[serde(default)]
    pub solar_in_uj: i128,
    #[serde(default)]
    pub radiation_out_uj: i128,
    #[serde(default)]
    pub boundary_uj: i128,
    #[serde(default)]
    pub internal_imbalance_uj: i128,
}

impl EnergyLedger {
    pub fn from_start_j(start_j: f64) -> Self {
        Self {
            start_j,
            start_uj: j_to_uj(start_j),
            ..Default::default()
        }
    }

    #[inline]
    pub fn add_flux(&mut self, solar_in_j: f64, radiation_out_j: f64, boundary_j: f64) {
        self.solar_in_j += solar_in_j;
        self.radiation_out_j += radiation_out_j;
        self.boundary_j += boundary_j;
        self.solar_in_uj += j_to_uj(solar_in_j);
        self.radiation_out_uj += j_to_uj(radiation_out_j);
        self.boundary_uj += j_to_uj(boundary_j);
    }

    #[inline]
    pub fn add_boundary_j(&mut self, delta_j: f64) {
        self.boundary_j += delta_j;
        self.boundary_uj += j_to_uj(delta_j);
    }

    #[inline]
    pub fn commit_deltas(&mut self, acc: &DeltaAccumulator) {
        self.solar_in_uj += acc.solar_in_uj;
        self.radiation_out_uj += acc.radiation_out_uj;
        self.boundary_uj += acc.boundary_energy_uj;
        self.internal_imbalance_uj += acc.internal_energy_imbalance_uj;
        self.solar_in_j += uj_to_j(acc.solar_in_uj);
        self.radiation_out_j += uj_to_j(acc.radiation_out_uj);
        self.boundary_j += uj_to_j(acc.boundary_energy_uj);
    }

    #[inline]
    pub fn expected_j(&self) -> f64 {
        self.start_j + self.solar_in_j - self.radiation_out_j + self.boundary_j
    }

    #[inline]
    pub fn expected_uj(&self) -> i128 {
        self.start_uj + self.solar_in_uj - self.radiation_out_uj + self.boundary_uj
    }

    #[inline]
    pub fn drift_j(&self, stored_now_j: f64) -> f64 {
        stored_now_j - self.expected_j()
    }

    #[inline]
    pub fn delta_drift_uj(&self) -> i128 {
        self.internal_imbalance_uj
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        h.write_f64(self.start_j);
        h.write_f64(self.solar_in_j);
        h.write_f64(self.radiation_out_j);
        h.write_f64(self.boundary_j);
        for b in self.internal_imbalance_uj.to_le_bytes() {
            h.write_u8(b);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reaction_last_term_is_exact_remainder() {
        let mut inv = Inventory::default();
        inv.add(26, 10.0);
        inv.add(131, 5.0);
        let mut ledger = MassLedger::from_start(&inv);
        let mut terms = [(26u16, -1.0), (131u16, -1.26), (21u16, 0.65), (136u16, 0.0)];
        ledger.react(&mut terms);
        for &(id, dm) in &terms {
            inv.add(id, dm);
        }
        assert!(ledger.check(&inv, 1e-12).is_none());
        assert!(ledger.reaction_net_kg().abs() < 1e-15);
        assert_eq!(ledger.delta_drift_ug(), 0);
        assert!((terms[3].1 - 1.61).abs() < 1e-12);
    }

    #[test]
    fn detects_mass_from_nothing() {
        let mut inv = Inventory::default();
        inv.add(1, 3.0);
        let ledger = MassLedger::from_start(&inv);
        inv.add(1, 0.001);
        let d = ledger.check(&inv, 1e-4).expect("drift");
        assert_eq!(d.mat_id, 1);
    }

    #[test]
    fn i128_energy_ledger_handles_planetary_scale_without_i64_overflow() {
        // 10^19 J = 10^25 microjoules (exceeds i64::MAX = 9.22 * 10^18 by 6 orders of magnitude!)
        let mut ledger = EnergyLedger::from_start_j(1.0e19);
        let mut acc = DeltaAccumulator::default();
        let planetary_flux_uj: i128 = 5_000_000_000_000_000_000_000_000; // 5e18 J in µJ
        acc.solar_in_uj += planetary_flux_uj;
        acc.radiation_out_uj += planetary_flux_uj;
        acc.book_internal_energy_transfer(-123_456_789_000, 123_456_789_000);
        ledger.commit_deltas(&acc);

        assert_eq!(ledger.delta_drift_uj(), 0);
        assert_eq!(ledger.expected_uj(), j_to_uj(1.0e19));
    }
}
