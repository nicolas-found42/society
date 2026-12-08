//! Survival operators: gathering, drinking, resting, fleeing, planting and tending animals.

use crate::body;
use crate::engine::{REACH_M, Simulation};
use crate::operators::{
    OperatorContext, SIGHT_M, can_carry, exert_into_patch, held_by_mass, hunger, make_part, patch_index, pick_up, place_new,
    thirst, walk_away, walk_toward,
};
use soc_biology::{FloraGenome, evaluate_garment_protection};
use soc_core::{SkinZone, SplitMix64, WorldPos};
use soc_matter::MaterialTable;
use soc_mind::{ActionOp, OutcomeVec};

/// Picking rate from a bearing plant (kg/s of harvest).
const PICK_KG_S: f64 = 1.0 / 600.0;
/// Work of picking and carrying a kilogram of harvest (J/kg).
const PICK_J_PER_KG: f64 = 1500.0;
/// Most a person drinks per second (kg/s).
const DRINK_KG_S: f64 = 1.0 / 60.0;
/// Distance at which a person can smell exposed food on the ground (m).
const FOOD_SCENT_M: f64 = 12.0;
pub(crate) const COMPANY_SIGHT_M: f64 = 100.0;

pub fn execute(
    sim: &mut Simulation,
    op: ActionOp,
    ctx: OperatorContext,
    table: &MaterialTable,
    outcome: &mut OutcomeVec,
) {
    let idx = ctx.idx;
    match op {
        ActionOp::Forage => forage(sim, ctx, table, outcome),
        ActionOp::Drink => drink(sim, ctx, table, outcome),
        ActionOp::Rest => {
            let h = &mut sim.humans[idx];
            h.fatigue_0_1 = (h.fatigue_0_1 - (ctx.busy_s() / (6.0 * 3600.0)) as f32).max(0.0);
        }
        ActionOp::Flee => {
            let pos = sim.humans[idx].pos;
            let threat = sim
                .ecology
                .animals
                .iter()
                .filter(|a| a.is_predator && !a.dead && a.pos.distance_2d_m(pos) <= SIGHT_M)
                .min_by(|a, b| a.pos.distance_2d_m(pos).total_cmp(&b.pos.distance_2d_m(pos)).then(a.id.cmp(&b.id)))
                .map(|a| a.pos)
                .or_else(|| {
                    // Nothing alive to run from: back away from the nearest scorching object.
                    sim.assemblies
                        .iter()
                        .filter(|a| a.holder.is_none() && a.max_temp_k() > crate::engine::HOT_K && a.pos.distance_2d_m(pos) < 10.0)
                        .map(|a| a.pos)
                        .next()
                });
            if let Some(t) = threat {
                walk_away(sim, idx, t, ctx.world_span, ctx.busy_s(), table);
            }
        }
        ActionOp::SeekComfort => seek_comfort(sim, ctx, table),
        ActionOp::SeekCompany => seek_company(sim, ctx, table),
        ActionOp::PlantSeed => plant_seed(sim, ctx, table, outcome),
        ActionOp::TendAnimal => {
            let pos = sim.humans[idx].pos;
            let near = sim
                .ecology
                .animals
                .iter()
                .enumerate()
                .filter(|(_, a)| !a.is_predator && !a.dead && a.pos.distance_2d_m(pos) <= SIGHT_M)
                .min_by(|(_, a), (_, b)| a.pos.distance_2d_m(pos).total_cmp(&b.pos.distance_2d_m(pos)).then(a.id.cmp(&b.id)))
                .map(|(i, a)| (i, a.pos));
            let Some((ai, apos)) = near else { return };
            if apos.distance_2d_m(pos) > REACH_M * 3.0 {
                walk_toward(sim, idx, apos, ctx.world_span, ctx.busy_s(), table);
                return;
            }
            // Calm handling updates the animal's continuous sensorimotor neural reflex network.
            exert_into_patch(sim, idx, 0.5 * ctx.busy_s() * ctx.effort(), table);
            let a = &mut sim.ecology.animals[ai];
            a.reflex.on_nonharmful_interaction(a.genome.habituation_plasticity(), ctx.effort() as f32);
        }
        _ => {}
    }
}

/// Walk out of felt heat or cold using nearby air, wind, rain and cover.
fn seek_comfort(sim: &mut Simulation, ctx: OperatorContext, table: &MaterialTable) {
    let h = &sim.humans[ctx.idx];
    let pos = h.pos;
    let cold = h.drives.cold >= h.drives.heat;
    // If cold and carrying a flexible insulating wrap/hide/cloth, physically don it onto an exposed SkinZone!
    if cold && h.drives.cold > 0.15 {
        let open_zone = [SkinZone::Torso, SkinZone::Arms, SkinZone::Legs, SkinZone::Head, SkinZone::Feet]
            .into_iter()
            .find(|&z| sim.humans[ctx.idx].anatomy.skin_zone(z).worn_assembly.is_none());
        if let Some(zone) = open_zone {
            let candidate = held_by_mass(sim, ctx.idx).into_iter().find(|&ai| {
                let a = &sim.assemblies[ai];
                a.parts.iter().any(|p| p.props().hardness_mohs < 2.5 && p.props().thermal_cond_w_mk < 0.35)
                    && evaluate_garment_protection(a, zone).cover_r_m2k_w > 0.08
            });
            if let Some(ai) = candidate {
                sim.attach_garment(ctx.idx, zone, ai);
                return;
            }
        }
    }
    let h = &sim.humans[ctx.idx];
    let step = sim.region.patch_size_m;

    // Pre-collect up to 16 nearby living peers ONCE via FlatSpatialGrid (eliminates O(N^3) scan).
    let mut nearby_peer_positions: smallvec::SmallVec<[WorldPos; 16]> = smallvec::SmallVec::new();
    if cold {
        if let Some(indices) = sim.nearby_human_indices(pos, 2.0 * step) {
            for i in indices {
                let other = &sim.humans[i];
                if other.alive && other.id != h.id {
                    nearby_peer_positions.push(other.pos);
                    if nearby_peer_positions.len() >= 16 {
                        break;
                    }
                }
            }
        } else {
            for other in &sim.humans {
                if other.alive && other.id != h.id && pos.distance_2d_m(other.pos) <= 2.0 * step {
                    nearby_peer_positions.push(other.pos);
                    if nearby_peer_positions.len() >= 16 {
                        break;
                    }
                }
            }
        }
    }

    let score = |at: WorldPos| {
        let patch = sim.region.patch_at_pos(at.x_m, at.y_m);
        let shelter = sim.enclosure_at(at);
        let wind = if shelter.is_some() { 0.0 } else { f64::from(patch.air.wind_speed_m_s()) };
        let wet = patch.air.rain_mm_hr > 0.5 && shelter.is_none_or(|e| e.1 < 0.5);
        let huddle = if cold && !nearby_peer_positions.is_empty() {
            body::huddle_resistance(at, nearby_peer_positions.iter().copied())
        } else {
            0.0
        };
        let shelter_r = shelter.map_or(0.0, |e| f64::from(e.0) * 0.5) + huddle;
        let loss = body::core_to_air_conductance_w_k(h, wind, wet, 0.0, 0.0, shelter_r)
            * f64::from(h.body_temp_k - patch.air.temp_k);
        let travel = pos.distance_2d_m(at) * 0.2;
        (if cold { -loss } else { loss }) - travel
    };
    let mut best = pos;
    let mut best_score = score(pos);
    let (x, y) = sim.region.world_to_grid(pos.x_m, pos.y_m);
    let limit = sim.region.size - 1;
    let open_air = (y.saturating_sub(1)..=(y + 1).min(limit))
        .flat_map(|gy| (x.saturating_sub(1)..=(x + 1).min(limit)).map(move |gx| (gx, gy)))
        .map(|(gx, gy)| WorldPos::new((f64::from(gx) + 0.5) * step, (f64::from(gy) + 0.5) * step, pos.layer));
    let cover = sim
        .nearby_loose_assemblies(pos, 2.0 * step)
        .into_iter()
        .map(|i| &sim.assemblies[i])
        .filter(|a| a.holder.is_none() && a.cavity.is_some_and(|c| c.can_shelter_person()))
        .map(|a| a.pos)
        .take(6);
    let company = nearby_peer_positions.iter().copied().take(6);
    for at in open_air.chain(cover).chain(company) {
        let value = score(at);
        if value > best_score {
            best = at;
            best_score = value;
        }
    }
    if best != pos {
        walk_toward(sim, ctx.idx, best, ctx.world_span, ctx.busy_s(), table);
    }
}

fn seek_company(sim: &mut Simulation, ctx: OperatorContext, table: &MaterialTable) {
    let h = &sim.humans[ctx.idx];
    let want_partner = f64::from(h.reproductive_drive());
    let mut best: Option<(f64, f64, soc_core::AgentId, WorldPos)> = None;
    let mut consider = |other: &crate::human::HumanAgent| {
        if !other.alive || other.is_infant() || other.id == h.id {
            return;
        }
        let distance = h.pos.distance_2d_m(other.pos);
        if distance > COMPANY_SIGHT_M {
            return;
        }
        let relation = h.mind.social.get(other.id);
        let familiarity = relation.map_or(0.0, |r| f64::from(r.familiarity));
        let kinship = relation.map_or(0.0, |r| r.kinship);
        let attraction = if h.sex != other.sex && kinship < 0.25 {
            want_partner * f64::from(other.reproductive_drive())
        } else {
            0.0
        };
        let score = (1.0 + familiarity + 2.0 * attraction) / (1.0 + distance / 24.0);
        let better = match best {
            None => true,
            Some((bs, _, bid, _)) => score > bs || (score == bs && other.id < bid),
        };
        if better {
            best = Some((score, distance, other.id, other.pos));
        }
    };
    let nearby = sim.nearby_human_indices(h.pos, COMPANY_SIGHT_M);
    if let Some(indices) = nearby {
        for i in indices {
            consider(&sim.humans[i]);
        }
    } else {
        for other in &sim.humans {
            consider(other);
        }
    }
    if let Some((_, distance, _, peer_pos)) = best
        && distance > 2.0
    {
        walk_toward(sim, ctx.idx, peer_pos, ctx.world_span, ctx.busy_s(), table);
    }
}

fn forage(sim: &mut Simulation, ctx: OperatorContext, table: &MaterialTable, outcome: &mut OutcomeVec) {
    let idx = ctx.idx;
    let pos = sim.humans[idx].pos;
    // A hungry person goes for what smells like food; otherwise for whatever bears.
    let hungry = hunger(sim, idx, table) > 0.03;
    if hungry && let Some(ai) = sim.nearest_loose(pos, FOOD_SCENT_M, |assembly| {
        !assembly.is_burning() && assembly.parts.iter().any(|p| edible_morsel(p, table))
    }) {
        let target = sim.assemblies[ai].pos;
        if target.distance_2d_m(pos) > REACH_M {
            walk_toward(sim, idx, target, ctx.world_span, ctx.busy_s(), table);
        } else if let Some(part) = sim.assemblies[ai].parts.iter().position(|p| edible_morsel(p, table)) {
            // Hold what fits in the person's load before biting. If it is too heavy, eat in place.
            pick_up(sim, idx, ai);
            taste_bite(sim, idx, ai, part, ctx.dt_s, table, outcome);
        }
        return;
    }
    let smells_edible = |mat: u16| {
        let b = table.get(mat).props.bio_utility;
        b > 0.1
    };
    let mut rem_busy_s = ctx.dt_s.clamp(60.0, 10_800.0);
    let mut visited = 0usize;
    while rem_busy_s >= 180.0 && visited < 4 {
        let pos = sim.humans[idx].pos;
        let hungry_now = hunger(sim, idx, table) > 0.03;
        let target = sim
            .ecology
            .nearest_plant_matching(pos.x_m, pos.y_m, SIGHT_M, |p| {
                p.harvest_kg > 0.02 && (!hungry_now || smells_edible(p.harvest_mat_id))
            })
            .map(|(i, _)| (i, sim.ecology.plants[i].pos));
        let Some((pli, ppos)) = target else {
            if visited == 0 {
                // Nothing bearing in sight: range out in a random direction to look.
                let h = &mut sim.humans[idx];
                let ang = h.rng.range_f64(0.0, std::f64::consts::TAU);
                let goal = WorldPos::new(pos.x_m + ang.cos() * 200.0, pos.y_m + ang.sin() * 200.0, pos.layer);
                walk_toward(sim, idx, goal, ctx.world_span, rem_busy_s.min(3600.0), table);
            }
            return;
        };
        let dist_to_plant = ppos.distance_2d_m(pos);
        if dist_to_plant > REACH_M {
            let walk_time_s = ((dist_to_plant - REACH_M) / crate::operators::WALK_M_S).max(1.0);
            walk_toward(sim, idx, ppos, ctx.world_span, rem_busy_s, table);
            if sim.humans[idx].pos.distance_2d_m(ppos) > REACH_M {
                return;
            }
            rem_busy_s = (rem_busy_s - walk_time_s).max(60.0);
        }
        visited += 1;
        let pos = sim.humans[idx].pos;
        let mut kg = (PICK_KG_S * rem_busy_s * ctx.effort()).min(sim.ecology.plants[pli].harvest_kg);
        let harvest_props = table.get(sim.ecology.plants[pli].harvest_mat_id).props;
        let will_eat = hunger(sim, idx, table) > 0.03 && crate::body::chewable(&harvest_props);
        while !will_eat && kg > 1e-3 && !can_carry(sim, idx, kg) {
            kg *= 0.5;
        }
        if kg <= 1e-3 {
            break;
        }
        let need = PICK_J_PER_KG * kg * f64::from(sim.config.constants.foraging_cost_scale);
        let got = exert_into_patch(sim, idx, need, table);
        kg *= (got / need).clamp(0.0, 1.0);
        if kg <= 1e-4 {
            break;
        }
        rem_busy_s = (rem_busy_s - kg / PICK_KG_S).max(0.0);
        let plant = &mut sim.ecology.plants[pli];
        plant.harvest_kg -= kg;
        let mat = plant.harvest_mat_id;
        if plant.is_selected_lineage() {
            sim.ecology.cultivated_harvests += 1;
        }
        let pi = patch_index(sim, pos);
        let Some(mut part) = make_part(sim, pi, &[(mat, kg)], 0.0, (1.0, 1.0, 1.0), 2000.0, table) else {
            break;
        };
        let soft = crate::body::chewable(&part.effective_props(table));
        // What comes into hand is judged by smell: food-smelling matter counts as a little gain.
        outcome.food_or_water_gain += smells_like_food_mj(&part, table);

        // A hungry person eats directly from freshly picked soft, non-bitter food before pocketing leftovers
        // (avoids spawning thousands of tiny leftover food-scrap assemblies on the ground).
        if will_eat && soft && !crate::body::tastes_bitter(&part, table) {
            let meal_cap = (1.2 * (ctx.dt_s / 3600.0).max(1.0)).min(4.0);
            let room = sim.humans[idx].gut_room_kg();
            let bite_kg = meal_cap.min(room);
            let frac = (bite_kg / part.total_kg().max(1e-9)).min(1.0);
            if frac > 0.0 {
                let microbes = part.microbes;
                let slice = part.take_fraction(frac);
                let meal = sim.eat_food_slice(idx, pi, slice, microbes, table);
                outcome.food_or_water_gain += (meal.food_energy_j / 1.0e6) as f32;
                outcome.pain_incurred += (meal.toxic_dose * 4.0).min(1.0) as f32;
            }
            if part.dry_kg() < 0.05 {
                // Return tiny remaining crumbs to patch ground (exact 24-element + heat conservation).
                sim.region.patches[pi].ground.add_loose_matter(&part.matter);
                sim.region.patches[pi].ground.soil_water_kg += part.water_kg;
                sim.region.patches[pi].add_heat(part.heat_j);
                part.matter = soc_matter::MatterSample::default();
                part.water_kg = 0.0;
                part.heat_j = 0.0;
            }
        }
        // Pocket remaining harvested matter: merge into an existing soft edible held bundle when possible.
        if part.dry_kg() > 1e-9 {
            let mut merged = false;
            if soft && can_carry(sim, idx, part.total_kg()) {
                let held_list = sim.held_indices(ctx.agent_id);
                for ai in held_list {
                    if sim.assemblies[ai].parts.len() == 1 {
                        let dst = &mut sim.assemblies[ai].parts[0];
                        let same_bond = (dst.matter.bonds.carbohydrate > 0.95 && part.matter.bonds.carbohydrate > 0.95)
                            || (dst.matter.bonds.protein > 0.95 && part.matter.bonds.protein > 0.95)
                            || (dst.matter.bonds.lipid > 0.95 && part.matter.bonds.lipid > 0.95);
                        if same_bond
                            && body::chewable(&dst.props())
                            && !body::tastes_bitter(dst, table)
                            && dst.total_kg() + part.total_kg() <= 9.0
                        {
                            let slice = part.take_fraction(1.0);
                            dst.absorb(&slice);
                            if part.microbes.load_0_1 > dst.microbes.load_0_1 {
                                dst.microbes = part.microbes;
                            }
                            dst.microbe_load = dst.microbes.load_0_1;
                            merged = true;
                            break;
                        }
                    }
                }
            }
            if !merged {
                let ai = place_new(sim, idx, part);
                if hunger(sim, idx, table) > 0.03 && soft && !will_eat {
                    taste_bite(sim, idx, ai, 0, ctx.dt_s, table, outcome);
                }
            }
        }

        // Keep foraging nearby plants in the same multi-hour bout until gut is satisfied AND
        // a carried food buffer proportional to wake horizon is gathered, or time runs out.
        let held_edible_kg: f64 = sim
            .held_indices(ctx.agent_id)
            .into_iter()
            .map(|ai| {
                sim.assemblies[ai]
                    .parts
                    .iter()
                    .filter(|p| body::chewable(&p.effective_props(table)) && !body::tastes_bitter(p, table))
                    .map(soc_objects::PhysicalPart::dry_kg)
                    .sum::<f64>()
            })
            .sum();
        let target_buffer_kg = if ctx.dt_s >= 86_400.0 { 3.2 } else { 1.8 };
        let still_hungry = hunger(sim, idx, table) > 0.05 && sim.humans[idx].gut_room_kg() > 0.25;
        if !still_hungry && held_edible_kg >= target_buffer_kg {
            break;
        }
    }
}

fn edible_morsel(part: &soc_objects::PhysicalPart, table: &MaterialTable) -> bool {
    let props = part.effective_props(table);
    part.dry_kg() >= 0.005 && props.bio_utility > 0.1 && body::chewable(&props)
        && !body::tastes_bitter(part, table)
}

fn taste_bite(sim: &mut Simulation, idx: usize, ai: usize, part: usize, dt_s: f64, table: &MaterialTable, outcome: &mut OutcomeVec) {
    if body::tastes_bitter(&sim.assemblies[ai].parts[part], table) {
        sim.set_holder(ai, None);
        outcome.pain_incurred += 0.3;
        return;
    }
    let pos = sim.humans[idx].pos;
    let pi = patch_index(sim, pos);
    sim.check_for_pruning(ai);
    let p = &mut sim.assemblies[ai].parts[part];
    let meal_cap = (0.5 * (dt_s / 3600.0).max(1.0)).min(1.5);
    let bite = (meal_cap.min(sim.humans[idx].gut_room_kg()) / p.total_kg().max(1e-9)).min(1.0);
    let microbes = p.microbes;
    let slice = p.take_fraction(bite);
    let meal = sim.eat_food_slice(idx, pi, slice, microbes, table);
    outcome.food_or_water_gain += (meal.food_energy_j / 1.0e6) as f32;
    outcome.pain_incurred += (meal.toxic_dose * 4.0).min(1.0) as f32;
}

fn drink(sim: &mut Simulation, ctx: OperatorContext, table: &MaterialTable, outcome: &mut OutcomeVec) {
    let idx = ctx.idx;
    let pos = sim.humans[idx].pos;
    let pi = patch_index(sim, pos);
    let (nominal_w, have_w) = (sim.humans[idx].nominal_kg().1, sim.humans[idx].water_kg);
    let drink_budget = (DRINK_KG_S * ctx.dt_s.clamp(60.0, 10_800.0)).min(12.0);
    let want = (nominal_w - have_w).max(0.0).min(drink_budget);
    let surface = {
        let g = &sim.region.patches[pi].ground;
        g.standing_water_kg + g.flowing_water_kg
    };
    if surface > 1.0 {
        let drank = body::drink_from_patch(&mut sim.humans[idx], &mut sim.region.patches[pi], want, table);
        outcome.water_gain = drank as f32;
        // Fill whatever hollow is held with water to carry away.
        for ai in held_by_mass(sim, idx) {
            let Some(k) = sim.assemblies[ai].parts.iter().position(|p| p.liquid_capacity_kg() > p.free_liquid_kg() + 0.05) else {
                continue;
            };
            let room = {
                let p = &sim.assemblies[ai].parts[k];
                p.liquid_capacity_kg() - p.free_liquid_kg()
            };
            if !can_carry(sim, idx, room) {
                continue;
            }
            let (kg, q) = sim.region.patches[pi].take_surface_water(room.min(surface * 0.5));
            let patch_wm = sim.region.patches[pi].ground.water_microbes;
            let p = &mut sim.assemblies[ai].parts[k];
            p.water_kg += kg;
            p.heat_j += q;
            if patch_wm.load_0_1 > p.microbes.load_0_1 {
                p.microbes = patch_wm;
            }
            p.microbe_load = p.microbes.load_0_1;
            p.sync();
            break;
        }
        let wm = sim.region.patches[pi].ground.water_microbes;
        if drank > 0.0 && wm.load_0_1 > 0.25 {
            sim.expose_human_microbe(idx, wm.genome, wm.load_0_1);
        }
        return;
    }
    // No water underfoot: drink from a held vessel, else walk to the nearest visible water.
    for ai in held_by_mass(sim, idx) {
        let Some(k) = sim.assemblies[ai].parts.iter().position(|p| p.free_liquid_kg() > 0.0) else { continue };
        let pm = sim.assemblies[ai].parts[k].microbes;
        sim.check_for_pruning(ai);
        let drank = body::drink_from_part(&mut sim.humans[idx], &mut sim.assemblies[ai].parts[k], want, table);
        outcome.water_gain = drank as f32;
        if drank > 0.0 && pm.load_0_1 > 0.35 {
            sim.expose_human_microbe(idx, pm.genome, pm.load_0_1);
        }
        return;
    }
    if thirst(sim, idx) <= 0.0 {
        return;
    }
    let ps = sim.region.patch_size_m;
    let search_r = SIGHT_M + ps;
    let (left, top) = sim.region.world_to_grid(pos.x_m - search_r, pos.y_m - search_r);
    let (right, bottom) = sim.region.world_to_grid(pos.x_m + search_r, pos.y_m + search_r);
    let mut best_goal: Option<(f64, WorldPos)> = None;
    for gy in top..=bottom {
        for gx in left..=right {
            let p = &sim.region.patches[sim.region.patch_index(gx, gy)];
            if p.ground.standing_water_kg + p.ground.flowing_water_kg <= 10.0 {
                continue;
            }
            let w = WorldPos::new((f64::from(gx) + 0.5) * ps, (f64::from(gy) + 0.5) * ps, pos.layer);
            let d = w.distance_2d_m(pos);
            if d <= search_r && best_goal.is_none_or(|(bd, _)| d < bd) {
                best_goal = Some((d, w));
            }
        }
    }
    if let Some((_, g)) = best_goal {
        walk_toward(sim, idx, g, ctx.world_span, ctx.busy_s(), table);
        // If the walk reached water within this macro block, drink immediately.
        let new_pos = sim.humans[idx].pos;
        let new_pi = patch_index(sim, new_pos);
        let new_surf = {
            let gnd = &sim.region.patches[new_pi].ground;
            gnd.standing_water_kg + gnd.flowing_water_kg
        };
        if new_surf > 1.0 {
            let drank = body::drink_from_patch(&mut sim.humans[idx], &mut sim.region.patches[new_pi], want, table);
            outcome.water_gain = drank as f32;
            let wm = sim.region.patches[new_pi].ground.water_microbes;
            if drank > 0.0 && wm.load_0_1 > 0.25 {
                sim.expose_human_microbe(idx, wm.genome, wm.load_0_1);
            }
        }
    }
}

fn plant_seed(sim: &mut Simulation, ctx: OperatorContext, table: &MaterialTable, outcome: &mut OutcomeVec) {
    let _ = outcome;
    let idx = ctx.idx;
    let capacity = soc_biology::plant_capacity(&sim.region);
    if sim.ecology.plants.len() >= capacity {
        return;
    }
    let pos = sim.humans[idx].pos;
    // A held piece of edible carbohydrate/seed matter is pressed into disturbed soil.
    let mut found = None;
    'outer: for ai in held_by_mass(sim, idx) {
        for (k, p) in sim.assemblies[ai].parts.iter().enumerate() {
            let dry = p.dry_kg();
            let c_frac = if dry > 0.0 { p.matter.elem_kg[soc_matter::Element::C as usize] / dry } else { 0.0 };
            let n_frac = if dry > 0.0 { p.matter.elem_kg[soc_matter::Element::N as usize] / dry } else { 0.0 };
            if dry >= 0.005
                && p.matter.bonds.carbohydrate > 0.98
                && (c_frac - 0.444_466).abs() < 1e-3
                && n_frac < 1e-6
                && p.props().bio_utility > 0.2
            {
                found = Some((ai, k));
                break 'outer;
            }
        }
    }
    let Some((ai, k)) = found else { return };
    let parent_genome = sim
        .ecology
        .plants
        .iter()
        .filter(|p| p.genome.harvest_is_edible())
        .min_by(|a, b| a.pos.distance_2d_m(pos).total_cmp(&b.pos.distance_2d_m(pos)).then(a.id.cmp(&b.id)))
        .map_or_else(FloraGenome::default, |p| p.genome);
    exert_into_patch(sim, idx, 2000.0 * ctx.effort(), table);
    sim.check_for_pruning(ai);
    let frac = (0.05 / sim.assemblies[ai].parts[k].dry_kg().max(1e-9)).min(1.0);
    let slice = sim.assemblies[ai].parts[k].take_fraction(frac);
    let kg = slice.dry_kg();
    let pi = patch_index(sim, pos);
    sim.region.patches[pi].ground.soil_water_kg += slice.water_kg;
    sim.region.patches[pi].add_heat(slice.heat_j);
    let mut rng = SplitMix64::new(sim.humans[idx].rng.next_u64());
    if !sim.ecology.plant_seed(pos, parent_genome, true, 33, kg, capacity, &mut rng) {
        sim.region.patches[pi].ground.add_loose_matter(&slice.matter);
    }
}

/// Food energy a person can smell in `part` (MJ, discounted as a promise rather than a meal).
pub(crate) fn smells_like_food_mj(part: &soc_objects::PhysicalPart, table: &MaterialTable) -> f32 {
    if crate::body::tastes_bitter(part, table) {
        return 0.0;
    }
    (crate::engine::edible_energy_j(part, table) / 1.0e6 * 0.2) as f32
}
