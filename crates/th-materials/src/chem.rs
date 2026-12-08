//! Property-derived chemistry (PRD 2.3: no `A + B = C` recipes).
//!
//! Every transformation here is a general physical tendency applied to the 13 numbers of whatever
//! material is present. The product of a transformation is always looked up with
//! [`nearest_material`] against a *target property vector*, so no code names a material.
//! The few material IDs used as fixed stores (oxygen, carbon dioxide, water, soil organics, smoke)
//! are the atmosphere and soil bookkeeping pools, not recipe outputs.
//!
//! Energy bookkeeping: chemical energy per kilogram is [`chemical_energy_j_per_kg`]. Any reaction's
//! heat is `sum(inputs * E) - sum(outputs * E)`, so reactions conserve energy by construction.

use crate::mix::MaterialProps;
use crate::table::{MaterialRecord, MaterialTable};

/// Atmosphere / soil pool material IDs (stores, never recipe outputs).
pub mod pool {
    /// Diatomic oxygen.
    pub const OXYGEN: u16 = 131;
    /// Carbon dioxide.
    pub const CARBON_DIOXIDE: u16 = 136;
    /// All water phases are folded into one ID (OQ-08); phase is tracked by the store holding it.
    pub const WATER: u16 = 21;
    /// Inert bulk of the air.
    pub const AIR_BULK: u16 = 25;
    /// Soil organic matter (humus) uses the dry dung/peat row.
    pub const SOIL_ORGANIC: u16 = 30;
    /// Airborne soot settles as a carbon-rich solid.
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

/// Specific heat (J/kg/K) estimated from base properties only (never from condition state, so a
/// part's heat capacity never changes without a change of composition).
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
/// Fuels carry their combustion energy; non-fuel reducing solids (negative Rx) carry redox energy.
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

/// Complete oxidation of `fuel_kg` of a material with chemical energy `e_j_per_kg`.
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
/// Returns the CO2 and water consumed and the O2 released; the energy comes from sunlight.
pub fn photosynthesis(biomass_kg: f64, e_j_per_kg: f64) -> Oxidation {
    oxidize(biomass_kg, e_j_per_kg)
}

/// Normalized property spans used for nearest-material distance (same spans the senses use).
const PROP_SPANS: [f32; 13] = [
    22.0, 10.0, 1.0, 1000.0, 3000.0, 50.0, 400.0, 26.0, 12.0, 1.0, 9.0, 2.0, 2.0,
];

fn prop_vec(p: &MaterialProps) -> [f32; 13] {
    [
        p.density_g_cm3,
        p.hardness_mohs,
        p.brittleness_0_1,
        p.tensile_mpa,
        p.thermal_ceiling_k,
        p.combustion_mj_kg,
        p.thermal_cond_w_mk,
        p.log10_elec_cond_s_m,
        p.bandgap_ev,
        p.optical_clarity_0_1,
        p.magnetic_index_0_9,
        p.rx_polarity,
        p.bio_utility,
    ]
}

/// Weighted normalized distance between two property vectors.
pub fn property_distance(a: &MaterialProps, b: &MaterialProps, weights: &[f32; 13]) -> f32 {
    let va = prop_vec(a);
    let vb = prop_vec(b);
    let mut d = 0.0f32;
    for i in 0..13 {
        let x = (va[i] - vb[i]) / PROP_SPANS[i];
        d += weights[i] * x * x;
    }
    d
}

pub const UNIFORM_WEIGHTS: [f32; 13] = [1.0; 13];

/// The material whose 13 properties lie closest to `target`, among records accepted by `filter`.
/// Ties break on the lower ID, so the lookup is deterministic.
pub fn nearest_material<F: Fn(&MaterialRecord) -> bool>(
    table: &MaterialTable,
    target: &MaterialProps,
    weights: &[f32; 13],
    filter: F,
) -> Option<u16> {
    let mut best: Option<(f32, u16)> = None;
    for rec in table.all() {
        if !filter(rec) {
            continue;
        }
        let d = property_distance(&rec.props, target, weights);
        if best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, rec.id));
        }
    }
    best.map(|(_, id)| id)
}

/// A balanced single-input transformation: `input_kg` of `from` becomes `product_kg` of `to` plus
/// `volatile_kg` of fully oxidized gas (CO2 + H2O share). `heat_j` may be negative (endothermic).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transform {
    pub from: u16,
    pub to: u16,
    pub input_kg: f64,
    pub product_kg: f64,
    pub volatile_co2_kg: f64,
    pub volatile_h2o_kg: f64,
    pub heat_j: f64,
}

fn balanced_transform(table: &MaterialTable, from: u16, to: u16, input_kg: f64, yield_frac: f64) -> Transform {
    let e_in = chemical_energy_j_per_kg(&table.get(from).props);
    let e_out = chemical_energy_j_per_kg(&table.get(to).props);
    let product = (input_kg * yield_frac.clamp(0.0, 1.0)).min(input_kg);
    let volatiles = input_kg - product;
    let co2 = volatiles * CO2_PRODUCT_SHARE;
    Transform {
        from,
        to,
        input_kg,
        product_kg: product,
        volatile_co2_kg: co2,
        volatile_h2o_kg: volatiles - co2,
        heat_j: input_kg * e_in - product * e_out,
    }
}

/// Heating organic matter while starved of oxygen drives off volatiles: what is left is denser in
/// stored energy, harder to ignite, more conductive, more reducing, and no longer food.
pub fn pyrolysis_target(p: &MaterialProps) -> MaterialProps {
    MaterialProps {
        density_g_cm3: p.density_g_cm3 * 0.6,
        hardness_mohs: (p.hardness_mohs + 0.5).min(10.0),
        brittleness_0_1: (p.brittleness_0_1 + 0.5).min(1.0),
        tensile_mpa: p.tensile_mpa * 0.05,
        thermal_ceiling_k: (p.thermal_ceiling_k * 6.0).min(4000.0),
        combustion_mj_kg: (p.combustion_mj_kg * 1.8).min(40.0),
        thermal_cond_w_mk: p.thermal_cond_w_mk * 0.6,
        log10_elec_cond_s_m: (p.log10_elec_cond_s_m + 10.0).min(3.0),
        bandgap_ev: (p.bandgap_ev * 0.1).max(0.0),
        optical_clarity_0_1: 0.0,
        magnetic_index_0_9: p.magnetic_index_0_9,
        rx_polarity: (p.rx_polarity - 0.4).max(-1.0),
        bio_utility: 0.0,
    }
}

/// Pyrolysis of `input_kg` of fuel `from`. The residue keeps at most 60% of the input's chemical
/// energy; the rest leaves as oxidized volatiles and heat.
pub fn pyrolyze(table: &MaterialTable, from: u16, input_kg: f64) -> Option<Transform> {
    let p = &table.get(from).props;
    // Organic matter chars well below 1000 K; metals and minerals that burn do not char.
    if p.combustion_mj_kg <= 0.0 || is_fluid(p) || is_metallic(p) || p.thermal_ceiling_k >= 1000.0 {
        return None;
    }
    let target = pyrolysis_target(p);
    let to = nearest_material(table, &target, &UNIFORM_WEIGHTS, |r| {
        r.id != from && r.props.combustion_mj_kg > p.combustion_mj_kg && !is_fluid(&r.props)
    })?;
    let e_in = f64::from(p.combustion_mj_kg);
    let e_out = f64::from(table.get(to).props.combustion_mj_kg).max(1e-6);
    let yield_frac = (0.6 * e_in / e_out).min(1.0);
    Some(balanced_transform(table, from, to, input_kg, yield_frac))
}

/// Long heating of a soft, porous earth sinters it: water of crystallization leaves, grains fuse,
/// and the result is harder, brittle, and an electrical insulator.
pub fn sintering_target(p: &MaterialProps) -> MaterialProps {
    MaterialProps {
        density_g_cm3: p.density_g_cm3 * 1.05,
        hardness_mohs: (p.hardness_mohs + 2.5).min(10.0),
        brittleness_0_1: (p.brittleness_0_1 + 0.8).min(1.0),
        tensile_mpa: p.tensile_mpa + 12.0,
        thermal_ceiling_k: p.thermal_ceiling_k * 0.72,
        combustion_mj_kg: 0.0,
        thermal_cond_w_mk: p.thermal_cond_w_mk * 0.8,
        log10_elec_cond_s_m: (p.log10_elec_cond_s_m - 9.0).max(-16.0),
        bandgap_ev: (p.bandgap_ev + 2.0).min(12.0),
        optical_clarity_0_1: p.optical_clarity_0_1,
        magnetic_index_0_9: p.magnetic_index_0_9,
        rx_polarity: p.rx_polarity,
        bio_utility: 0.0,
    }
}

/// Sintering keeps the mass of the solid (bound water is tracked separately as part moisture).
pub fn sinter(table: &MaterialTable, from: u16, input_kg: f64) -> Option<Transform> {
    let p = &table.get(from).props;
    if p.combustion_mj_kg > 0.0 || is_fluid(p) || p.hardness_mohs > 2.0 {
        return None;
    }
    let target = sintering_target(p);
    let to = nearest_material(table, &target, &UNIFORM_WEIGHTS, |r| {
        r.id != from && !is_fluid(&r.props) && r.props.combustion_mj_kg == 0.0
    })?;
    if table.get(to).props.hardness_mohs <= p.hardness_mohs {
        return None;
    }
    Some(balanced_transform(table, from, to, input_kg, 1.0))
}

/// Reduction by an opposite-Rx partner: the oxidizer loses its bound oxygen and becomes denser,
/// metallic, zero-bandgap, and more reducing; the partner is oxidized.
pub fn reduction_target(ox: &MaterialProps, rx_gap: f32) -> MaterialProps {
    MaterialProps {
        density_g_cm3: ox.density_g_cm3 * 1.5,
        hardness_mohs: ox.hardness_mohs.min(4.5),
        brittleness_0_1: ox.brittleness_0_1 * 0.3,
        tensile_mpa: ox.tensile_mpa.max(150.0),
        thermal_ceiling_k: ox.thermal_ceiling_k,
        combustion_mj_kg: 0.0,
        thermal_cond_w_mk: ox.thermal_cond_w_mk.max(40.0),
        log10_elec_cond_s_m: ox.log10_elec_cond_s_m.max(6.5),
        bandgap_ev: 0.0,
        optical_clarity_0_1: 0.0,
        magnetic_index_0_9: (ox.magnetic_index_0_9 * 3.0).min(9.0),
        rx_polarity: (ox.rx_polarity - 0.6 * rx_gap).clamp(-1.0, 1.0),
        bio_utility: ox.bio_utility * 0.2,
    }
}

/// Reduction products are judged mostly by what survives reduction: melting point, density,
/// magnetism and redox character.
pub const REDUCTION_WEIGHTS: [f32; 13] = [2.0, 0.3, 0.3, 0.1, 3.0, 1.0, 0.1, 1.0, 1.0, 0.3, 2.0, 2.0, 0.3];

/// A balanced two-input redox reaction.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Redox {
    pub oxidizer: u16,
    pub reducer: u16,
    pub product: u16,
    pub oxidizer_kg: f64,
    pub reducer_kg: f64,
    pub product_kg: f64,
    pub co2_kg: f64,
    pub heat_j: f64,
}

/// Reduce `oxidizer_kg` of `ox_id` with reducer `red_id`. Returns `None` when the property rule
/// gives no reaction (same-sign Rx or a gap under 0.2) or no material is more reduced.
pub fn reduce(table: &MaterialTable, ox_id: u16, red_id: u16, oxidizer_kg: f64) -> Option<Redox> {
    let ox = &table.get(ox_id).props;
    let red = &table.get(red_id).props;
    // Only oxidized solid minerals (non-fuel, non-metal) can be reduced to a metal.
    if ox.rx_polarity <= 0.0
        || red.rx_polarity >= 0.0
        || is_fluid(ox)
        || is_metallic(ox)
        || ox.combustion_mj_kg > 0.0
    {
        return None;
    }
    let gap = ox.rx_polarity - red.rx_polarity;
    if gap < 0.2 {
        return None;
    }
    let target = reduction_target(ox, gap);
    let product = nearest_material(table, &target, &REDUCTION_WEIGHTS, |r| {
        r.id != ox_id
            && r.id != red_id
            && !is_fluid(&r.props)
            && is_metallic(&r.props)
            && r.props.rx_polarity < ox.rx_polarity
    })?;
    // Oxygen removed scales with how oxidizing the mineral was; carbon-like reducers take it away
    // at the C:O mass ratio of 12:16.
    let keep = f64::from((1.0 - 0.6 * ox.rx_polarity).clamp(0.5, 0.95));
    let product_kg = oxidizer_kg * keep;
    let oxygen_kg = oxidizer_kg - product_kg;
    let reducer_kg = oxygen_kg * 0.75;
    let co2_kg = oxidizer_kg + reducer_kg - product_kg;
    let e = |id: u16| chemical_energy_j_per_kg(&table.get(id).props);
    let heat = oxidizer_kg * e(ox_id) + reducer_kg * e(red_id) - product_kg * e(product);
    Some(Redox {
        oxidizer: ox_id,
        reducer: red_id,
        product,
        oxidizer_kg,
        reducer_kg,
        product_kg,
        co2_kg,
        heat_j: heat,
    })
}

/// Slow oxidation of a reducing solid in moist air (rust, tarnish): the product is the nearest
/// less-reducing, non-metallic material. Returns the O2 drawn from the air.
pub fn corrosion_target(p: &MaterialProps) -> MaterialProps {
    MaterialProps {
        density_g_cm3: p.density_g_cm3 * 0.7,
        hardness_mohs: p.hardness_mohs + 1.0,
        brittleness_0_1: (p.brittleness_0_1 + 0.6).min(1.0),
        tensile_mpa: p.tensile_mpa * 0.1,
        thermal_ceiling_k: p.thermal_ceiling_k,
        combustion_mj_kg: 0.0,
        thermal_cond_w_mk: p.thermal_cond_w_mk * 0.1,
        log10_elec_cond_s_m: p.log10_elec_cond_s_m - 12.0,
        bandgap_ev: 2.5,
        optical_clarity_0_1: 0.0,
        magnetic_index_0_9: p.magnetic_index_0_9 * 0.3,
        rx_polarity: (p.rx_polarity + 0.5).min(1.0),
        bio_utility: p.bio_utility,
    }
}

/// Corrosion of `input_kg` of a reducing solid; gains oxygen mass from the air.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Corrosion {
    pub from: u16,
    pub to: u16,
    pub input_kg: f64,
    pub o2_kg: f64,
    pub product_kg: f64,
    pub heat_j: f64,
}

pub fn corrode(table: &MaterialTable, from: u16, input_kg: f64) -> Option<Corrosion> {
    let p = &table.get(from).props;
    if p.rx_polarity >= -0.05 || is_fluid(p) || !is_metallic(p) {
        return None;
    }
    let target = corrosion_target(p);
    let to = nearest_material(table, &target, &UNIFORM_WEIGHTS, |r| {
        r.id != from && !is_fluid(&r.props) && r.props.rx_polarity > p.rx_polarity
    })?;
    let e = |id: u16| chemical_energy_j_per_kg(&table.get(id).props);
    // Oxide gains bound oxygen: 30% of the metal mass.
    let o2 = input_kg * 0.3;
    let product = input_kg + o2;
    let heat = input_kg * e(from) - product * e(to);
    if heat < 0.0 {
        return None;
    }
    Some(Corrosion {
        from,
        to,
        input_kg,
        o2_kg: o2,
        product_kg: product,
        heat_j: heat,
    })
}

/// Fluid and gas rows must have zero hardness (table validation, PRD 4.1).
pub fn validate_fluid_hardness(table: &MaterialTable) -> Result<(), String> {
    for r in table.all() {
        if is_gas(&r.props) && r.props.hardness_mohs != 0.0 {
            return Err(format!("gas row {} has nonzero hardness", r.id));
        }
        if is_gas(&r.props) && r.props.tensile_mpa != 0.0 {
            return Err(format!("gas row {} has nonzero tensile strength", r.id));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> &'static MaterialTable {
        MaterialTable::builtin().expect("table")
    }

    #[test]
    fn oxidation_balances_mass_and_matches_thornton() {
        let o = oxidize(1.0, 16.5e6);
        assert!((o.fuel_kg + o.o2_kg - o.co2_kg - o.h2o_kg).abs() < 1e-12);
        assert!((o.o2_kg - 16.5 / 13.1).abs() < 1e-9);
    }

    #[test]
    fn every_gas_row_has_zero_hardness() {
        validate_fluid_hardness(table()).expect("fluid hardness");
        // Every listed fluid store row is fluid.
        for id in [pool::WATER, pool::AIR_BULK, pool::OXYGEN, pool::CARBON_DIOXIDE] {
            assert!(is_fluid(&table().get(id).props));
        }
    }

    #[test]
    fn pyrolysis_conserves_mass_and_energy_and_raises_energy_density() {
        let t = table();
        for rec in t.all() {
            if let Some(x) = pyrolyze(t, rec.id, 1.0) {
                let m = x.input_kg - x.product_kg - x.volatile_co2_kg - x.volatile_h2o_kg;
                assert!(m.abs() < 1e-12);
                let e_in = chemical_energy_j_per_kg(&t.get(x.from).props);
                let e_out = chemical_energy_j_per_kg(&t.get(x.to).props);
                assert!((x.input_kg * e_in - x.product_kg * e_out - x.heat_j).abs() < 1e-3);
                assert!(x.heat_j >= 0.0);
                assert!(t.get(x.to).props.combustion_mj_kg > rec.props.combustion_mj_kg);
            }
        }
    }

    #[test]
    fn reduction_and_sintering_follow_property_rules_only() {
        let t = table();
        let mut reductions = 0;
        let mut sinters = 0;
        for a in t.all() {
            if sinter(t, a.id, 1.0).is_some() {
                sinters += 1;
            }
            for b in t.all() {
                if let Some(r) = reduce(t, a.id, b.id, 1.0) {
                    reductions += 1;
                    let m = r.oxidizer_kg + r.reducer_kg - r.product_kg - r.co2_kg;
                    assert!(m.abs() < 1e-12);
                    assert!(t.get(r.product).props.rx_polarity < a.props.rx_polarity);
                }
            }
        }
        assert!(reductions > 0);
        assert!(sinters > 0);
    }

    #[test]
    fn nearest_material_is_identity_on_exact_props() {
        let t = table();
        for rec in t.all() {
            let id = nearest_material(t, &rec.props, &UNIFORM_WEIGHTS, |_| true).unwrap();
            assert_eq!(t.get(id).props, rec.props);
        }
    }
}
