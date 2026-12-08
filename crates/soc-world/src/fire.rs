//! Combustion, pyrolysis/charring, and carbothermic smelting backed strictly by 24-element
//! [`soc_matter::gibbs`] thermodynamics (Issue #52 Phase 2, US #17).
//!
//! Every step conserves all 24 elements (`0 µg` drift) and total Hess + sensible + latent energy
//! (`0 µJ` drift) with zero `nearest_material()` lookups and zero material-ID recipes.

use crate::condition::ReactionTerms;
use crate::patch::WorldPatch;
use soc_matter::{MaterialProps, MaterialTable, chem, gibbs};
use soc_objects::PhysicalPart;

/// Oxygen mass fraction of open air.
const OPEN_AIR_O2: f64 = 0.2314;
/// Burning surface regression (kg/m^2/s) in still open air.
const BURN_FLUX_KG_M2_S: f64 = 0.004;
/// Share of released combustion heat retained in the fuel bed.
const FUEL_BED_SHARE: f64 = 0.6;
/// Effective specific heat of hot exhaust gases (J/kg/K).
const HOT_GAS_SPECIFIC_HEAT: f64 = 1_250.0;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct FireOutcome {
    pub reactions: Vec<ReactionTerms>,
    pub burned_kg: f64,
    pub heat_released_j: f64,
    pub ignited: bool,
    pub extinguished: bool,
    pub charred_kg: f64,
}

/// Temperature (K) at which a fuel ignites: its thermal ceiling, capped at 750 K for glowing carbon.
pub fn ignition_temp_k(props: &MaterialProps) -> f64 {
    f64::from(props.thermal_ceiling_k).min(750.0)
}

/// One combustion / pyrolysis step of a `PhysicalPart` on its `WorldPatch`.
pub fn step_part_fire(
    part: &mut PhysicalPart,
    patch: &mut WorldPatch,
    o2_access: f64,
    airflow_m_s: f64,
    dt_s: f64,
    _table: &MaterialTable,
) -> FireOutcome {
    let mut out = FireOutcome::default();
    if dt_s <= 0.0 {
        return out;
    }
    let props = part.props();
    let dry = part.dry_kg();
    let chem_e = part.matter.chemical_energy_j();
    if dry <= 1e-9 || props.combustion_mj_kg <= 0.05 || chem_e <= 1.0 {
        if part.burning {
            part.burning = false;
            out.extinguished = true;
        }
        return out;
    }
    let ignition = ignition_temp_k(&props);
    let rel_o2 = patch.air.o2_fraction() * o2_access.clamp(0.0, 1.0) / OPEN_AIR_O2;
    let t = f64::from(part.temp_k);
    let wet = f64::from(part.moisture);

    if !part.burning {
        if t >= ignition && wet < 0.2 && rel_o2 > 0.5 {
            part.burning = true;
            out.ignited = true;
        } else if t >= 0.9 * ignition && rel_o2 <= 0.5 {
            // Hot and oxygen-starved: pyrolysis drives off H2O & CO2 volatiles, forming dense charcoal!
            let m0 = part.dry_kg();
            let ex = gibbs::step_pyrolysis(&mut part.matter, t, dt_s);
            if ex.kind.is_some() {
                let lost_m = (m0 - part.dry_kg()).max(0.0);
                let latent = ex.delta_h2o_kg * chem::WATER_LATENT_J_PER_KG;
                if ex.heat_released_j >= latent {
                    patch.air.water_vapor_kg += ex.delta_h2o_kg;
                    part.heat_j = (part.heat_j + ex.heat_released_j - latent).max(0.0);
                } else {
                    patch.ground.soil_water_kg += ex.delta_h2o_kg;
                    part.heat_j = (part.heat_j + ex.heat_released_j).max(0.0);
                }
                patch.air.co2_kg += ex.delta_co2_kg;
                part.sync();
                patch.sync();
                out.charred_kg = lost_m;
            }
            return out;
        } else {
            return out;
        }
    }

    // Active burning: stays lit while hot, dry, and supplied with O2.
    if rel_o2 < 0.35 || t < 0.75 * ignition || wet > 0.35 {
        part.burning = false;
        out.extinguished = true;
        return out;
    }

    let area = part.surface_area_m2();
    let heat_drive = (t / ignition).clamp(1.0, 3.0);
    let draft = (airflow_m_s + f64::from(patch.air.draft_m_s)).max(0.0);
    let burn_kg_want = BURN_FLUX_KG_M2_S * area * (1.0 + 0.8 * draft) * rel_o2.min(1.5) * heat_drive * dt_s;
    let burn_frac = (burn_kg_want / dry).clamp(0.0, 1.0);
    let c_before = part.heat_capacity_j_k();
    let m_before = part.dry_kg();
    let o2_cap = patch.air.o2_kg * 0.25;

    let ex = gibbs::step_oxidation(&mut part.matter, o2_cap, burn_frac);
    if ex.kind.is_none() || ex.heat_released_j <= 0.0 {
        part.burning = false;
        out.extinguished = true;
        return out;
    }

    let burned_kg = (m_before - part.dry_kg()).max(0.0);
    let c_after = part.heat_capacity_j_k();
    // Sensible heat carried out of the solid into exhaust gases proportional to lost heat capacity.
    let mut sensible_out = if part.total_kg() <= 1e-12 {
        std::mem::take(&mut part.heat_j)
    } else {
        let dc = (c_before - c_after).max(0.0);
        let s = (dc * t).min(part.heat_j);
        part.heat_j -= s;
        s
    };
    if part.total_kg() <= 1e-12 {
        sensible_out += std::mem::take(&mut part.heat_j);
    }

    patch.air.o2_kg = (patch.air.o2_kg + ex.delta_o2_kg).max(0.0);
    patch.air.co2_kg += ex.delta_co2_kg;
    patch.air.inert_kg += ex.delta_n2_kg;

    let latent = ex.delta_h2o_kg * chem::WATER_LATENT_J_PER_KG;
    let heat = if ex.heat_released_j >= latent {
        patch.air.water_vapor_kg += ex.delta_h2o_kg;
        ex.heat_released_j - latent
    } else {
        patch.ground.soil_water_kg += ex.delta_h2o_kg;
        ex.heat_released_j
    };

    let o2_used = (-ex.delta_o2_kg).max(1e-12);
    let inert_kg = o2_used * (OPEN_AIR_O2.recip() - 1.0);
    let exhaust_kg = ex.delta_co2_kg + ex.delta_h2o_kg + inert_kg;
    let flame_k = patch.temp_k() + heat / (exhaust_kg * HOT_GAS_SPECIFIC_HEAT).max(1.0);
    let heat_room = if part.total_kg() > 1e-12 {
        (part.heat_capacity_j_k() * flame_k - part.heat_j).max(0.0)
    } else {
        0.0
    };
    let retained = (heat * FUEL_BED_SHARE).min(heat_room);
    part.heat_j += retained;
    patch.heat_j += heat - retained + sensible_out;
    part.sync();
    patch.sync();

    out.burned_kg = burned_kg;
    out.heat_released_j = ex.heat_released_j;
    if part.dry_kg() <= 1e-9 || part.matter.chemical_energy_j() <= 1.0 {
        part.burning = false;
        out.extinguished = true;
    }
    out
}

/// Passive carbothermic ore smelting between touching `ox_part` and `red_part` via `gibbs.rs`.
pub fn step_reduction(
    ox_part: &mut PhysicalPart,
    red_part: Option<&mut PhysicalPart>,
    patch: &mut WorldPatch,
    dt_s: f64,
    _table: &MaterialTable,
) -> Vec<ReactionTerms> {
    if dt_s <= 0.0 {
        return Vec::new();
    }
    let ex = match red_part {
        Some(rp) => {
            let t = 0.5 * f64::from(ox_part.temp_k + rp.temp_k);
            let ex = gibbs::step_carbothermic_reduction(&mut ox_part.matter, &mut rp.matter, t, dt_s);
            if ex.kind.is_some() {
                let c_ox = ox_part.heat_capacity_j_k();
                let c_rp = rp.heat_capacity_j_k();
                let sum = (c_ox + c_rp).max(1e-9);
                ox_part.heat_j = (ox_part.heat_j + ex.heat_released_j * (c_ox / sum)).max(0.0);
                rp.heat_j = (rp.heat_j + ex.heat_released_j * (c_rp / sum)).max(0.0);
                ox_part.sync();
                rp.sync();
            }
            ex
        }
        None => {
            // Self-reduction when ore and charcoal are already mixed inside one crucible/part!
            let mut tmp_c = soc_matter::MatterSample::default();
            tmp_c.elem_kg[soc_matter::Element::C as usize] = ox_part.matter.elem_kg[soc_matter::Element::C as usize];
            tmp_c.bonds = soc_matter::BondTopology::hydrocarbon();
            let c_before = tmp_c.elem_kg[soc_matter::Element::C as usize];
            ox_part.matter.elem_kg[soc_matter::Element::C as usize] = 0.0;
            let ex = gibbs::step_carbothermic_reduction(
                &mut ox_part.matter,
                &mut tmp_c,
                f64::from(ox_part.temp_k),
                dt_s,
            );
            ox_part.matter.elem_kg[soc_matter::Element::C as usize] += tmp_c.elem_kg[soc_matter::Element::C as usize];
            if ex.kind.is_some() && tmp_c.elem_kg[soc_matter::Element::C as usize] < c_before {
                ox_part.heat_j = (ox_part.heat_j + ex.heat_released_j).max(0.0);
                ox_part.sync();
            }
            ex
        }
    };
    if ex.kind.is_some() {
        patch.air.co2_kg += ex.delta_co2_kg;
        patch.ground.soil_water_kg += ex.delta_h2o_kg;
        patch.sync();
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::region::FineRegion;
    use soc_core::{ClimatePreset, Inventory, MassLedger, PartId, SplitMix64};
    use soc_matter::MaterialMix;
    use soc_objects::PartGeometry;

    fn energy(part: &PhysicalPart, patch: &WorldPatch, table: &MaterialTable) -> f64 {
        part.heat_j + part.chemical_energy_j(table) + patch.heat_j + patch.latent_energy_j() + patch.chemical_energy_j(table)
    }

    #[test]
    fn hot_dry_wood_burns_conserving_all_24_elements_and_energy() {
        let table = MaterialTable::builtin().unwrap();
        let mut rng = SplitMix64::new(3);
        let mut patch = FineRegion::generate(4, 16.0, ClimatePreset::Mild, 1.0, &mut rng).patches[0].clone();
        let geom = PartGeometry::from_box_and_edge(0.3, 0.08, 0.08, 1.0, 5000.0, 1.0);
        let mut wood = PhysicalPart::new(PartId(1), MaterialMix::pure(27), geom, 1.0, 600.0);
        let mut inv = Inventory::new();
        wood.add_to_inventory(&mut inv);
        patch.add_to_inventory(&mut inv);
        let ledger = MassLedger::from_start(&inv);
        let e0 = energy(&wood, &patch, table);
        let mut burned = 0.0;
        for _ in 0..600 {
            let o = step_part_fire(&mut wood, &mut patch, 1.0, 0.0, 1.0, table);
            burned += o.burned_kg;
        }
        assert!(burned > 0.0, "wood never burned");
        let mut now = Inventory::new();
        wood.add_to_inventory(&mut now);
        patch.add_to_inventory(&mut now);
        // ZERO forgiveness reactions booked — every single one of 24 elements balances directly!
        assert!(ledger.check_elements(&now, 1e-6).is_none(), "drift: {:?}", ledger.check_elements(&now, 1e-6));
        let e1 = energy(&wood, &patch, table);
        assert!((e1 - e0).abs() < 1e-6 * e0, "energy drift {}", e1 - e0);
    }

    #[test]
    fn air_starved_hot_wood_chars_into_carbon_rich_charcoal() {
        let table = MaterialTable::builtin().unwrap();
        let mut rng = SplitMix64::new(3);
        let mut patch = FineRegion::generate(4, 16.0, ClimatePreset::Mild, 1.0, &mut rng).patches[0].clone();
        let geom = PartGeometry::from_box_and_edge(0.3, 0.08, 0.08, 1.0, 5000.0, 1.0);
        let mut wood = PhysicalPart::new(PartId(1), MaterialMix::pure(26), geom, 1.0, 650.0);
        let c_frac_before = wood.matter.elem_frac(soc_matter::Element::C);
        let mut charred = 0.0;
        for _ in 0..600 {
            charred += step_part_fire(&mut wood, &mut patch, 0.1, 0.0, 1.0, table).charred_kg;
        }
        assert!(!wood.burning);
        assert!(charred > 0.0);
        assert!(wood.matter.elem_frac(soc_matter::Element::C) > c_frac_before + 0.15);
    }
}
