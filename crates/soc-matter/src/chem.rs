//! Fundamental thermochemical constants and stoichiometric helper functions.
//!
//! All solid/fluid/gas chemical transformations (oxidation, pyrolysis, smelting, calcination,
//! sintering, dissolution, etching, corrosion, fermentation, alloying) execute via the
//! 24-element Gibbs/QSS thermodynamic manifolds in [`crate::gibbs`] — zero nearest-vector CSV
//! lookups (`nearest_material` removed in Phase 2).

use crate::mix::MaterialProps;

/// Atmosphere / soil pool archetype IDs (conserved elemental reservoirs).
pub mod pool {
    /// Diatomic oxygen (`O2`).
    pub const OXYGEN: u16 = 131;
    /// Carbon dioxide (`CO2`).
    pub const CARBON_DIOXIDE: u16 = 136;
    /// Water (`H2O`, phase tracked by the holding reservoir).
    pub const WATER: u16 = 21;
    /// Nitrogen / inert atmosphere (`N2`).
    pub const AIR_BULK: u16 = 25;
    /// Soil organic humus (`C, H, O`).
    pub const SOIL_ORGANIC: u16 = 30;
    /// Airborne carbon soot (`C`).
    pub const SOOT: u16 = 56;
}

/// Thornton's rule: oxidizing organic matter releases ~13.1 MJ per kg of O2 consumed.
pub const THORNTON_J_PER_KG_O2: f64 = 13.1e6;
/// Mass share of CO2 in the CO2 + H2O products of oxidizing carbohydrate-like matter.
pub const CO2_PRODUCT_SHARE: f64 = 0.71;
/// Redox energy stored per kg per unit of negative Rx in non-fuel reducing solids (e.g. metals).
pub const REDOX_J_PER_KG_PER_RX: f64 = 10.0e6;
/// Latent heat of vaporization of water (J/kg).
pub const WATER_LATENT_J_PER_KG: f64 = 2.45e6;
/// Latent heat of fusion (freeze/melt) of water/snowpack (J/kg).
pub const WATER_FUSION_J_PER_KG: f64 = 334_000.0;
/// Specific heat of liquid water (J/kg/K).
pub const WATER_SPECIFIC_HEAT: f64 = 4184.0;

#[inline]
pub fn is_gas(p: &MaterialProps) -> bool {
    p.density_g_cm3 < 0.01
}

#[inline]
pub fn is_fluid(p: &MaterialProps) -> bool {
    p.hardness_mohs == 0.0
}

#[inline]
pub fn is_metallic(p: &MaterialProps) -> bool {
    p.bandgap_ev == 0.0 && p.log10_elec_cond_s_m > 3.0
}

/// Specific heat (J/kg/K) estimated from base properties only.
pub fn specific_heat_j_kg_k(p: &MaterialProps) -> f64 {
    if is_gas(p) {
        1000.0
    } else if is_fluid(p) && p.bio_utility > 0.5 {
        WATER_SPECIFIC_HEAT
    } else if is_metallic(p) {
        450.0
    } else if p.combustion_mj_kg > 5.0 {
        1800.0
    } else if is_fluid(p) {
        2200.0
    } else {
        850.0
    }
}

/// Chemical energy per kilogram (J/kg) relative to fully oxidized products.
pub fn chemical_energy_j_per_kg(p: &MaterialProps) -> f64 {
    if p.combustion_mj_kg > 0.0 {
        f64::from(p.combustion_mj_kg) * 1.0e6
    } else if p.rx_polarity < 0.0 && !is_fluid(p) {
        REDOX_J_PER_KG_PER_RX * f64::from(-p.rx_polarity)
    } else {
        0.0
    }
}

/// Oxygen needed to oxidize matter releasing `heat_j` (Thornton's rule).
#[inline]
pub fn oxygen_for_heat_kg(heat_j: f64) -> f64 {
    heat_j.max(0.0) / THORNTON_J_PER_KG_O2
}

/// A balanced oxidation: `fuel_kg + o2_kg -> co2_kg + h2o_kg`, releasing `heat_j`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Oxidation {
    pub fuel_kg: f64,
    pub o2_kg: f64,
    pub co2_kg: f64,
    pub h2o_kg: f64,
    pub heat_j: f64,
}

/// Complete oxidation of `fuel_kg` of organic biomass with chemical energy `e_j_per_kg`.
pub fn oxidize(fuel_kg: f64, e_j_per_kg: f64) -> Oxidation {
    let heat = fuel_kg * e_j_per_kg;
    let o2 = oxygen_for_heat_kg(heat);
    let products = fuel_kg + o2;
    let co2 = products * CO2_PRODUCT_SHARE;
    Oxidation {
        fuel_kg,
        o2_kg: o2,
        co2_kg: co2,
        h2o_kg: products - co2,
        heat_j: heat,
    }
}

/// Inverse of [`oxidize`]: photosynthesis building `biomass_kg` of chemical energy `e_j_per_kg`.
pub fn photosynthesis(biomass_kg: f64, e_j_per_kg: f64) -> Oxidation {
    oxidize(biomass_kg, e_j_per_kg)
}

/// Book a mass-conserving legacy biological reaction into both the 24-element and slot ledgers
/// using the sparse non-zero elemental basis (`1..=4` elements instead of scanning all 24).
pub fn book_reaction(ledger: &mut soc_core::MassLedger, terms: &mut [soc_core::ReactionTerm]) {
    ledger.react(terms);
    for &(id, dm) in terms.iter() {
        if id != 0 && dm != 0.0 {
            for &(ei, f) in crate::elements::archetype_elem_sparse(id) {
                let d = f * dm;
                ledger.reacted_elem_kg[ei] += d;
                ledger.reacted_elem_ug[ei] += soc_core::kg_to_ug(d);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table::MaterialTable;

    #[test]
    fn oxidation_balances_mass_and_matches_thornton() {
        let o = oxidize(1.0, 16.5e6);
        assert!((o.fuel_kg + o.o2_kg - o.co2_kg - o.h2o_kg).abs() < 1e-12);
        assert!((o.o2_kg - 16.5 / 13.1).abs() < 1e-9);
    }

    #[test]
    fn fluid_pools_have_zero_hardness() {
        let t = MaterialTable::builtin().expect("table");
        for id in [pool::WATER, pool::AIR_BULK, pool::OXYGEN, pool::CARBON_DIOXIDE] {
            assert!(is_fluid(&t.get(id).props));
        }
    }
}
