//! Survival operators: gathering, drinking, resting, fleeing, planting and tending animals.

use crate::body;
use crate::engine::{REACH_M, Simulation};
use crate::operators::{
    OperatorContext, SIGHT_M, can_carry, exert_into_patch, held_by_mass, hunger, make_part, patch_index, pick_up, place_new,
    thirst, walk_away, walk_toward,
};
use soc_core::{SplitMix64, WorldPos};
use soc_biology::SpeciesCatalog;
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
    catalog: &SpeciesCatalog,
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
        ActionOp::PlantSeed => plant_seed(sim, ctx, table, catalog, outcome),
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
            // Calm handling: the animal grows used to this person in proportion to its docility.
            exert_into_patch(sim, idx, 0.5 * ctx.busy_s() * ctx.effort(), table);
            let a = &mut sim.ecology.animals[ai];
            a.habituated_0_1 = (a.habituated_0_1 + 0.05 * a.traits.docility_0_1 * ctx.effort() as f32).min(1.0);
        }
        _ => {}
    }
}

/// Walk out of felt heat or cold using nearby air, wind, rain and cover.
fn seek_comfort(sim: &mut Simulation, ctx: OperatorContext, table: &MaterialTable) {
    let h = &sim.humans[ctx.idx];
    let pos = h.pos;
    let cold = h.drives.cold >= h.drives.heat;
    let score = |at: WorldPos| {
        let patch = sim.region.patch_at_pos(at.x_m, at.y_m);
        let shelter = sim.enclosure_at(at);
        let wind = if shelter.is_some() { 0.0 } else { f64::from(patch.air.wind_speed_m_s()) };
        let wet = patch.air.rain_mm_hr > 0.5 && shelter.is_none_or(|e| e.1 < 0.5);
        let huddle = if cold {
            body::huddle_resistance(at, sim.humans.iter().filter(|other| other.alive && other.id != h.id).map(|other| other.pos))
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
    let step = sim.region.patch_size_m;
    let open_air = (y.saturating_sub(1)..=(y + 1).min(limit))
        .flat_map(|gy| (x.saturating_sub(1)..=(x + 1).min(limit)).map(move |gx| (gx, gy)))
        .map(|(gx, gy)| WorldPos::new((f64::from(gx) + 0.5) * step, (f64::from(gy) + 0.5) * step, pos.layer));
    let cover = sim.nearby_assemblies(pos, 2.0 * step)
        .into_iter()
        .map(|i| &sim.assemblies[i])
        .filter(|a| a.holder.is_none() && a.enclosure.is_some_and(|e| e.can_shelter_person()))
        .map(|a| a.pos);
    let company = sim.humans.iter()
        .filter(|other| cold && other.alive && !other.is_infant() && other.id != h.id && pos.distance_2d_m(other.pos) <= 2.0 * step)
        .map(|other| other.pos);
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
    let target = sim.humans.iter()
        .filter(|other| other.alive && !other.is_infant() && other.id != h.id)
        .filter_map(|other| {
            let distance = h.pos.distance_2d_m(other.pos);
            if distance > COMPANY_SIGHT_M {
                return None;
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
            Some((score, distance, other))
        })
        .max_by(|a, b| a.0.total_cmp(&b.0).then_with(|| b.2.id.cmp(&a.2.id)));
    if let Some((_, distance, peer)) = target
        && distance > 2.0
    {
        walk_toward(sim, ctx.idx, peer.pos, ctx.world_span, ctx.busy_s(), table);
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
            taste_bite(sim, idx, ai, part, table, outcome);
        }
        return;
    }
    let smells_edible = |mat: u16| {
        let b = table.get(mat).props.bio_utility;
        b > 0.1
    };
    let plants = &sim.ecology.plants;
    let target = sim
        .ecology
        .plants_within(pos.x_m, pos.y_m, SIGHT_M)
        .into_iter()
        .map(|i| (i, &plants[i]))
        .filter(|(_, p)| p.harvest_kg > 0.02 && (!hungry || smells_edible(p.harvest_mat_id)))
        .min_by(|(_, a), (_, b)| a.pos.distance_2d_m(pos).total_cmp(&b.pos.distance_2d_m(pos)).then(a.id.cmp(&b.id)))
        .map(|(i, p)| (i, p.pos));
    let Some((pli, ppos)) = target else {
        // Nothing bearing in sight: range out in a random direction to look.
        let h = &mut sim.humans[idx];
        let ang = h.rng.range_f64(0.0, std::f64::consts::TAU);
        let goal = WorldPos::new(pos.x_m + ang.cos() * 200.0, pos.y_m + ang.sin() * 200.0, pos.layer);
        walk_toward(sim, idx, goal, ctx.world_span, ctx.busy_s(), table);
        return;
    };
    if ppos.distance_2d_m(pos) > REACH_M {
        walk_toward(sim, idx, ppos, ctx.world_span, ctx.busy_s(), table);
        return;
    }
    let mut kg = (PICK_KG_S * ctx.busy_s() * ctx.effort()).min(sim.ecology.plants[pli].harvest_kg);
    // Someone about to eat what they pick does not need a free hand for it: what they cannot carry
    // is eaten on the spot or left lying by the plant.
    let harvest_props = table.get(sim.ecology.plants[pli].harvest_mat_id).props;
    let will_eat = hunger(sim, idx, table) > 0.03 && crate::body::chewable(&harvest_props);
    while !will_eat && kg > 1e-3 && !can_carry(sim, idx, kg) {
        kg *= 0.5;
    }
    if kg <= 1e-3 {
        return;
    }
    let need = PICK_J_PER_KG * kg * f64::from(sim.config.constants.foraging_cost_scale);
    let got = exert_into_patch(sim, idx, need, table);
    kg *= (got / need).clamp(0.0, 1.0);
    if kg <= 1e-4 {
        return;
    }
    let plant = &mut sim.ecology.plants[pli];
    plant.harvest_kg -= kg;
    let mat = plant.harvest_mat_id;
    if plant.cultivated_by_human {
        sim.ecology.cultivated_harvests += 1;
    }
    let pi = patch_index(sim, pos);
    let Some(part) = make_part(sim, pi, &[(mat, kg)], 0.0, (1.0, 1.0, 1.0), 2000.0, table) else { return };
    let soft = crate::body::chewable(&part.effective_props(table));
    // What comes into hand is judged by smell: food-smelling matter counts as a little gain.
    outcome.food_or_water_gain = smells_like_food_mj(&part, table);
    let ai = place_new(sim, idx, part);

    // A hungry person bites into what they just picked if it is soft enough to chew.
    if hunger(sim, idx, table) > 0.03 && soft {
        taste_bite(sim, idx, ai, 0, table, outcome);
    }
}

fn edible_morsel(part: &soc_objects::PhysicalPart, table: &MaterialTable) -> bool {
    let props = part.effective_props(table);
    part.dry_kg() >= 0.005 && props.bio_utility > 0.1 && body::chewable(&props)
        && !body::tastes_bitter(part, table)
}

fn taste_bite(sim: &mut Simulation, idx: usize, ai: usize, part: usize, table: &MaterialTable, outcome: &mut OutcomeVec) {
    if body::tastes_bitter(&sim.assemblies[ai].parts[part], table) {
        sim.set_holder(ai, None);
        outcome.pain_incurred += 0.3;
        return;
    }
    let pos = sim.humans[idx].pos;
    let pi = patch_index(sim, pos);
    sim.check_for_pruning(ai);
    let p = &mut sim.assemblies[ai].parts[part];
    let bite = (0.5_f64.min(sim.humans[idx].gut_room_kg()) / p.total_kg().max(1e-9)).min(1.0);
    let microbes = p.microbe_load;
    let slice = p.take_fraction(bite);
    let food: Vec<_> = slice.comp.into_iter().filter(|&(id, kg)| id != 0 && kg > 0.0).collect();
    let meal = sim.eat_food(idx, pi, &food, slice.water_kg, slice.heat_j, microbes, table);
    outcome.food_or_water_gain += (meal.food_energy_j / 1.0e6) as f32;
    outcome.pain_incurred += (meal.toxic_dose * 4.0).min(1.0) as f32;
}

fn drink(sim: &mut Simulation, ctx: OperatorContext, table: &MaterialTable, outcome: &mut OutcomeVec) {
    let idx = ctx.idx;
    let pos = sim.humans[idx].pos;
    let pi = patch_index(sim, pos);
    let (nominal_w, have_w) = (sim.humans[idx].nominal_kg().1, sim.humans[idx].water_kg);
    let want = (nominal_w - have_w).max(0.0).min(DRINK_KG_S * ctx.busy_s());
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
            let p = &mut sim.assemblies[ai].parts[k];
            p.water_kg += kg;
            p.heat_j += q;
            p.microbe_load = p.microbe_load.max(sim.region.patches[pi].ground.water_foulness_0_1);
            p.sync();
            break;
        }
        let foul = sim.region.patches[pi].ground.water_foulness_0_1;
        if drank > 0.0 && foul > 0.25 && sim.humans[idx].rng.next_f32() < foul {
            sim.infect(idx, 0);
        }
        return;
    }
    // No water underfoot: drink from a held vessel, else walk to the nearest visible water.
    for ai in held_by_mass(sim, idx) {
        let Some(k) = sim.assemblies[ai].parts.iter().position(|p| p.free_liquid_kg() > 0.0) else { continue };
        let dirty = sim.assemblies[ai].parts[k].microbe_load > 0.5;
        sim.check_for_pruning(ai);
        let drank = body::drink_from_part(&mut sim.humans[idx], &mut sim.assemblies[ai].parts[k], want, table);
        outcome.water_gain = drank as f32;
        if dirty {
            sim.infect(idx, 0);
        }
        return;
    }
    if thirst(sim, idx) <= 0.0 {
        return;
    }
    let ps = sim.region.patch_size_m;
    let goal = sim
        .region
        .patches
        .iter()
        .filter(|p| p.ground.standing_water_kg + p.ground.flowing_water_kg > 10.0)
        .map(|p| WorldPos::new((f64::from(p.gx) + 0.5) * ps, (f64::from(p.gy) + 0.5) * ps, pos.layer))
        .filter(|w| w.distance_2d_m(pos) <= SIGHT_M + ps)
        .min_by(|a, b| a.distance_2d_m(pos).total_cmp(&b.distance_2d_m(pos)));
    if let Some(g) = goal {
        walk_toward(sim, idx, g, ctx.world_span, ctx.busy_s(), table);
    }
}

fn plant_seed(sim: &mut Simulation, ctx: OperatorContext, table: &MaterialTable, catalog: &SpeciesCatalog, outcome: &mut OutcomeVec) {
    let _ = outcome;
    let idx = ctx.idx;
    let capacity = soc_biology::plant_capacity(&sim.region);
    if sim.ecology.plants.len() >= capacity {
        return;
    }
    let pos = sim.humans[idx].pos;
    // A held piece of some plant's harvest (fruit, grain, nut) is pressed into the soil.
    let mut found = None;
    'outer: for ai in held_by_mass(sim, idx) {
        for (k, p) in sim.assemblies[ai].parts.iter().enumerate() {
            for slot in 0..4 {
                let id = p.mix.mat_ids[slot];
                if id == 0 || p.comp_kg[slot] < 0.005 {
                    continue;
                }
                if let Some(sp) = catalog.plants.iter().find(|s| s.harvest_mat_id == id) {
                    found = Some((ai, k, slot, sp.id, sp.base_traits));
                    break 'outer;
                }
            }
        }
    }
    let Some((ai, k, slot, species, base)) = found else { return };
    let traits = sim
        .ecology
        .plants
        .iter()
        .filter(|p| p.species_id == species)
        .min_by(|a, b| a.pos.distance_2d_m(pos).total_cmp(&b.pos.distance_2d_m(pos)).then(a.id.cmp(&b.id)))
        .map_or(base, |p| p.traits);
    exert_into_patch(sim, idx, 2000.0 * ctx.effort(), table);
    sim.check_for_pruning(ai);
    let (kg, q) = sim.assemblies[ai].parts[k].take_component(slot, 0.05);
    let pi = patch_index(sim, pos);
    sim.region.patches[pi].add_heat(q);
    let mut rng = SplitMix64::new(sim.humans[idx].rng.next_u64());
    if !sim.ecology.plant_seed_cultivated(species, pos, traits, kg, capacity, &mut rng) {
        let mat = sim.assemblies[ai].parts[k].mix.mat_ids[slot];
        sim.region.patches[pi].ground.add_deposit(mat, kg);
    }
}

/// Food energy a person can smell in `part` (MJ, discounted as a promise rather than a meal).
pub(crate) fn smells_like_food_mj(part: &soc_objects::PhysicalPart, table: &MaterialTable) -> f32 {
    if crate::body::tastes_bitter(part, table) {
        return 0.0;
    }
    (crate::engine::edible_energy_j(part, table) / 1.0e6 * 0.2) as f32
}
