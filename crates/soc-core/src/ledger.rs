//! Exact per-material mass ledger and world energy ledger (INV-01 / INV-02).
//!
//! The material table is the simulator's "periodic table": every kilogram in the world belongs to
//! exactly one of the 200 material IDs. Mass may only change in three ways:
//!
//! 1. **Transfer** between stores (a plant's body to a held part, a part to a patch pool). Transfers
//!    never touch the ledger because the inventory sum is unchanged.
//! 2. **Boundary flux** across the edge of the simulated region (river inflow and outflow, weather
//!    vapour import, animal migration). Booked with [`MassLedger::boundary`].
//! 3. **Reaction**, which turns some material IDs into others. Every reaction must balance in total
//!    mass exactly; [`MassLedger::react`] computes the last product as a remainder so it always does.
//!
//! INV-01 then holds per material ID: `inventory_now - inventory_start - boundary - reacted == 0`.

use serde::{Deserialize, Serialize};

/// Material IDs run 1..=200; index 0 is unused.
pub const MATERIAL_SLOTS: usize = 201;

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
}

/// One reaction term: material ID and signed mass change (negative = consumed).
pub type ReactionTerm = (u16, f64);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MassLedger {
    pub start_kg: Vec<f64>,
    pub boundary_kg: Vec<f64>,
    pub reacted_kg: Vec<f64>,
    /// Running count of reactions booked (diagnostic only).
    pub reaction_count: u64,
}

impl Default for MassLedger {
    fn default() -> Self {
        Self {
            start_kg: vec![0.0; MATERIAL_SLOTS],
            boundary_kg: vec![0.0; MATERIAL_SLOTS],
            reacted_kg: vec![0.0; MATERIAL_SLOTS],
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
        Self {
            start_kg: inv.kg.clone(),
            ..Default::default()
        }
    }

    /// Book mass crossing the region boundary (positive = entering).
    #[inline]
    pub fn boundary(&mut self, mat_id: u16, kg: f64) {
        let i = usize::from(mat_id);
        if i < MATERIAL_SLOTS {
            self.boundary_kg[i] += kg;
        }
    }

    /// Book a reaction. All terms except the last are taken as given; the last term is replaced by
    /// the exact remainder so the reaction conserves total mass to the last bit. Returns the
    /// balanced terms so the caller applies exactly what was booked.
    pub fn react(&mut self, terms: &mut [ReactionTerm]) {
        let n = terms.len();
        if n == 0 {
            return;
        }
        let head: f64 = terms[..n - 1].iter().map(|t| t.1).sum();
        terms[n - 1].1 = -head;
        for &(id, dm) in terms.iter() {
            let i = usize::from(id);
            if i < MATERIAL_SLOTS {
                self.reacted_kg[i] += dm;
            }
        }
        self.reaction_count += 1;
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

    /// Net mass created or destroyed by all reactions (must be ~0).
    pub fn reaction_net_kg(&self) -> f64 {
        self.reacted_kg.iter().sum()
    }
}

/// World energy ledger: stored energy changes only through sunlight in, thermal radiation out, and
/// energy carried across the region boundary.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct EnergyLedger {
    pub start_j: f64,
    pub solar_in_j: f64,
    /// Net longwave radiation lost to space (may be negative at night under back-radiation).
    pub radiation_out_j: f64,
    /// Energy carried in (+) or out (-) with boundary mass, e.g. latent heat of imported vapour.
    pub boundary_j: f64,
}

impl EnergyLedger {
    pub fn expected_j(&self) -> f64 {
        self.start_j + self.solar_in_j - self.radiation_out_j + self.boundary_j
    }

    pub fn drift_j(&self, stored_now_j: f64) -> f64 {
        stored_now_j - self.expected_j()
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
}
