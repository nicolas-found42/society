use crate::engine::Simulation;
use crate::operators::OperatorContext;
use th_core::SplitMix64;
use th_ecology::SpeciesCatalog;
use th_materials::MaterialTable;
use th_mind::{ActionOp, OutcomeVec};

pub fn execute(
    sim: &mut Simulation,
    op: ActionOp,
    ctx: OperatorContext,
    table: &MaterialTable,
    catalog: &SpeciesCatalog,
    outcome: &mut OutcomeVec,
) {
    let idx = ctx.idx;
    let agent_id = ctx.agent_id;
    let agent_pos = ctx.agent_pos;
    let dt_days = ctx.dt_days;
    let world_span = ctx.world_span;

    match op {
        ActionOp::Forage => {
            let has_sharp = sim.agent_best_edge_um(agent_pos) < 25.0;
            let has_shelter = sim
                .region
                .patch_at_pos(agent_pos.x_m, agent_pos.y_m)
                .enclosure_insulation_r
                > 0.2;
            let max_store_kg = if has_shelter { 40.0 } else { 14.0 };
            let yield_bonus = if has_sharp { 1.45 } else { 1.0 };
            let cost = 140.0 * sim.config.constants.foraging_cost_scale * dt_days;
            sim.humans[idx].energy_kcal = (sim.humans[idx].energy_kcal - cost).max(0.0);

            let chosen_plant = sim
                .ecology
                .plants
                .iter()
                .enumerate()
                .filter(|(_, p)| p.biomass_kg > 0.2 && p.pos.distance_2d_m(agent_pos) < 260.0)
                .min_by(|(_, a), (_, b)| {
                    let da = a.pos.distance_2d_m(agent_pos);
                    let db = b.pos.distance_2d_m(agent_pos);
                    let sa = if table
                        .get(catalog.plant(a.species_id).harvest_mat_id)
                        .props
                        .bio_utility
                        > 0.3
                    {
                        da * 0.35
                    } else {
                        da
                    };
                    let sb = if table
                        .get(catalog.plant(b.species_id).harvest_mat_id)
                        .props
                        .bio_utility
                        > 0.3
                    {
                        db * 0.35
                    } else {
                        db
                    };
                    sa.total_cmp(&sb)
                })
                .map(|(i, _)| i);

            if let Some(p_idx) = chosen_plant {
                let sp = catalog.plant(sim.ecology.plants[p_idx].species_id);
                let mat_props = &table.get(sp.harvest_mat_id).props;
                let taken = (2.8 * yield_bonus * dt_days).min(sim.ecology.plants[p_idx].biomass_kg);
                sim.ecology.plants[p_idx].biomass_kg -= taken;
                if sim.ecology.plants[p_idx].cultivated_by_human && taken > 0.05 {
                    sim.ecology.cultivated_harvests += 1;
                }
                if mat_props.bio_utility > 0.3 {
                    let before = sim.humans[idx].carried_food_kg;
                    sim.humans[idx].carried_food_kg = (before + taken).min(max_store_kg);
                    sim.boundary_mass_delta_kg +=
                        f64::from(sim.humans[idx].carried_food_kg) - f64::from(before);
                    outcome.food_or_water_gain = taken;
                    if sim.sky.season_factor < -0.5 && sim.humans[idx].carried_food_kg > 1.5 {
                        sim.capabilities.survived_lean_season_with_store = true;
                        sim.record_first_winter_store(agent_id);
                    }
                } else if mat_props.bio_utility < -0.5 {
                    sim.humans[idx].health_0_1 = (sim.humans[idx].health_0_1 - 0.12).max(0.0);
                    outcome.pain_incurred = 0.7;
                } else {
                    let before = sim.humans[idx].carried_food_kg;
                    sim.humans[idx].carried_food_kg = (before + taken * 0.25).min(max_store_kg);
                    sim.boundary_mass_delta_kg +=
                        f64::from(sim.humans[idx].carried_food_kg) - f64::from(before);
                }
            } else if has_sharp {
                if let Some((a_idx, _)) = sim
                    .ecology
                    .animals
                    .iter()
                    .enumerate()
                    .filter(|(_, a)| {
                        !catalog.animal(a.species_id).is_predator
                            && a.pos.distance_2d_m(agent_pos) < 220.0
                    })
                    .min_by(|(_, a), (_, b)| {
                        a.pos
                            .distance_2d_m(agent_pos)
                            .total_cmp(&b.pos.distance_2d_m(agent_pos))
                    })
                {
                    let meat_kg =
                        (sim.ecology.animals[a_idx].traits.body_mass_kg * 0.35).clamp(1.2, 8.0);
                    sim.ecology.animals[a_idx].health_0_1 = 0.0;
                    let before = sim.humans[idx].carried_food_kg;
                    sim.humans[idx].carried_food_kg = (before + meat_kg).min(max_store_kg);
                    sim.boundary_mass_delta_kg +=
                        f64::from(sim.humans[idx].carried_food_kg) - f64::from(before);
                    outcome.food_or_water_gain = meat_kg;
                    if sim.sky.season_factor < -0.5 && sim.humans[idx].carried_food_kg > 1.5 {
                        sim.capabilities.survived_lean_season_with_store = true;
                        sim.record_first_winter_store(agent_id);
                    }
                }
            } else {
                let dx = sim.humans[idx].rng.range_f64(-24.0, 24.0);
                let dy = sim.humans[idx].rng.range_f64(-24.0, 24.0);
                sim.humans[idx].pos.x_m =
                    (sim.humans[idx].pos.x_m + dx).clamp(8.0, world_span - 8.0);
                sim.humans[idx].pos.y_m =
                    (sim.humans[idx].pos.y_m + dy).clamp(8.0, world_span - 8.0);
            }
        }
        ActionOp::Drink => {
            let water_here = sim
                .region
                .patch_at_pos(agent_pos.x_m, agent_pos.y_m)
                .ground
                .total_water_kg();
            if water_here > 1.0 {
                let patch = sim.region.patch_at_pos_mut(agent_pos.x_m, agent_pos.y_m);
                let near_fire = patch.active_fire_temp_k >= 373.0;
                let foulness = if near_fire {
                    0.0
                } else {
                    patch.ground.water_foulness_0_1
                };
                let taken = 2.0f32.min((patch.ground.standing_water_kg as f32).max(1.0));
                sim.humans[idx].water_liters = (sim.humans[idx].water_liters + taken).min(5.0);
                let before_w = sim.humans[idx].carried_water_l;
                sim.humans[idx].carried_water_l = (before_w + 1.5).min(6.0);
                sim.boundary_mass_delta_kg +=
                    f64::from(sim.humans[idx].carried_water_l) - f64::from(before_w);
                outcome.food_or_water_gain = 1.0;

                if foulness > 0.25
                    && sim.humans[idx].active_germ_idx.is_none()
                    && sim.humans[idx].rng.next_f32()
                        < foulness * 0.25 * sim.config.harshness.disease_strength
                {
                    sim.humans[idx].active_germ_idx = Some(0);
                    sim.humans[idx].illness_load_0_1 = 0.25;
                    outcome.pain_incurred = 0.4;
                }
            } else {
                let p_size = sim.region.patch_size_m;
                let nearest_water = sim
                    .region
                    .patches
                    .iter()
                    .filter(|p| p.ground.total_water_kg() > 10.0)
                    .map(|p| {
                        let wx = (f64::from(p.gx) + 0.5) * p_size;
                        let wy = (f64::from(p.gy) + 0.5) * p_size;
                        (wx, wy, (wx - agent_pos.x_m).hypot(wy - agent_pos.y_m))
                    })
                    .min_by(|a, b| a.2.total_cmp(&b.2));
                if let Some((wx, wy, dist)) = nearest_water {
                    let step_m = 48.0f64.min(dist);
                    if dist > 1e-3 {
                        sim.humans[idx].pos.x_m = (sim.humans[idx].pos.x_m
                            + (wx - agent_pos.x_m) / dist * step_m)
                            .clamp(8.0, world_span - 8.0);
                        sim.humans[idx].pos.y_m = (sim.humans[idx].pos.y_m
                            + (wy - agent_pos.y_m) / dist * step_m)
                            .clamp(8.0, world_span - 8.0);
                    }
                }
            }
        }
        ActionOp::Rest => {
            sim.humans[idx].fatigue_0_1 = (sim.humans[idx].fatigue_0_1 - 0.45 * dt_days).max(0.0);
        }
        ActionOp::Flee => {
            let dx = sim.humans[idx].rng.range_f64(-32.0, 32.0);
            let dy = sim.humans[idx].rng.range_f64(-32.0, 32.0);
            sim.humans[idx].pos.x_m = (sim.humans[idx].pos.x_m + dx).clamp(8.0, world_span - 8.0);
            sim.humans[idx].pos.y_m = (sim.humans[idx].pos.y_m + dy).clamp(8.0, world_span - 8.0);
        }
        ActionOp::PlantSeed => {
            if let Some(wild) = sim
                .ecology
                .plants
                .iter()
                .find(|p| p.species_id.raw() <= 2)
                .cloned()
            {
                let mut plant_rng = SplitMix64::new(sim.humans[idx].rng.next_u64());
                sim.ecology.plant_seed_cultivated(
                    wild.species_id,
                    agent_pos,
                    wild.traits,
                    &mut plant_rng,
                );
                outcome.food_or_water_gain = 0.5;
            }
        }
        ActionOp::TendAnimal => {
            if let Some(a) = sim.ecology.animals.iter_mut().find(|a| {
                !catalog.animal(a.species_id).is_predator && a.pos.distance_2d_m(agent_pos) < 120.0
            }) {
                a.habituated_0_1 = (a.habituated_0_1 + 0.18 * a.traits.docility_0_1).min(1.0);
                a.pos.x_m += (agent_pos.x_m - a.pos.x_m) * 0.25;
                a.pos.y_m += (agent_pos.y_m - a.pos.y_m) * 0.25;
                outcome.food_or_water_gain = 0.4;
            }
        }
        _ => {}
    }
}
