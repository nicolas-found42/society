//! Unified condition, heat/moisture exchange, sintering, microbial rot, and corrosion law
//! backed by 24-element [`soc_matter::gibbs`] thermodynamics (Issue #52 Phase 2).

use crate::patch::WorldPatch;
use soc_matter::{ConditionRates, MaterialTable, chem, gibbs};
use soc_objects::PhysicalPart;

/// Signed (material, kg) terms of one legacy biological reaction (zero for elemental Gibbs chemistry).
pub type ReactionTerms = Vec<(u16, f64)>;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ConditionOutcome {
    pub reactions: Vec<ReactionTerms>,
}

const STEFAN_BOLTZMANN: f64 = 5.670_374e-8;

/// Exact heat exchange between two bodies over `dt_s` through conductance `g_w_k`.
/// Returns the heat (J) that moved from `b` into `a`.
pub fn pair_exchange_j(heat_a: f64, c_a: f64, heat_b: f64, c_b: f64, g_w_k: f64, dt_s: f64) -> f64 {
    if c_a <= 0.0 || c_b <= 0.0 || g_w_k <= 0.0 || dt_s <= 0.0 {
        return 0.0;
    }
    let ta = heat_a / c_a;
    let t_eq = (heat_a + heat_b) / (c_a + c_b);
    let decay = (-g_w_k * dt_s * (1.0 / c_a + 1.0 / c_b)).exp();
    let ta_new = t_eq + (ta - t_eq) * decay;
    let q = (ta_new - ta) * c_a;
    if q > 0.0 { q.min(heat_b.max(0.0)) } else { q.max(-heat_a.max(0.0)) }
}

/// Surface conductance (W/K) between a part and ambient air: convection + linearized radiation.
pub fn surface_conductance_w_k(part: &PhysicalPart, air_temp_k: f64, wind_m_s: f64, insulation_r: f64) -> f64 {
    let t = f64::from(part.temp_k);
    let h_conv = 8.0 + 4.0 * wind_m_s.max(0.0);
    let h_rad = 0.9 * STEFAN_BOLTZMANN * (t * t + air_temp_k * air_temp_k) * (t + air_temp_k);
    (h_conv + h_rad) * part.surface_area_m2() / (1.0 + 3.0 * insulation_r.max(0.0))
}

/// Unified condition & decay law operating strictly on `PhysicalPart::matter` via Gibbs/QSS
/// thermodynamics — conserving all 24 elements (`0 µg`) and energy (`0 µJ`).
pub fn update_part_condition(
    part: &mut PhysicalPart,
    patch: &mut WorldPatch,
    in_enclosure: bool,
    dt_s: f64,
    decay_rate_scale: f32,
    _table: &MaterialTable,
) -> ConditionOutcome {
    let out = ConditionOutcome::default();
    if dt_s <= 0.0 || part.dry_kg() <= 0.0 {
        return out;
    }
    let dt_days = dt_s / 86_400.0;
    let base_props = part.base_props();
    let rates = ConditionRates::from_props_and_sample(&base_props, &part.matter);
    let enclosure_r = if in_enclosure { 1.0 + f64::from(patch.enclosure_insulation_r) } else { 0.0 };
    let patch_t0 = patch.temp_k();
    let raining = (patch.air.rain_mm_hr > 0.0 || patch.air.snow_mm_hr > 0.0) && !in_enclosure;

    // Fast LIQSS quiescence path: inert cool parts at ambient temperature & equilibrium moisture cost O(0).
    let dry = part.dry_kg();
    let hyg = f64::from(rates.hygroscopic_rate_per_day);
    let absorb_cap = dry * if raining { 0.25 } else { 0.02 + 0.28 * hyg.min(1.0) };
    let boiling = f64::from(patch.air.water_boiling_point_k());
    let t_part0 = f64::from(part.temp_k);
    let target0 = if t_part0 >= boiling {
        0.0
    } else if raining {
        absorb_cap
    } else {
        absorb_cap * f64::from(patch.air.humidity_0_1) * if in_enclosure { 0.65 } else { 1.0 }
    };
    if part.temp_k < rates.thermal_change_onset_k
        && rates.decay_rate_per_day == 0.0
        && rates.corrosion_rate_per_day == 0.0
        && (t_part0 - patch_t0).abs() < 0.25
        && (part.water_kg - target0).abs() < 1e-5
    {
        return out;
    }

    // 1. Heat exchange with surrounding air/ground (exact pairwise relaxation).
    let g = surface_conductance_w_k(part, patch_t0, f64::from(patch.air.wind_speed_m_s()), enclosure_r);
    let q = pair_exchange_j(part.heat_j, part.heat_capacity_j_k(), patch.heat_j, patch.heat_capacity_j_k(), g, dt_s);
    if q != 0.0 {
        part.heat_j += q;
        patch.heat_j -= q;
        part.sync_thermal();
    }

    // 2. Water uptake / evaporation (exact latent & sensible heat conservation).
    let t_part = f64::from(part.temp_k);
    let target = if t_part >= boiling {
        0.0
    } else if raining {
        absorb_cap
    } else {
        absorb_cap * f64::from(patch.air.humidity_0_1) * if in_enclosure { 0.65 } else { 1.0 }
    };
    let rate = if t_part >= boiling {
        1.0
    } else {
        (hyg.max(0.05) * dt_days * if t_part > 340.0 { 6.0 } else { 1.0 }).min(0.5)
    };
    let latent = chem::WATER_LATENT_J_PER_KG;
    let c_w = chem::WATER_SPECIFIC_HEAT;
    let mut water_moved = false;
    if part.water_kg > target {
        let spare_heat = (part.heat_capacity_j_k() * (t_part - 273.15)).max(0.0) * 0.5;
        let evap = ((part.water_kg - target) * rate).min(spare_heat / latent).max(0.0);
        if evap > 0.0 {
            let sensible = evap * c_w * t_part;
            part.water_kg -= evap;
            part.heat_j = (part.heat_j - sensible - evap * latent).max(0.0);
            patch.add_vapor(evap, sensible);
            water_moved = true;
        }
    } else if part.water_kg < target {
        let want = (target - part.water_kg) * rate;
        if raining {
            let (got, heat) = patch.take_surface_water(want);
            if got > 0.0 {
                part.water_kg += got;
                part.heat_j += heat;
                water_moved = true;
            }
        } else {
            let got = want.min(patch.air.water_vapor_kg * 0.01);
            if got > 0.0 {
                let sensible = (got * c_w * patch.temp_k()).min(patch.heat_j);
                patch.air.water_vapor_kg -= got;
                patch.heat_j -= sensible;
                part.water_kg += got;
                part.heat_j += sensible + got * latent;
                water_moved = true;
            }
        }
    }
    if water_moved {
        part.sync();
    }

    // 3. Thermal transformation (cooking, silicate sintering/vitrification via gibbs.rs!).
    let t_part = part.temp_k;
    if t_part >= rates.thermal_change_onset_k {
        let excess = (t_part - rates.thermal_change_onset_k) / 100.0;
        let d_hist = (f64::from(rates.thermal_change_rate_per_s) * f64::from(1.0 + excess) * dt_s).clamp(0.0, 0.5) as f32;
        part.temp_history += d_hist;
        part.chem_change = (part.chem_change + d_hist).clamp(0.0, 1.0);
        // High-temperature clay/silicate sintering & vitrification (> 900 K): fuses bonds & seals wall pores!
        if t_part >= 900.0 && part.matter.elem_kg[soc_matter::Element::Si as usize] > 1e-6 && part.matter.bonds.metallic < 0.3 {
            let ex = gibbs::step_sintering_vitrification(&mut part.matter, f64::from(t_part), dt_s);
            if ex.kind.is_some() {
                part.heat_j = (part.heat_j + ex.heat_released_j).max(0.0);
                patch.ground.soil_water_kg += ex.delta_h2o_kg;
                part.geom.porosity_0_1 = (part.geom.porosity_0_1 * 0.15).max(0.01);
                part.sync();
            }
        }
    }

    // 4. Unified continuous-genome microbial dynamics: thermal boiling sterilization, osmotic salting
    //    & drying preservation, anaerobic sugar fermentation (`gibbs::step_fermentation`), & spoilage!
    if rates.decay_rate_per_day > 0.0 || part.microbes.load_0_1 > 0.0 {
        let o2_frac = patch.air.o2_fraction() as f32;
        let m_out = part.microbes.step_on_part(
            &part.matter,
            part.temp_k,
            part.moisture,
            o2_frac,
            patch.sunlight_w_m2,
            decay_rate_scale,
            in_enclosure,
            dt_s,
        );
        part.microbe_load = part.microbes.load_0_1;
        if m_out.fermentation_drive > 0.0 && part.matter.bonds.carbohydrate > 0.25 {
            let ex = gibbs::step_fermentation(&mut part.matter, part.moisture, f64::from(part.temp_k), dt_s);
            if ex.kind.is_some() {
                patch.air.co2_kg += ex.delta_co2_kg;
                part.heat_j = (part.heat_j + ex.heat_released_j).max(0.0);
                part.chem_change = (part.chem_change + 0.08).min(1.0);
                part.sync();
            }
        } else if m_out.decomposition_frac > 1e-6 && part.dry_kg() > 1e-5 {
            part.chem_change = (part.chem_change + (m_out.decomposition_frac as f32) * 2.0).min(1.0);
            let slice = part.take_fraction(m_out.decomposition_frac);
            patch.heat_j += slice.heat_j;
            patch.ground.soil_water_kg += slice.water_kg;
            patch.decompose_sample(&slice.matter);
        }
    }

    // 5. Moist-air metallic corrosion via Gibbs/QSS oxidation (conserving all 24 elements & enthalpy!).
    if rates.corrosion_rate_per_day > 0.0 && part.matter.bonds.metallic > 0.3 {
        let ex = gibbs::step_corrosion(&mut part.matter, patch.air.o2_kg * 0.5, part.moisture.max(0.02), dt_s);
        if ex.kind.is_some() {
            patch.air.o2_kg = (patch.air.o2_kg + ex.delta_o2_kg).max(0.0);
            part.heat_j = (part.heat_j + ex.heat_released_j).max(0.0);
            part.matter.fatigue = (part.matter.fatigue + 0.002 * (dt_days as f32)).min(1.0);
            part.sync();
        }
    }

    patch.sync();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::region::FineRegion;
    use soc_core::{ClimatePreset, PartId, SplitMix64};
    use soc_matter::MaterialMix;
    use soc_objects::PartGeometry;

    fn patch() -> WorldPatch {
        let mut rng = SplitMix64::new(7);
        FineRegion::generate(4, 16.0, ClimatePreset::Mild, 1.0, &mut rng).patches[0].clone()
    }

    #[test]
    fn dry_cool_enclosure_keeps_grain_far_longer_than_warm_wet_outdoors() {
        let table = MaterialTable::builtin().unwrap();
        let geom = PartGeometry::from_box_and_edge(0.1, 0.1, 0.05, 1.0, 5000.0, 1.0);
        let mut stored = PhysicalPart::new(PartId(1), MaterialMix::pure(33), geom.clone(), 1.0, 280.0);
        let mut exposed = PhysicalPart::new(PartId(2), MaterialMix::pure(33), geom, 1.0, 303.0);
        exposed.water_kg = 0.25;
        exposed.sync();
        let mut cold = patch();
        cold.heat_j = cold.heat_capacity_j_k() * 280.0;
        cold.air.water_vapor_kg *= 0.3;
        cold.sync();
        let mut warm = patch();
        warm.heat_j = warm.heat_capacity_j_k() * 303.0;
        warm.air.rain_mm_hr = 2.0;
        warm.ground.standing_water_kg += 100.0;
        warm.sync();
        for _ in 0..30 {
            update_part_condition(&mut stored, &mut cold, true, 86_400.0, 1.0, table);
            update_part_condition(&mut exposed, &mut warm, false, 86_400.0, 1.0, table);
        }
        assert!(stored.microbe_load < exposed.microbe_load * 0.35, "{} vs {}", stored.microbe_load, exposed.microbe_load);
        assert!(stored.props().bio_utility > exposed.props().bio_utility);
    }

    #[test]
    fn heating_meat_sterilizes_and_cooks_it_and_conserves_energy() {
        let table = MaterialTable::builtin().unwrap();
        let geom = PartGeometry::from_box_and_edge(0.1, 0.1, 0.04, 0.5, 5000.0, 1.0);
        let mut meat = PhysicalPart::new(PartId(1), MaterialMix::pure(31), geom, 0.5, 380.0);
        meat.microbes.load_0_1 = 0.4;
        meat.microbe_load = 0.4;
        let raw_bio = meat.props().bio_utility;
        let mut p = patch();
        p.heat_j = p.heat_capacity_j_k() * 400.0;
        p.sync();
        let e0 = meat.heat_j + meat.chemical_energy_j(table) + p.heat_j + p.latent_energy_j() + p.chemical_energy_j(table);
        for _ in 0..20 {
            update_part_condition(&mut meat, &mut p, false, 30.0, 1.0, table);
        }
        let e1 = meat.heat_j + meat.chemical_energy_j(table) + p.heat_j + p.latent_energy_j() + p.chemical_energy_j(table);
        assert!((e1 - e0).abs() < 1e-6 * e0, "energy drift {}", e1 - e0);
        assert!(meat.microbe_load < 0.05);
        assert!(meat.props().bio_utility > raw_bio);
    }

    #[test]
    fn pair_exchange_never_overshoots() {
        let q = pair_exchange_j(1000.0 * 400.0, 1000.0, 1000.0 * 300.0, 1000.0, 1e9, 1e6);
        assert!((q + 50_000.0).abs() < 1e-6, "{q}");
    }
}
