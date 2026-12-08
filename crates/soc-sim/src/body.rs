//! Conserving body physics for humans (Subsystem I).
//!
//! Every function here moves matter and energy between a body and its patch exactly and returns
//! the reactions it performed so the engine can book them in the mass ledger.

use crate::human::{ASSIMILATION, CORE_SET_POINT_K, DIGESTION_TAU_S, HumanAgent, MUSCLE_EFFICIENCY, TISSUE, tissue_energy_j_per_kg};
use soc_matter::{MaterialTable, chem};
use soc_objects::PhysicalPart;
use soc_world::{ReactionTerms, WorldPatch, pair_exchange_j};

/// Oxidize body tissue releasing `energy_j` (J) as body heat. Oxygen comes from the patch air,
/// CO2 goes back to it, and metabolic water joins the body water. Returns the reaction and the
/// energy actually released (less when the body or the air runs out).
pub fn metabolize(h: &mut HumanAgent, patch: &mut WorldPatch, energy_j: f64, table: &MaterialTable) -> (Option<ReactionTerms>, f64) {
    if energy_j <= 0.0 || h.tissue_kg <= 0.0 {
        return (None, 0.0);
    }
    let e_t = tissue_energy_j_per_kg(table).max(1.0);
    let mut kg = (energy_j / e_t).min(h.tissue_kg);
    let o2_cap = patch.air.o2_kg * 0.5;
    let mut ox = chem::oxidize(kg, e_t);
    if ox.o2_kg > o2_cap {
        kg *= o2_cap / ox.o2_kg;
        ox = chem::oxidize(kg, e_t);
    }
    if kg <= 0.0 {
        return (None, 0.0);
    }
    h.tissue_kg -= kg;
    h.water_kg += ox.h2o_kg;
    h.heat_j += ox.heat_j;
    patch.air.o2_kg -= ox.o2_kg;
    patch.air.co2_kg += ox.co2_kg;
    patch.sync();
    h.sync(table);
    let mut terms: ReactionTerms = TISSUE.iter().map(|&(id, f)| (id, -kg * f)).collect();
    terms.push((chem::pool::OXYGEN, -ox.o2_kg));
    terms.push((chem::pool::CARBON_DIOXIDE, ox.co2_kg));
    terms.push((chem::pool::WATER, ox.h2o_kg));
    (Some(terms), ox.heat_j)
}

/// Do `work_j` of muscle work. The body burns `work_j / efficiency` of tissue energy; the share
/// that is not work stays as body heat, and the work itself is removed from the body so the
/// caller can deposit it where it lands (a struck stone, a drill spot, the ground underfoot).
/// Returns the reaction and the work actually delivered.
pub fn exert(h: &mut HumanAgent, patch: &mut WorldPatch, work_j: f64, table: &MaterialTable) -> (Option<ReactionTerms>, f64) {
    if work_j <= 0.0 {
        return (None, 0.0);
    }
    let strength = f64::from(h.traits.strength).max(0.3);
    let (terms, released) = metabolize(h, patch, work_j / (MUSCLE_EFFICIENCY * strength.min(1.0)), table);
    let work = (released * MUSCLE_EFFICIENCY * strength.min(1.0)).min(h.heat_j);
    h.heat_j -= work;
    h.sync(table);
    h.last_work_j += work as f32;
    h.fatigue_0_1 = (h.fatigue_0_1 + (work / 400_000.0) as f32).min(1.0);
    (terms, work)
}

/// Whether teeth can break a piece down: molars crush matter softer than about 2 Mohs that is not
/// tough and fibrous (wood, hide, sinew and fibre resist with tensile strength above ~20 MPa).
pub fn chewable(props: &soc_matter::MaterialProps) -> bool {
    props.hardness_mohs < 2.0 && props.tensile_mpa < 20.0
}

/// Whether a morsel tastes bitter or foul enough to be spat out: its toxicity-weighted share of
/// dry matter (from each material's negative biological value) exceeds a tenth.
pub fn tastes_bitter(part: &soc_objects::PhysicalPart, table: &MaterialTable) -> bool {
    let dry = part.dry_kg();
    if dry <= 0.0 {
        return false;
    }
    let bad: f64 = (0..4)
        .filter(|&s| part.mix.mat_ids[s] != 0)
        .map(|s| part.comp_kg[s] * f64::from(-table.get(part.mix.mat_ids[s]).props.bio_utility).max(0.0))
        .sum();
    bad / dry > 0.1
}

/// Outcome of eating a piece of matter.
#[derive(Debug, Default, Clone)]
pub struct Meal {
    /// Matter that passed through undigested (material, kg); the caller drops it on the patch.
    pub waste: Vec<(u16, f64)>,
    /// Digestible food energy taken in (J).
    pub food_energy_j: f64,
    /// Total mass of toxic matter swallowed weighted by its toxicity (kg).
    pub toxic_dose: f64,
}

/// Swallow `food` (material, kg) together with `water_kg` of water and `heat_j` of heat it held.
/// Digestibility comes from each material's biological value: the digestible share goes into the
/// gut (up to its room) to be absorbed over hours by [`digest`]; the indigestible share and
/// anything that does not fit pass through as waste.
pub fn eat(h: &mut HumanAgent, food: &[(u16, f64)], water_kg: f64, heat_j: f64, table: &MaterialTable) -> Meal {
    let mut meal = Meal::default();
    h.water_kg += water_kg.max(0.0);
    h.heat_j += heat_j.max(0.0);
    let mut room = h.gut_room_kg();
    for &(id, kg) in food {
        if kg <= 0.0 || id == 0 {
            continue;
        }
        let props = &table.get(id).props;
        let bio = f64::from(props.bio_utility);
        let dig = (kg * bio.clamp(0.0, 1.0)).min(room);
        if bio < 0.0 {
            meal.toxic_dose += kg * (-bio);
        }
        if dig > 0.0 {
            room -= dig;
            meal.food_energy_j += dig * chem::chemical_energy_j_per_kg(props);
            match h.gut.iter_mut().find(|g| g.0 == id) {
                Some(g) => g.1 += dig,
                None => h.gut.push((id, dig)),
            }
        }
        if kg - dig > 0.0 {
            meal.waste.push((id, kg - dig));
        }
    }
    if meal.food_energy_j > 0.0 {
        h.since_meal_s = 0.0;
    }
    h.sync(table);
    meal
}

/// Absorb part of the gut's contents over `dt_s`: the absorbed food becomes tissue at
/// [`ASSIMILATION`] of its energy and the rest is oxidized with the patch's oxygen as body heat.
pub fn digest(h: &mut HumanAgent, patch: &mut WorldPatch, dt_s: f64, table: &MaterialTable) -> Option<ReactionTerms> {
    if h.gut.is_empty() || dt_s <= 0.0 {
        return None;
    }
    let frac = 1.0 - (-dt_s / DIGESTION_TAU_S).exp();
    let digest: Vec<(u16, f64)> = h
        .gut
        .iter()
        .map(|&(id, kg)| (id, if kg < 1e-6 { kg } else { kg * frac }))
        .filter(|d| d.1 > 0.0)
        .collect();
    let m_f: f64 = digest.iter().map(|d| d.1).sum();
    if m_f <= 0.0 {
        return None;
    }
    let e_food: f64 = digest
        .iter()
        .map(|&(id, kg)| kg * chem::chemical_energy_j_per_kg(&table.get(id).props))
        .sum();
    let e_t = tissue_energy_j_per_kg(table).max(1.0);
    let room = (h.nominal_kg().0 * 1.35 - h.tissue_kg).max(0.0);
    let m_t = (ASSIMILATION * e_food / e_t).min(m_f).min(room);
    let heat = (e_food - m_t * e_t).max(0.0);
    let o2 = chem::oxygen_for_heat_kg(heat);
    if o2 > patch.air.o2_kg * 0.5 {
        // Cannot breathe enough to digest: it waits in the gut.
        return None;
    }
    for &(id, kg) in &digest {
        if let Some(g) = h.gut.iter_mut().find(|g| g.0 == id) {
            g.1 = (g.1 - kg).max(0.0);
        }
    }
    h.gut.retain(|g| g.1 > 0.0);
    let products = m_f - m_t + o2;
    let co2 = products * chem::CO2_PRODUCT_SHARE;
    let h2o = products - co2;
    h.tissue_kg += m_t;
    h.water_kg += h2o;
    h.heat_j += heat;
    patch.air.o2_kg -= o2;
    patch.air.co2_kg += co2;
    patch.sync();
    h.sync(table);
    let mut terms: ReactionTerms = digest.iter().map(|&(id, kg)| (id, -kg)).collect();
    for (id, f) in TISSUE {
        terms.push((id, m_t * f));
    }
    terms.push((chem::pool::OXYGEN, -o2));
    terms.push((chem::pool::CARBON_DIOXIDE, co2));
    terms.push((chem::pool::WATER, h2o));
    Some(terms)
}

/// Evaporate `kg` of body water into the patch air (breath and sweat). The latent heat is paid
/// from body heat; the water's sensible heat goes with it. Returns the mass evaporated.
pub fn evaporate(h: &mut HumanAgent, patch: &mut WorldPatch, kg: f64, table: &MaterialTable) -> f64 {
    let c = h.heat_capacity_j_k(table);
    if kg <= 0.0 || c <= 0.0 {
        return 0.0;
    }
    let t = h.heat_j / c;
    let per_kg = chem::WATER_SPECIFIC_HEAT * t + chem::WATER_LATENT_J_PER_KG;
    let kg = kg.min(h.water_kg).min(h.heat_j / per_kg).max(0.0);
    let sensible = kg * chem::WATER_SPECIFIC_HEAT * t;
    h.water_kg -= kg;
    h.heat_j -= sensible + kg * chem::WATER_LATENT_J_PER_KG;
    patch.add_vapor(kg, sensible);
    h.sync(table);
    kg
}

/// Pass `kg` of body water to the ground as urine (with its heat).
pub fn excrete_water(h: &mut HumanAgent, patch: &mut WorldPatch, kg: f64, table: &MaterialTable) -> f64 {
    let c = h.heat_capacity_j_k(table);
    let kg = kg.min(h.water_kg).max(0.0);
    if kg <= 0.0 || c <= 0.0 {
        return 0.0;
    }
    let q = kg * chem::WATER_SPECIFIC_HEAT * (h.heat_j / c);
    h.water_kg -= kg;
    h.heat_j -= q;
    patch.ground.soil_water_kg += kg;
    patch.add_heat(q);
    h.sync(table);
    kg
}

/// Drink up to `kg` of surface water from the patch. Returns the mass drunk.
pub fn drink_from_patch(h: &mut HumanAgent, patch: &mut WorldPatch, kg: f64, table: &MaterialTable) -> f64 {
    let (got, q) = patch.take_surface_water(kg);
    h.water_kg += got;
    h.heat_j += q;
    h.sync(table);
    got
}

/// Drink up to `kg` of free liquid held by a part (a vessel or a soaked object).
pub fn drink_from_part(h: &mut HumanAgent, part: &mut PhysicalPart, kg: f64, table: &MaterialTable) -> f64 {
    let kg = kg.min(part.free_liquid_kg()).max(0.0);
    if kg <= 0.0 {
        return 0.0;
    }
    let total = part.total_kg().max(1e-12);
    let q = part.heat_j * kg / total;
    part.water_kg -= kg;
    part.heat_j -= q;
    part.sync();
    h.water_kg += kg;
    h.heat_j += q;
    h.sync(table);
    kg
}

/// Effective thermal conductance (W/K) from the body core to the surrounding air.
/// Skin and fat give a resting conductance near 11 W/K for a nominal adult; wind and wet skin
/// raise it; worn covers and walls add series resistance (m^2 K / W).
pub fn core_to_air_conductance_w_k(h: &HumanAgent, wind_m_s: f64, wet: bool, cover_r: f64, cover_frac: f64, shelter_r: f64) -> f64 {
    let area = h.surface_area_m2();
    // Tissue resistance (core to skin): skin vessels open when warm (~0.04 m^2 K/W) and clamp shut
    // as the core cools (~0.13), before shivering starts.
    let constrict = ((CORE_SET_POINT_K - f64::from(h.body_temp_k)) / 0.3).clamp(0.0, 1.0);
    let r_tissue = 0.04 + 0.09 * constrict;
    let h_film = (9.0 + 4.5 * wind_m_s.max(0.0)) * if wet { 1.8 } else { 1.0 };
    let r_film = 1.0 / h_film;
    let r_bare = r_tissue + r_film + shelter_r;
    let r_covered = r_bare + cover_r;
    let g_bare = area / r_bare;
    let g_cov = area / r_covered;
    let f = cover_frac.clamp(0.0, 1.0);
    g_bare * (1.0 - f) + g_cov * f
}

/// Approximate the reduced exposure to outside air while sitting close to others.
pub(crate) fn huddle_resistance(pos: soc_core::WorldPos, others: impl Iterator<Item = soc_core::WorldPos>) -> f64 {
    let touching = others.filter(|other| other.layer == pos.layer && other.distance_2d_m(pos) <= 0.8).take(2).count();
    0.04 * touching as f64
}

/// Exchange heat between the body and the patch through conductance `g`.
pub fn exchange_with_patch(h: &mut HumanAgent, patch: &mut WorldPatch, g_w_k: f64, dt_s: f64, table: &MaterialTable) {
    let c_b = h.heat_capacity_j_k(table);
    let c_p = patch.heat_capacity_j_k();
    let q = pair_exchange_j(h.heat_j, c_b, patch.heat_j, c_p, g_w_k, dt_s);
    h.heat_j += q;
    patch.heat_j -= q;
    patch.sync();
    h.sync(table);
}

/// Exchange heat between the body and a part (radiant warmth of a fire, a hot stone in the hand).
/// Returns the heat that entered the body (J).
pub fn exchange_with_part(h: &mut HumanAgent, part: &mut PhysicalPart, g_w_k: f64, dt_s: f64, table: &MaterialTable) -> f64 {
    let c_b = h.heat_capacity_j_k(table);
    let c_p = part.heat_capacity_j_k();
    let q = pair_exchange_j(h.heat_j, c_b, part.heat_j, c_p, g_w_k, dt_s);
    h.heat_j += q;
    part.heat_j -= q;
    part.sync();
    h.sync(table);
    q
}

/// Thermoregulation power demand: shivering when cold (W of extra metabolism) and sweat rate when
/// hot (kg/s), from the gap between core and set point.
pub fn thermoregulation(h: &HumanAgent) -> (f64, f64) {
    let t = f64::from(h.body_temp_k);
    let size = h.size_factor();
    let shiver_w = if t < CORE_SET_POINT_K - 0.3 {
        ((CORE_SET_POINT_K - 0.3 - t) * 180.0).min(380.0) * size
    } else {
        0.0
    };
    let sweat_kg_s = if t > CORE_SET_POINT_K + 0.4 {
        ((t - CORE_SET_POINT_K - 0.4) * 1.5e-4).min(4.0e-4) * size
    } else {
        0.0
    };
    (shiver_w, sweat_kg_s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::human::{HumanSex, nominal_body_kg};
    use soc_core::{AgentId, Inventory, MassLedger, SplitMix64, WorldPos};
    use soc_world::FineRegion;

    fn setup() -> (HumanAgent, FineRegion, &'static MaterialTable) {
        let table = MaterialTable::builtin().unwrap();
        let mut rng = SplitMix64::new(9);
        let region = FineRegion::generate(4, 16.0, soc_core::ClimatePreset::Mild, 1.0, &mut rng);
        let h = HumanAgent::new_founder(AgentId::new(1), WorldPos::new(8.0, 8.0, 0), HumanSex::Female, SplitMix64::new(3), table);
        (h, region, table)
    }

    fn inv(h: &HumanAgent, p: &WorldPatch) -> Inventory {
        let mut i = Inventory::new();
        h.add_to_inventory(&mut i);
        p.add_to_inventory(&mut i);
        i
    }

    fn energy(h: &HumanAgent, p: &WorldPatch, table: &MaterialTable) -> f64 {
        h.stored_energy_j(table) + p.heat_j + p.latent_energy_j() + p.chemical_energy_j(table)
    }

    #[test]
    fn eating_drinking_metabolism_and_sweat_conserve_mass_and_energy() {
        let (mut h, mut region, table) = setup();
        let p = &mut region.patches[0];
        p.ground.standing_water_kg += 50.0;
        p.sync();
        let mut ledger = MassLedger::from_start(&inv(&h, p));
        let e0 = energy(&h, p, table);
        let food = [(33u16, 0.5), (36u16, 0.05)];
        // The food comes from outside the two-store system in this test: book it as boundary.
        for &(id, kg) in &food {
            ledger.boundary(id, kg);
        }
        let food_e: f64 = food.iter().map(|&(id, kg)| kg * chem::chemical_energy_j_per_kg(&table.get(id).props)).sum();
        let meal = eat(&mut h, &food, 0.0, 0.0, table);
        for &(id, kg) in &meal.waste {
            p.ground.add_deposit(id, kg);
        }
        assert!(meal.toxic_dose > 0.0);
        // Digestion is gradual: a third of a time constant absorbs only part of the meal.
        let t0 = h.body_temp_k;
        let mut r = digest(&mut h, p, 600.0, table).unwrap();
        ledger.react(&mut r);
        assert!(h.gut_kg() > 0.3, "most of the meal is still in the gut");
        assert!(h.body_temp_k - t0 < 0.5, "digestion heat is spread out");
        for _ in 0..48 {
            if let Some(mut r) = digest(&mut h, p, 1800.0, table) {
                ledger.react(&mut r);
            }
        }
        assert!(h.gut_kg() < 0.01);
        let (r, _) = metabolize(&mut h, p, 2.0e6, table);
        ledger.react(&mut r.unwrap());
        drink_from_patch(&mut h, p, 1.0, table);
        evaporate(&mut h, p, 0.3, table);
        excrete_water(&mut h, p, 0.2, table);
        exchange_with_patch(&mut h, p, 11.0, 3600.0, table);
        assert!(ledger.check(&inv(&h, p), 1e-9).is_none(), "{:?}", ledger.check(&inv(&h, p), 1e-9));
        let e1 = energy(&h, p, table);
        assert!((e1 - e0 - food_e).abs() < 1.0, "energy drift {}", e1 - e0 - food_e);
    }

    #[test]
    fn nominal_adult_resting_burn_takes_weeks_to_starve() {
        let (h, _, table) = setup();
        let (nt, _) = nominal_body_kg(h.traits.stature, h.age_days);
        let reserve_j = nt * (1.0 - crate::human::STARVATION_FLOOR) * tissue_energy_j_per_kg(table);
        let days = reserve_j / (crate::human::BASAL_POWER_W * 86_400.0);
        assert!((20.0..90.0).contains(&days), "starvation reserve {days} days");
    }
}
