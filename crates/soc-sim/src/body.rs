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
    let mut terms: ReactionTerms = Vec::with_capacity(TISSUE.len() + 3);
    for &(id, f) in &TISSUE {
        terms.push((id, -kg * f));
    }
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
    // During sustained muscle work, the body sheds excess waste heat above 311.0 K to ambient air
    // and via evaporative sweat (conserving every joule into `patch`).
    if h.body_temp_k > 311.0 {
        let c_b = h.heat_capacity_j_k(table);
        let excess_j = (f64::from(h.body_temp_k) - 310.8) * c_b;
        let air_k = patch.temp_k();
        if air_k < 310.8 {
            let shed = (excess_j * 0.85).min(h.heat_j);
            h.heat_j -= shed;
            patch.heat_j += shed;
            patch.sync();
            h.sync(table);
        } else {
            let sweat_kg = (excess_j / chem::WATER_LATENT_J_PER_KG).min(h.water_kg * 0.05);
            evaporate(h, patch, sweat_kg, table);
        }
    }
    h.last_work_j += work as f32;
    h.fatigue_0_1 = (h.fatigue_0_1 + (work / 400_000.0) as f32).min(1.0);
    (terms, work)
}

/// Whether teeth can break a piece down: molars crush matter softer than about 2 Mohs that is not
/// tough and fibrous (wood, hide, sinew and fibre resist with tensile strength above ~20 MPa).
pub fn chewable(props: &soc_matter::MaterialProps) -> bool {
    props.hardness_mohs < 2.0 && props.tensile_mpa < 20.0
}

/// Whether a morsel tastes bitter or foul enough to be spat out: negative bio-utility.
pub fn tastes_bitter(part: &soc_objects::PhysicalPart, _table: &MaterialTable) -> bool {
    part.dry_kg() > 0.0 && part.props().bio_utility < -0.1
}

/// Outcome of eating a piece of matter.
#[derive(Debug, Default, Clone)]
pub struct Meal {
    /// Legacy archetype waste (material, kg).
    pub waste: Vec<(u16, f64)>,
    /// Conserved 24-element indigestible waste from a `PartSlice` (dropped directly to patch loose_matter).
    pub waste_matter: soc_matter::MatterSample,
    /// Digestible food energy taken in (J).
    pub food_energy_j: f64,
    /// Total mass of toxic matter swallowed weighted by its toxicity (kg).
    pub toxic_dose: f64,
}

/// Swallow a conserved 24-element [`soc_objects::PartSlice`] into `gut_matter` up to `room_kg`,
/// returning any indigestible fraction in `meal.waste_matter` (`0 µg` drift!).
pub fn eat_slice_with_room(
    h: &mut HumanAgent,
    mut slice: soc_objects::PartSlice,
    room_kg: f64,
    table: &MaterialTable,
) -> Meal {
    let mut meal = Meal::default();
    h.water_kg += slice.water_kg.max(0.0);
    h.heat_j += slice.heat_j.max(0.0);
    let dry = slice.dry_kg();
    if dry <= 0.0 {
        h.sync(table);
        return meal;
    }
    let props = slice.matter.derive_props();
    let bio = f64::from(props.bio_utility);
    if bio < 0.0 {
        meal.toxic_dose += dry * (-bio);
    }
    let dig_kg = (dry * bio.clamp(0.0, 1.0)).min(room_kg.max(0.0));
    let dig_frac = (dig_kg / dry).clamp(0.0, 1.0);
    if dig_frac > 0.0 {
        let dig = slice.matter.split_fraction(dig_frac);
        meal.food_energy_j += dig.chemical_energy_j();
        if h.gut_matter.total_kg() <= 1e-15 {
            h.gut_matter = dig;
            h.gut_matter.enthalpy_j = 0.0;
        } else {
            let mut d = dig;
            d.enthalpy_j = 0.0;
            h.gut_matter.merge_from(&d);
        }
        h.since_meal_s = 0.0;
    }
    if slice.matter.total_kg() > 0.0 {
        meal.waste_matter = slice.matter;
        meal.waste_matter.enthalpy_j = 0.0;
    }
    h.sync(table);
    meal
}

/// Swallow `food` (material, kg) together with `water_kg` of water and `heat_j` of heat it held.
/// Digestibility comes from each material's biological value: the digestible share goes into the
/// gut (up to its room) to be absorbed over hours by [`digest`]; the indigestible share and
/// anything that does not fit pass through as waste.
pub fn eat(h: &mut HumanAgent, food: &[(u16, f64)], water_kg: f64, heat_j: f64, table: &MaterialTable) -> Meal {
    eat_with_room(h, food, water_kg, heat_j, h.gut_room_kg(), table)
}

/// Like [`eat`], using an explicit intake room `room_kg` (e.g. for continuous feeding distributed
/// over a multi-day analytical LIQSS sleep interval where digestion drains the gut simultaneously).
pub fn eat_with_room(
    h: &mut HumanAgent,
    food: &[(u16, f64)],
    water_kg: f64,
    heat_j: f64,
    room_kg: f64,
    table: &MaterialTable,
) -> Meal {
    let mut meal = Meal::default();
    h.water_kg += water_kg.max(0.0);
    h.heat_j += heat_j.max(0.0);
    let mut room = room_kg.max(0.0);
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
    let mut terms: ReactionTerms = Vec::with_capacity(digest.len() + TISSUE.len() + 3);
    for &(id, kg) in &digest {
        terms.push((id, -kg));
    }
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
    part.sync_thermal();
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

/// Zero-allocation version of [`step_thermal_coupled`] that books metabolic and digestive
/// reactions directly into `mass_ledger` from stack buffers (zero heap `malloc`/`free` per human).
#[allow(clippy::too_many_arguments)]
pub fn step_thermal_coupled_into_ledger(
    h: &mut HumanAgent,
    patch: &mut WorldPatch,
    mass_ledger: &mut soc_core::MassLedger,
    wind_m_s: f64,
    wet: bool,
    cover_r: f64,
    cover_frac: f64,
    shelter_r: f64,
    basal_w: f64,
    insensible_kg_s: f64,
    dt_s: f64,
    table: &MaterialTable,
) {
    let air_temp_k = patch.temp_k();
    let t0 = f64::from(h.body_temp_k);

    // 1. Zero-alloc digestion directly booked into `mass_ledger` (supports both legacy `gut` and 24-element `gut_matter`).
    if (!h.gut.is_empty() || h.gut_matter.total_kg() > 1e-9) && dt_s > 0.0 {
        let frac = 1.0 - (-dt_s / DIGESTION_TAU_S).exp();
        let mut stack_dig = [(0u16, 0.0f64); 12];
        let mut n_dig = 0usize;
        let mut m_f = 0.0f64;
        let mut e_food = 0.0f64;
        for &(id, kg) in &h.gut {
            let take = if kg < 1e-6 { kg } else { kg * frac };
            if take > 0.0 && n_dig < stack_dig.len() {
                stack_dig[n_dig] = (id, take);
                n_dig += 1;
                m_f += take;
                e_food += take * chem::chemical_energy_j_per_kg(&table.get(id).props);
            }
        }
        let gm_tot = h.gut_matter.total_kg();
        let gm_frac = if gm_tot > 1e-9 {
            if gm_tot < 1e-6 { 1.0 } else { frac }
        } else {
            0.0
        };
        let gm_mass = gm_tot * gm_frac;
        let gm_energy = h.gut_matter.chemical_energy_j() * gm_frac;
        m_f += gm_mass;
        e_food += gm_energy;
        if m_f > 0.0 {
            let e_t = tissue_energy_j_per_kg(table).max(1.0);
            let room = (h.nominal_kg().0 * 1.35 - h.tissue_kg).max(0.0);
            let m_t = (ASSIMILATION * e_food / e_t).min(m_f).min(room);
            let heat = (e_food - m_t * e_t).max(0.0);
            let o2 = chem::oxygen_for_heat_kg(heat);
            if o2 <= patch.air.o2_kg * 0.5 {
                for &(id, take) in &stack_dig[..n_dig] {
                    if let Some(g) = h.gut.iter_mut().find(|g| g.0 == id) {
                        g.1 = (g.1 - take).max(0.0);
                    }
                }
                h.gut.retain(|g| g.1 > 0.0);
                let gm_taken = if gm_frac > 0.0 {
                    Some(h.gut_matter.split_fraction(gm_frac))
                } else {
                    None
                };
                let products = m_f - m_t + o2;
                let co2 = products * chem::CO2_PRODUCT_SHARE;
                let h2o = products - co2;
                h.tissue_kg += m_t;
                h.water_kg += h2o;
                h.heat_j += heat;
                patch.air.o2_kg -= o2;
                patch.air.co2_kg += co2;
                // Book exact elemental conservation into `mass_ledger`:
                for &(id, take) in &stack_dig[..n_dig] {
                    mass_ledger.react_elements(&soc_matter::archetype_elem_fracs(id), -take);
                }
                if let Some(gm) = gm_taken {
                    for (ei, &ekg) in gm.elem_kg.iter().enumerate() {
                        if ekg != 0.0 {
                            mass_ledger.reacted_elem_kg[ei] -= ekg;
                            mass_ledger.reacted_elem_ug[ei] -= soc_core::kg_to_ug(ekg);
                        }
                    }
                }
                for (id, f) in TISSUE {
                    mass_ledger.react_elements(&soc_matter::archetype_elem_fracs(id), m_t * f);
                }
                mass_ledger.react_elements(&soc_matter::FRACS_O2, -o2);
                mass_ledger.react_elements(&soc_matter::FRACS_CO2, co2);
                mass_ledger.react_elements(&soc_matter::FRACS_WATER, h2o);
            }
        }
    }

    let c_after_dig = h.heat_capacity_j_k(table).max(1.0);
    let dig_heat_w = ((h.heat_j - t0 * c_after_dig) / dt_s.max(1.0)).max(0.0);

    let (shiver_w, sweat_kg_s, g) = thermoregulation_closed_form(
        h,
        air_temp_k,
        wind_m_s,
        wet,
        cover_r,
        cover_frac,
        shelter_r,
        basal_w + dig_heat_w,
        insensible_kg_s,
        dt_s,
        table,
    );

    // 2. Zero-alloc metabolism directly booked into `mass_ledger`.
    let energy_j = (basal_w + shiver_w) * dt_s;
    if energy_j > 0.0 && h.tissue_kg > 0.0 {
        let e_t = tissue_energy_j_per_kg(table).max(1.0);
        let mut kg = (energy_j / e_t).min(h.tissue_kg);
        let o2_cap = patch.air.o2_kg * 0.5;
        let mut ox = chem::oxidize(kg, e_t);
        if ox.o2_kg > o2_cap {
            kg *= o2_cap / ox.o2_kg;
            ox = chem::oxidize(kg, e_t);
        }
        if kg > 0.0 {
            h.tissue_kg -= kg;
            h.water_kg += ox.h2o_kg;
            h.heat_j += ox.heat_j;
            patch.air.o2_kg -= ox.o2_kg;
            patch.air.co2_kg += ox.co2_kg;
            let mut terms = [(0u16, 0.0f64); 8];
            let mut nt = 0usize;
            for &(id, f) in &TISSUE {
                terms[nt] = (id, -kg * f);
                nt += 1;
            }
            terms[nt] = (chem::pool::OXYGEN, -ox.o2_kg);
            nt += 1;
            terms[nt] = (chem::pool::CARBON_DIOXIDE, ox.co2_kg);
            nt += 1;
            terms[nt] = (chem::pool::WATER, ox.h2o_kg);
            nt += 1;
            chem::book_reaction(mass_ledger, &mut terms[..nt]);
        }
    }

    // 3. Evaporation.
    evaporate(h, patch, (insensible_kg_s + sweat_kg_s) * dt_s, table);

    // 4. Coupled exact closed-form air-exchange heat transfer.
    let c_b = h.heat_capacity_j_k(table).max(1.0);
    let c_p = patch.heat_capacity_j_k().max(1.0);
    let d_heat_temp = h.heat_j - t0 * c_b;
    let p_net_w = d_heat_temp / dt_s.max(1.0);
    let g_eff = g.max(1e-6);
    let t_eq = air_temp_k + p_net_w / g_eff;
    let decay = (-g_eff * dt_s * (1.0 / c_b + 1.0 / c_p)).exp();
    let t_final = (t_eq + (t0 - t_eq) * decay).max(3.0);
    let target_heat_j = t_final * c_b;
    let q_to_air = (h.heat_j - target_heat_j).clamp(-patch.heat_j.max(0.0), h.heat_j.max(0.0));
    h.heat_j -= q_to_air;
    patch.heat_j += q_to_air;
    patch.sync();
    h.sync(table);
}

/// Exact coupled closed-form thermal + metabolic + evaporative step over an arbitrary macro step
/// `dt_s`. Solves the linear ODE `C dT/dt = P_met - P_evap - g (T - T_air)` analytically so
/// sequential operator splitting can never create artificial hyperthermia or hypothermia spikes at
/// multi-hour `dt_s`, while conserving every microgram of matter and every microjoule of heat.
#[allow(clippy::too_many_arguments)]
pub fn step_thermal_coupled(
    h: &mut HumanAgent,
    patch: &mut WorldPatch,
    wind_m_s: f64,
    wet: bool,
    cover_r: f64,
    cover_frac: f64,
    shelter_r: f64,
    basal_w: f64,
    insensible_kg_s: f64,
    dt_s: f64,
    table: &MaterialTable,
) -> (Option<ReactionTerms>, Option<ReactionTerms>) {
    let air_temp_k = patch.temp_k();
    let t0 = f64::from(h.body_temp_k);

    // 1. Run digestion FIRST so thermoregulation accounts for the thermic effect of food
    //    (prevents shivering + digestion heat stacking into artificial hyperthermia at large dt_s).
    let r_dig = digest(h, patch, dt_s, table);
    let c_after_dig = h.heat_capacity_j_k(table).max(1.0);
    let dig_heat_w = ((h.heat_j - t0 * c_after_dig) / dt_s.max(1.0)).max(0.0);

    let (shiver_w, sweat_kg_s, g) = thermoregulation_closed_form(
        h,
        air_temp_k,
        wind_m_s,
        wet,
        cover_r,
        cover_frac,
        shelter_r,
        basal_w + dig_heat_w,
        insensible_kg_s,
        dt_s,
        table,
    );

    // 2. Exact conserving metabolism + evaporation.
    let (r_met, _) = metabolize(h, patch, (basal_w + shiver_w) * dt_s, table);
    evaporate(h, patch, (insensible_kg_s + sweat_kg_s) * dt_s, table);

    // 3. Compute exact coupled air-exchange heat `q_to_air` using the net temperature-changing
    //    internal heating power `p_net = (h.heat_j - t0 * c_b) / dt_s` (automatically excluding
    //    sensible heat carried away with mass changes) over `C dT/dt = p_net - g (T - T_air)`.
    let c_b = h.heat_capacity_j_k(table).max(1.0);
    let c_p = patch.heat_capacity_j_k().max(1.0);
    let d_heat_temp = h.heat_j - t0 * c_b;
    let p_net_w = d_heat_temp / dt_s.max(1.0);
    let g_eff = g.max(1e-6);
    let t_eq = air_temp_k + p_net_w / g_eff;
    let decay = (-g_eff * dt_s * (1.0 / c_b + 1.0 / c_p)).exp();
    let t_final = (t_eq + (t0 - t_eq) * decay).max(3.0);
    // Exact heat transferred from body to patch so body lands at `t_final` (conserving sum strictly!).
    let target_heat_j = t_final * c_b;
    let q_to_air = (h.heat_j - target_heat_j).clamp(-patch.heat_j.max(0.0), h.heat_j.max(0.0));
    h.heat_j -= q_to_air;
    patch.heat_j += q_to_air;
    patch.sync();
    h.sync(table);
    (r_met, r_dig)
}

/// Closed-form overshoot-free thermoregulation over an arbitrary macro step `dt_s`:
/// accounts for cutaneous vasoconstriction/vasodilation and solves the steady-state heat balance
/// so a single macro step never overshoots into artificial hypothermia or hyperthermia while still
/// cooling/heating realistically whenever ambient stress exceeds physiological capacity.
#[allow(clippy::too_many_arguments)]
pub fn thermoregulation_closed_form(
    h: &HumanAgent,
    air_temp_k: f64,
    wind_m_s: f64,
    wet: bool,
    cover_r: f64,
    cover_frac: f64,
    shelter_r: f64,
    basal_w: f64,
    insensible_kg_s: f64,
    dt_s: f64,
    table: &MaterialTable,
) -> (f64, f64, f64) {
    let area = h.surface_area_m2();
    let size = h.size_factor();
    let c_b = h.heat_capacity_j_k(table).max(1.0);
    let t0 = f64::from(h.body_temp_k);
    let h_film = (9.0 + 4.5 * wind_m_s.max(0.0)) * if wet { 1.8 } else { 1.0 };
    let r_film = 1.0 / h_film;
    let f = cover_frac.clamp(0.0, 1.0);
    let conductance_for_tissue = |r_tissue: f64| {
        let r_bare = r_tissue + r_film + shelter_r;
        let r_cov = r_bare + cover_r;
        (area / r_bare) * (1.0 - f) + (area / r_cov) * f
    };
    let g_cold = conductance_for_tissue(0.13);
    let g_warm = conductance_for_tissue(0.04);
    let insensible_w = insensible_kg_s * chem::WATER_LATENT_J_PER_KG;

    let t_cold_set = CORE_SET_POINT_K - 0.3;
    let t_hot_set = CORE_SET_POINT_K + 0.4;
    let dt = dt_s.max(60.0);

    // Exact end-of-step temperatures under unassisted vasodilation (g_warm) vs vasoconstriction (g_cold).
    let p_base = basal_w - insensible_w;
    let decay_warm = (-g_warm * dt / c_b).exp();
    let t_eq_warm = air_temp_k + p_base / g_warm.max(1e-6);
    let t_end_warm = t_eq_warm + (t0 - t_eq_warm) * decay_warm;

    let decay_cold = (-g_cold * dt / c_b).exp();
    let t_eq_cold = air_temp_k + p_base / g_cold.max(1e-6);
    let t_end_cold = t_eq_cold + (t0 - t_eq_cold) * decay_cold;

    if t_end_warm > t_hot_set {
        // Even with wide-open skin vessels, core would end above 310.55 K -> sweat exact excess.
        let one_minus = (1.0 - decay_warm).max(1e-6);
        let target_eq = (t_hot_set - t0 * decay_warm) / one_minus;
        let max_p_net = (target_eq - air_temp_k) * g_warm;
        let sweat_w = (p_base - max_p_net).max(0.0);
        let sweat_kg_s = (sweat_w / chem::WATER_LATENT_J_PER_KG).clamp(0.0, 4.0e-4 * size);
        (0.0, sweat_kg_s, g_warm)
    } else if t_end_cold < t_cold_set {
        // Even with constricted vessels, core would end below 309.85 K -> shiver exact deficit.
        let one_minus = (1.0 - decay_cold).max(1e-6);
        let target_eq = (t_cold_set - t0 * decay_cold) / one_minus;
        let need_p_net = (target_eq - air_temp_k) * g_cold;
        let shiver_w = (need_p_net - p_base).clamp(0.0, 380.0 * size);
        (shiver_w, 0.0, g_cold)
    } else {
        // Thermoneutral over the entire step: smoothly interpolate g between g_cold and g_warm.
        let span = (t_end_cold - t_end_warm).max(1e-6);
        let frac = ((t_end_cold - CORE_SET_POINT_K) / span).clamp(0.0, 1.0);
        let g_mid = g_cold + frac * (g_warm - g_cold);
        (0.0, 0.0, g_mid)
    }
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
            ledger.boundary_elements(&soc_matter::archetype_elem_fracs(id), kg);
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
        chem::book_reaction(&mut ledger, &mut r);
        assert!(h.gut_kg() > 0.3, "most of the meal is still in the gut");
        assert!(h.body_temp_k - t0 < 0.5, "digestion heat is spread out");
        for _ in 0..48 {
            if let Some(mut r) = digest(&mut h, p, 1800.0, table) {
                chem::book_reaction(&mut ledger, &mut r);
            }
        }
        assert!(h.gut_kg() < 0.01);
        let (r, _) = metabolize(&mut h, p, 2.0e6, table);
        chem::book_reaction(&mut ledger, &mut r.unwrap());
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
