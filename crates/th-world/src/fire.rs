// Parallel fixed-size arrays (mat_ids, comp_kg) are indexed together.
#![allow(clippy::needless_range_loop)]
//! Combustion, charring, and smelting of real parts (PRD 5.3 Subsystem D; materials_spec rules).
//!
//! Nothing here names a material. A component burns because its properties say it stores
//! chemical energy and its temperature passed its ignition point with oxygen around; it chars
//! because it was that hot while starved of oxygen; an oxide gives up its oxygen to a reducer
//! because the etching/refining rule says their Rx gap and temperature drive the reaction.

use crate::condition::{ReactionTerms, remove_component_with_heat};
use crate::patch::WorldPatch;
use th_materials::{MaterialTable, chem, rules};
use th_objects::PhysicalPart;

/// Oxygen mass fraction of open air.
const OPEN_AIR_O2: f64 = 0.2314;
/// Burning surface regression (kg/m^2/s) in still open air.
const BURN_FLUX_KG_M2_S: f64 = 0.004;
/// Share of released combustion heat that stays in the fuel bed (the rest heats the air).
const FUEL_BED_SHARE: f64 = 0.6;
/// Effective specific heat of hot combustion products and entrained nitrogen (J/kg/K).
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

/// Temperature (K) at which a fuel component ignites: its thermal ceiling, but glowing fuels that
/// never melt (very high ceilings) still catch once they glow.
pub fn ignition_temp_k(props: &th_materials::MaterialProps) -> f64 {
    f64::from(props.thermal_ceiling_k).min(750.0)
}

fn fuel_slots(part: &PhysicalPart, table: &MaterialTable) -> FuelSlots {
    let mut v = FuelSlots::default();
    for slot in 0..4 {
        let id = part.mix.mat_ids[slot];
        if id == 0 || part.comp_kg[slot] <= 0.0 {
            continue;
        }
        let props = &table.get(id).props;
        if props.combustion_mj_kg > 0.0 {
            v.slots[v.n] = (slot, part.comp_kg[slot], ignition_temp_k(props));
            v.n += 1;
        }
    }
    v
}

/// The burnable components of a part, (slot, kg, ignition K), without allocating: every object
/// is checked for fire every step.
#[derive(Default)]
struct FuelSlots {
    slots: [(usize, f64, f64); 4],
    n: usize,
}

impl FuelSlots {
    fn iter(&self) -> std::slice::Iter<'_, (usize, f64, f64)> {
        self.slots[..self.n].iter()
    }
}

/// One combustion/charring step of a part on its patch. `o2_access` (0..1) is how freely air
/// reaches the part (1 in the open, lower when sealed inside an enclosure or buried);
/// `airflow_m_s` is forced draft from bellows or a tuyere.
pub fn step_part_fire(
    part: &mut PhysicalPart,
    patch: &mut WorldPatch,
    o2_access: f64,
    airflow_m_s: f64,
    dt_s: f64,
    table: &MaterialTable,
) -> FireOutcome {
    let mut out = FireOutcome::default();
    if dt_s <= 0.0 {
        return out;
    }
    let fuels = fuel_slots(part, table);
    let fuel_kg: f64 = fuels.iter().map(|f| f.1).sum();
    if fuel_kg <= 1e-9 {
        if part.burning {
            part.burning = false;
            out.extinguished = true;
        }
        return out;
    }
    let ignition = fuels.iter().map(|f| f.2).fold(f64::INFINITY, f64::min);
    let rel_o2 = patch.air.o2_fraction() * o2_access.clamp(0.0, 1.0) / OPEN_AIR_O2;
    let t = f64::from(part.temp_k);
    let wet = f64::from(part.moisture);

    if !part.burning {
        if t >= ignition && wet < 0.2 && rel_o2 > 0.5 {
            part.burning = true;
            out.ignited = true;
        } else if t >= 0.9 * ignition && rel_o2 <= 0.5 {
            // Hot but starved of air: volatiles cook off and the fuel chars.
            for &(slot, kg, _) in fuels.iter() {
                let from = part.mix.mat_ids[slot];
                let take = kg * (5e-4 * dt_s).min(0.5);
                if take <= 1e-9 {
                    continue;
                }
                let Some(tf) = chem::pyrolyze(table, from, take) else { continue };
                if part.transmute(slot, take, tf.to, tf.product_kg) {
                    let latent = tf.volatile_h2o_kg * chem::WATER_LATENT_J_PER_KG;
                    if tf.heat_j >= latent {
                        patch.air.water_vapor_kg += tf.volatile_h2o_kg;
                        part.heat_j += tf.heat_j - latent;
                    } else {
                        patch.ground.soil_water_kg += tf.volatile_h2o_kg;
                        part.heat_j = (part.heat_j + tf.heat_j).max(0.0);
                    }
                    patch.air.co2_kg += tf.volatile_co2_kg;
                    part.sync();
                    out.charred_kg += take;
                    out.reactions.push(vec![
                        (from, -take),
                        (tf.to, tf.product_kg),
                        (chem::pool::CARBON_DIOXIDE, tf.volatile_co2_kg),
                        (chem::pool::WATER, tf.volatile_h2o_kg),
                    ]);
                }
            }
            patch.sync();
            return out;
        } else {
            return out;
        }
    }

    // Burning: stays lit while hot, dry, and fed with oxygen.
    if rel_o2 < 0.35 || t < 0.75 * ignition || wet > 0.35 {
        part.burning = false;
        out.extinguished = true;
        return out;
    }
    let area = part.surface_area_m2();
    let heat_drive = (t / ignition).clamp(1.0, 3.0);
    let burn = BURN_FLUX_KG_M2_S * area * (1.0 + 0.8 * airflow_m_s.max(0.0)) * rel_o2.min(1.5) * heat_drive * dt_s;
    let burn_fraction = (burn / fuel_kg).min(1.0);
    for &(slot, kg, _) in fuels.iter() {
        let id = part.mix.mat_ids[slot];
        let share = burn_fraction * kg;
        if share <= 1e-12 {
            continue;
        }
        let e = chem::chemical_energy_j_per_kg(&table.get(id).props);
        let mut ox = chem::oxidize(share, e);
        // Oxygen the patch can supply this step bounds the burn.
        let o2_cap = patch.air.o2_kg * 0.2;
        if ox.o2_kg > o2_cap {
            let scale = o2_cap / ox.o2_kg;
            ox = chem::oxidize(share * scale, e);
        }
        if ox.fuel_kg <= 1e-12 {
            continue;
        }
        let (_, mut sensible) = part.take_component(slot, ox.fuel_kg);
        if part.total_kg() == 0.0 {
            sensible += std::mem::take(&mut part.heat_j);
        }
        patch.air.o2_kg -= ox.o2_kg;
        patch.air.co2_kg += ox.co2_kg;
        let latent = ox.h2o_kg * chem::WATER_LATENT_J_PER_KG;
        let heat = if ox.heat_j >= latent {
            patch.air.water_vapor_kg += ox.h2o_kg;
            ox.heat_j - latent
        } else {
            patch.ground.soil_water_kg += ox.h2o_kg;
            ox.heat_j
        };
        // Consumed fuel carries sensible heat into the exhaust. The remaining fuel cannot
        // absorb more combustion heat than would bring it to the flame temperature.
        let inert_kg = ox.o2_kg * (OPEN_AIR_O2.recip() - 1.0);
        let exhaust_kg = ox.co2_kg + ox.h2o_kg + inert_kg;
        let flame_k = patch.temp_k() + heat / (exhaust_kg * HOT_GAS_SPECIFIC_HEAT);
        let heat_room = if part.total_kg() > 0.0 {
            (part.heat_capacity_j_k() * flame_k - part.heat_j).max(0.0)
        } else {
            0.0
        };
        let retained = (heat * FUEL_BED_SHARE).min(heat_room);
        part.heat_j += retained;
        patch.heat_j += heat - retained + sensible;
        part.sync();
        out.burned_kg += ox.fuel_kg;
        out.heat_released_j += ox.heat_j;
        out.reactions.push(vec![
            (id, -ox.fuel_kg),
            (chem::pool::OXYGEN, -ox.o2_kg),
            (chem::pool::CARBON_DIOXIDE, ox.co2_kg),
            (chem::pool::WATER, ox.h2o_kg),
        ]);
    }
    part.sync();
    patch.sync();
    if fuel_slots(part, table).iter().map(|f| f.1).sum::<f64>() <= 1e-9 {
        part.burning = false;
        out.extinguished = true;
    }
    out
}

/// Etching/refining rule between two components in contact (the same part, or two touching
/// parts): an oxide-like solid gives its oxygen to a reducing one at a rate set by their Rx gap
/// and temperature. The metal forms in the oxidizer's part; the reducer's mass is consumed.
/// Returns the booked reactions.
pub fn step_reduction(
    ox_part: &mut PhysicalPart,
    red_part: Option<&mut PhysicalPart>,
    patch: &mut WorldPatch,
    dt_s: f64,
    table: &MaterialTable,
) -> Vec<ReactionTerms> {
    let mut reactions = Vec::new();
    if dt_s <= 0.0 {
        return reactions;
    }
    // Snapshot the reducer slots.
    let same = red_part.is_none();
    let mut red_owned = red_part;
    for ox_slot in 0..4 {
        let ox_id = ox_part.mix.mat_ids[ox_slot];
        if ox_id == 0 || ox_part.comp_kg[ox_slot] <= 0.0 {
            continue;
        }
        let ox_props = table.get(ox_id).props;
        if ox_props.rx_polarity <= 0.0 {
            continue;
        }
        for red_slot in 0..4 {
            let (red_id, red_kg, red_temp) = match red_owned.as_deref() {
                Some(r) => (r.mix.mat_ids[red_slot], r.comp_kg[red_slot], r.temp_k),
                None => (ox_part.mix.mat_ids[red_slot], ox_part.comp_kg[red_slot], ox_part.temp_k),
            };
            if red_id == 0 || red_kg <= 0.0 || (same && red_slot == ox_slot) {
                continue;
            }
            let red_props = table.get(red_id).props;
            let t = 0.5 * (ox_part.temp_k + red_temp);
            let rate = rules::rx_reaction_rate(&ox_props, &red_props, t);
            if rate <= 0.0 {
                continue;
            }
            let kg_ox = ox_part.comp_kg[ox_slot] * (2e-4 * f64::from(rate) * dt_s).min(0.5);
            if kg_ox <= 1e-9 {
                continue;
            }
            let Some(r) = chem::reduce(table, ox_id, red_id, kg_ox) else { continue };
            let scale = if r.reducer_kg > red_kg { red_kg / r.reducer_kg } else { 1.0 };
            let Some(r) = (if scale < 1.0 { chem::reduce(table, ox_id, red_id, kg_ox * scale) } else { Some(r) }) else {
                continue;
            };
            // Endothermic reductions need the heat to be there.
            if r.heat_j < 0.0 && ox_part.heat_j + r.heat_j < ox_part.heat_capacity_j_k() * f64::from(t) * 0.5 {
                continue;
            }
            if !ox_part.can_absorb(&th_objects::PartSlice {
                comp: [(r.product, r.product_kg), (0, 0.0), (0, 0.0), (0, 0.0)],
                ..Default::default()
            }) && ox_part.comp_kg[ox_slot] > r.oxidizer_kg
            {
                continue;
            }
            // Consume the reducer (its heat comes along into the oxidizer's part).
            let q = match red_owned.as_deref_mut() {
                Some(rp) => remove_component_with_heat(rp, red_slot, r.reducer_kg),
                None => {
                    ox_part.comp_kg[red_slot] -= r.reducer_kg.min(ox_part.comp_kg[red_slot]);
                    0.0
                }
            };
            if !ox_part.transmute(ox_slot, r.oxidizer_kg, r.product, r.product_kg) {
                // Put the reducer back exactly where it came from.
                match red_owned.as_deref_mut() {
                    Some(rp) => {
                        rp.comp_kg[red_slot] += r.reducer_kg;
                        rp.heat_j += q;
                        rp.sync();
                    }
                    None => ox_part.comp_kg[red_slot] += r.reducer_kg,
                }
                ox_part.sync();
                continue;
            }
            ox_part.heat_j = (ox_part.heat_j + q + r.heat_j).max(0.0);
            ox_part.sync();
            patch.air.co2_kg += r.co2_kg;
            reactions.push(vec![
                (ox_id, -r.oxidizer_kg),
                (red_id, -r.reducer_kg),
                (r.product, r.product_kg),
                (chem::pool::CARBON_DIOXIDE, r.co2_kg),
            ]);
        }
    }
    patch.sync();
    reactions
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::region::FineRegion;
    use th_core::{ClimatePreset, Inventory, MassLedger, PartId, SplitMix64};
    use th_materials::MaterialMix;
    use th_objects::PartGeometry;

    fn energy(part: &PhysicalPart, patch: &WorldPatch, table: &MaterialTable) -> f64 {
        part.heat_j + part.chemical_energy_j(table) + patch.heat_j + patch.latent_energy_j() + patch.chemical_energy_j(table)
    }

    #[test]
    fn hot_dry_wood_burns_conserving_mass_and_energy() {
        let table = MaterialTable::builtin().unwrap();
        let mut rng = SplitMix64::new(3);
        let mut patch = FineRegion::generate(4, 16.0, ClimatePreset::Mild, 1.0, &mut rng).patches[0].clone();
        let geom = PartGeometry::from_box_and_edge(0.3, 0.08, 0.08, 1.0, 5000.0, 1.0);
        let mut wood = PhysicalPart::new(PartId(1), MaterialMix::pure(27), geom, 1.0, 600.0);
        let mut inv = Inventory::new();
        wood.add_to_inventory(&mut inv);
        patch.add_to_inventory(&mut inv);
        let mut ledger = MassLedger::from_start(&inv);
        let e0 = energy(&wood, &patch, table);
        let mut burned = 0.0;
        for _ in 0..600 {
            let o = step_part_fire(&mut wood, &mut patch, 1.0, 0.0, 1.0, table);
            for mut r in o.reactions {
                ledger.react(&mut r);
            }
            burned += o.burned_kg;
        }
        assert!(burned > 0.0, "wood never burned");
        let mut now = Inventory::new();
        wood.add_to_inventory(&mut now);
        patch.add_to_inventory(&mut now);
        assert!(ledger.check(&now, 1e-6).is_none());
        let e1 = energy(&wood, &patch, table);
        assert!((e1 - e0).abs() < 1e-6 * e0, "energy drift {}", e1 - e0);
    }

    #[test]
    fn air_starved_hot_wood_chars_instead_of_burning() {
        let table = MaterialTable::builtin().unwrap();
        let mut rng = SplitMix64::new(3);
        let mut patch = FineRegion::generate(4, 16.0, ClimatePreset::Mild, 1.0, &mut rng).patches[0].clone();
        let geom = PartGeometry::from_box_and_edge(0.3, 0.08, 0.08, 1.0, 5000.0, 1.0);
        let mut wood = PhysicalPart::new(PartId(1), MaterialMix::pure(26), geom, 1.0, 650.0);
        let mut charred = 0.0;
        for _ in 0..600 {
            charred += step_part_fire(&mut wood, &mut patch, 0.1, 0.0, 1.0, table).charred_kg;
        }
        assert!(!wood.burning);
        assert!(charred > 0.0);
        assert!(wood.mix.mat_ids.iter().any(|&id| id != 26 && id != 0));
    }

    #[test]
    fn nearly_consumed_fuel_sheds_excess_heat_to_the_patch() {
        let table = MaterialTable::builtin().unwrap();
        let mut rng = SplitMix64::new(3);
        let mut patch = FineRegion::generate(4, 16.0, ClimatePreset::Mild, 1.0, &mut rng).patches[0].clone();
        let geom = PartGeometry::from_box_and_edge(0.3, 0.08, 0.08, 1.0, 5000.0, 1.0);
        let mut wood = PhysicalPart::new(PartId(1), MaterialMix::pure(27), geom, 1.0, 700.0);
        let e0 = energy(&wood, &patch, table);
        let flux = BURN_FLUX_KG_M2_S * wood.surface_area_m2()
            * (700.0 / ignition_temp_k(&table.get(27).props)).clamp(1.0, 3.0)
            * (patch.air.o2_fraction() / OPEN_AIR_O2).min(1.5);
        let out = step_part_fire(&mut wood, &mut patch, 1.0, 0.0, 0.9999 / flux, table);
        assert!((out.burned_kg - 0.9999).abs() < 1e-8);
        assert!(wood.temp_k < 3_000.0, "remaining fuel reached {} K", wood.temp_k);
        assert!((energy(&wood, &patch, table) - e0).abs() < 1e-4);
        let exhausted = step_part_fire(&mut wood, &mut patch, 1.0, 0.0, 60.0, table);
        assert!(exhausted.extinguished);
        assert_eq!(wood.heat_j, 0.0);
        assert!((energy(&wood, &patch, table) - e0).abs() < 1e-4);
    }
}
