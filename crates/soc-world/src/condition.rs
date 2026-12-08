// Parallel fixed-size arrays (mat_ids, comp_kg) are indexed together.
#![allow(clippy::needless_range_loop)]
use crate::patch::WorldPatch;
use soc_matter::{MaterialTable, chem};
use soc_objects::PhysicalPart;

/// Signed (material, kg) terms of one reaction, to be booked in the mass ledger.
pub type ReactionTerms = Vec<(u16, f64)>;

/// Reactions a condition or fire step performed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ConditionOutcome {
    pub reactions: Vec<ReactionTerms>,
}

const STEFAN_BOLTZMANN: f64 = 5.670_374e-8;

/// Exact heat exchange between two bodies over `dt_s` through conductance `g_w_k`: both relax
/// exponentially toward their common temperature, so the exchange can never overshoot.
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
    // Never take more heat than the donor holds.
    if q > 0.0 { q.min(heat_b.max(0.0)) } else { q.max(-heat_a.max(0.0)) }
}

/// Surface conductance (W/K) between a part and the air around it: convection plus linearized
/// radiation, reduced by insulation.
pub fn surface_conductance_w_k(part: &PhysicalPart, air_temp_k: f64, wind_m_s: f64, insulation_r: f64) -> f64 {
    let t = f64::from(part.temp_k);
    let h_conv = 8.0 + 4.0 * wind_m_s.max(0.0);
    let h_rad = 0.9 * STEFAN_BOLTZMANN * (t * t + air_temp_k * air_temp_k) * (t + air_temp_k);
    (h_conv + h_rad) * part.surface_area_m2() / (1.0 + 3.0 * insulation_r.max(0.0))
}

/// Remove `kg` of the component in `slot` together with its proportional share of heat.
/// Returns the heat that left with it (J).
pub fn remove_component_with_heat(part: &mut PhysicalPart, slot: usize, kg: f64) -> f64 {
    let total = part.total_kg();
    if total <= 0.0 || slot >= 4 {
        return 0.0;
    }
    let kg = kg.clamp(0.0, part.comp_kg[slot]);
    let q = part.heat_j * kg / total;
    part.comp_kg[slot] -= kg;
    part.heat_j -= q;
    part.sync();
    q
}

/// Subsystem E: one unified condition and decay law for all matter (PRD 5.3).
/// Meat rotting, grain moulding, wood decaying, iron rusting, clay drying, firing and cooking all
/// come from this. Heat and water move between the part and its patch exactly; matter that rots
/// or rusts is booked as a reaction in the returned outcome.
pub fn update_part_condition(
    part: &mut PhysicalPart,
    patch: &mut WorldPatch,
    in_enclosure: bool,
    dt_s: f64,
    decay_rate_scale: f32,
    table: &MaterialTable,
) -> ConditionOutcome {
    let mut out = ConditionOutcome::default();
    if dt_s <= 0.0 || part.dry_kg() <= 0.0 {
        return out;
    }
    let dt_days = dt_s / 86_400.0;
    let primary = table.get(part.mix.primary_id());
    let rates = primary.condition_rates;
    let enclosure_r = if in_enclosure { 1.0 + f64::from(patch.enclosure_insulation_r) } else { 0.0 };
    let patch_t0 = patch.temp_k();
    let raining = (patch.air.rain_mm_hr > 0.0 || patch.air.snow_mm_hr > 0.0) && !in_enclosure;

    // Fast LIQSS quiescence path: inert mineral/metal parts at ambient temperature with no active
    // decay, corrosion, rain, or thermal transformation require O(0) work.
    let dry = part.dry_kg();
    let hyg = f64::from(rates.hygroscopic_rate_per_day);
    let absorb_cap = dry * (0.02 + 0.28 * hyg.min(1.0));
    let boiling = f64::from(patch.air.water_boiling_point_k());
    let t_part0 = f64::from(part.temp_k);
    let target = if t_part0 >= boiling {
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
        && (part.water_kg - target).abs() < 1e-5
    {
        return out;
    }

    let o2_fraction = patch.air.o2_fraction();

    // 1. Heat exchange with the surrounding air and ground (exact pairwise relaxation).
    let g = surface_conductance_w_k(part, patch_t0, f64::from(patch.air.wind_speed_m_s()), enclosure_r);
    let q = pair_exchange_j(part.heat_j, part.heat_capacity_j_k(), patch.heat_j, patch.heat_capacity_j_k(), g, dt_s);
    if q != 0.0 {
        part.heat_j += q;
        patch.heat_j -= q;
        part.sync();
    }

    // 2. Water: absorb from rain, standing water or humid air; dry by evaporation (latent heat).
    let t_part = f64::from(part.temp_k);
    let target = if t_part >= boiling {
        0.0
    } else if raining {
        absorb_cap
    } else {
        absorb_cap * f64::from(patch.air.humidity_0_1) * if in_enclosure { 0.65 } else { 1.0 }
    };
    let rate = if t_part >= boiling { 1.0 } else { ((hyg.max(0.05)) * dt_days * if t_part > 340.0 { 6.0 } else { 1.0 }).min(0.5) };
    let latent = chem::WATER_LATENT_J_PER_KG;
    let c_w = chem::WATER_SPECIFIC_HEAT;
    let mut water_moved = false;
    if part.water_kg > target {
        // Only matter above freezing can supply the heat of evaporation.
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

    // 3. Thermal chemical change (cooking, firing): history accumulates above the onset.
    let t_part = part.temp_k;
    if t_part >= rates.thermal_change_onset_k {
        let excess = (t_part - rates.thermal_change_onset_k) / 100.0;
        let d_hist = (f64::from(rates.thermal_change_rate_per_s) * f64::from(1.0 + excess) * dt_s).clamp(0.0, 0.5) as f32;
        part.temp_history += d_hist;
        part.chem_change = (part.chem_change + d_hist).clamp(0.0, 1.0);
        if t_part >= 345.0 {
            let kill = (dt_s as f32 * 0.02 * ((t_part - 340.0) / 30.0).clamp(0.2, 5.0)).clamp(0.0, 0.99);
            part.microbe_load *= 1.0 - kill;
        }
        // A fully fired component sinters into the harder material its properties lead to.
        if part.chem_change >= 1.0 {
            let mut changed = false;
            for slot in 0..4 {
                let from = part.mix.mat_ids[slot];
                let kg = part.comp_kg[slot];
                if from == 0 || kg <= 0.0 || t_part < table.get(from).condition_rates.thermal_change_onset_k {
                    continue;
                }
                if let Some(tf) = chem::sinter(table, from, kg)
                    && part.transmute(slot, kg, tf.to, tf.product_kg)
                {
                    part.heat_j = (part.heat_j + tf.heat_j).max(0.0);
                    patch.air.co2_kg += tf.volatile_co2_kg;
                    patch.ground.soil_water_kg += tf.volatile_h2o_kg;
                    out.reactions.push(vec![
                        (from, -kg),
                        (tf.to, tf.product_kg),
                        (chem::pool::CARBON_DIOXIDE, tf.volatile_co2_kg),
                        (chem::pool::WATER, tf.volatile_h2o_kg),
                    ]);
                    changed = true;
                }
            }
            if changed {
                part.chem_change = 0.0;
                part.sync();
            }
        }
    }

    // 4. Microbial growth and rot (peaks around 295-315 K when wet; halts when frozen or dry).
    if rates.decay_rate_per_day > 0.0 && part.temp_k > 274.0 && part.temp_k < 340.0 {
        let temp_opt = (1.0 - ((part.temp_k - 305.0).abs() / 35.0)).clamp(0.05, 1.0);
        let moist_factor = (part.moisture * 4.0).clamp(0.02, 1.0);
        let enclosure_shield = if in_enclosure { 0.45 } else { 1.0 };
        let growth = rates.decay_rate_per_day * temp_opt * moist_factor * enclosure_shield * decay_rate_scale * dt_days as f32;
        part.microbe_load = (part.microbe_load + growth).clamp(0.0, 3.0);
        part.chem_change = (part.chem_change + growth * 0.5).clamp(0.0, 1.0);
        // Heavily colonized matter is eaten by microbes: it rots into the soil.
        if part.microbe_load > 0.5 {
            let frac = (f64::from(part.microbe_load - 0.5) * 0.05 * f64::from(temp_opt) * dt_days).clamp(0.0, 0.5);
            for slot in 0..4 {
                let id = part.mix.mat_ids[slot];
                if id == 0 || part.comp_kg[slot] <= 0.0 || table.get(id).condition_rates.decay_rate_per_day <= 0.0 {
                    continue;
                }
                let kg = part.comp_kg[slot] * frac;
                if kg <= 1e-9 {
                    continue;
                }
                let q = remove_component_with_heat(part, slot, kg);
                patch.heat_j += q;
                let d = patch.decompose(id, kg, table);
                out.reactions.push(vec![
                    (id, -(d.input_kg - d.left_kg)),
                    (chem::pool::SOIL_ORGANIC, d.to_soil_kg),
                    (chem::pool::OXYGEN, -d.o2_kg),
                    (chem::pool::CARBON_DIOXIDE, d.co2_kg),
                    (chem::pool::WATER, d.h2o_kg),
                ]);
            }
        }
    }

    // 5. Corrosion: reducing metals take oxygen from moist air and become their oxide.
    if rates.corrosion_rate_per_day > 0.0 {
        let corr = f64::from(rates.corrosion_rate_per_day) * f64::from(part.moisture.max(0.02))
            * o2_fraction.clamp(0.0, 1.0)
            * f64::from(decay_rate_scale)
            * dt_days;
        part.chem_change = (part.chem_change + corr as f32).clamp(0.0, 1.0);
        part.fatigue_damage = (part.fatigue_damage + corr as f32 * 0.25).clamp(0.0, 1.0);
        for slot in 0..4 {
            let id = part.mix.mat_ids[slot];
            if id == 0 || part.comp_kg[slot] <= 0.0 {
                continue;
            }
            let kg = part.comp_kg[slot] * (corr * 0.05).min(0.5);
            if kg <= 1e-9 {
                continue;
            }
            let Some(c) = chem::corrode(table, id, kg) else { continue };
            if c.o2_kg > patch.air.o2_kg * 0.5 {
                continue;
            }
            if part.transmute(slot, kg, c.to, c.product_kg) {
                patch.air.o2_kg -= c.o2_kg;
                part.heat_j += c.heat_j;
                part.sync();
                out.reactions.push(vec![(id, -kg), (chem::pool::OXYGEN, -c.o2_kg), (c.to, c.product_kg)]);
            }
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
        let mut stored = PhysicalPart::new(PartId(1), MaterialMix::pure(33), geom, 1.0, 280.0);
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
        assert!(stored.effective_props(table).bio_utility > exposed.effective_props(table).bio_utility);
    }

    #[test]
    fn heating_meat_sterilizes_and_cooks_it_and_conserves_energy() {
        let table = MaterialTable::builtin().unwrap();
        let geom = PartGeometry::from_box_and_edge(0.1, 0.1, 0.04, 0.5, 5000.0, 1.0);
        let mut meat = PhysicalPart::new(PartId(1), MaterialMix::pure(31), geom, 0.5, 380.0);
        meat.microbe_load = 0.4;
        let raw_bio = meat.effective_props(table).bio_utility;
        let mut p = patch();
        p.heat_j = p.heat_capacity_j_k() * 400.0;
        p.sync();
        let e0 = meat.heat_j + meat.chemical_energy_j(table) + p.heat_j + p.latent_energy_j() + p.chemical_energy_j(table);
        for _ in 0..20 {
            let o = update_part_condition(&mut meat, &mut p, false, 30.0, 1.0, table);
            assert!(o.reactions.is_empty());
        }
        let e1 = meat.heat_j + meat.chemical_energy_j(table) + p.heat_j + p.latent_energy_j() + p.chemical_energy_j(table);
        assert!((e1 - e0).abs() < 1e-6 * e0, "energy drift {}", e1 - e0);
        assert!(meat.microbe_load < 0.05);
        assert!(meat.effective_props(table).bio_utility > raw_bio);
    }

    #[test]
    fn pair_exchange_never_overshoots() {
        let q = pair_exchange_j(1000.0 * 400.0, 1000.0, 1000.0 * 300.0, 1000.0, 1e9, 1e6);
        assert!((q + 50_000.0).abs() < 1e-6, "{q}");
    }
}
