use crate::engine::Simulation;
use crate::operators::OperatorContext;
use th_core::{AssemblyId, PartId};
use th_materials::MaterialTable;
use th_mind::{ActionOp, ObsVec, OutcomeVec};
use th_objects::{AssemblyInstance, evaluate_cut, evaluate_grind, evaluate_strike_fracture};

pub fn execute(
    sim: &mut Simulation,
    op: ActionOp,
    ctx: OperatorContext,
    table: &MaterialTable,
    outcome: &mut OutcomeVec,
) {
    let idx = ctx.idx;
    let agent_id = ctx.agent_id;
    let agent_pos = ctx.agent_pos;

    match op {
        ActionOp::Strike => {
            if let Some(ai) = ctx.nearby_asm_idx {
                let striker = sim.assemblies[ai].parts[0].clone();
                let mut target_part = sim.assemblies[ai].parts[0].clone();
                let new_pid = PartId(sim.next_part_id);
                let out = evaluate_strike_fracture(&striker, &mut target_part, 18.0, new_pid, table);
                if let Some(flake) = out.flake {
                    sim.next_part_id += 1;
                    let m_before = f64::from(sim.assemblies[ai].parts[0].mass_kg);
                    sim.assemblies[ai].parts[0].mass_kg = target_part.mass_kg;
                    let m_after =
                        f64::from(sim.assemblies[ai].parts[0].mass_kg) + f64::from(flake.mass_kg);
                    sim.boundary_mass_delta_kg += m_after - m_before;
                    let edge = flake.geom.edge_radius_um;
                    if edge < sim.capabilities.min_edge_radius_um {
                        sim.capabilities.min_edge_radius_um = edge;
                    }
                    let asm_id = AssemblyId(sim.next_assembly_id);
                    sim.next_assembly_id += 1;
                    sim.assemblies.push(AssemblyInstance::single_part(
                        asm_id,
                        agent_pos,
                        flake,
                        Some(agent_id),
                        sim.time.tick,
                    ));
                    sim.humans[idx].held_assembly_id = Some(asm_id);
                    outcome.sharpness_gain = (10.0 / edge.max(0.05)).min(5.0);
                    if edge < 25.0 && sim.capabilities.first_cutting_edge_day.is_none() {
                        sim.record_physical_first(
                            "First made cutting edge (edge radius < 25 um)",
                            Some(agent_id),
                            |c, d| c.first_cutting_edge_day = Some(d),
                        );
                    }
                }
            }
        }
        ActionOp::Grind => {
            if let Some(ai) = ctx.nearby_asm_idx {
                let abrasive = sim.assemblies[ai].parts[0].clone();
                if evaluate_grind(&abrasive, &mut sim.assemblies[ai].parts[0], 45.0, table) {
                    let edge = sim.assemblies[ai].parts[0].geom.edge_radius_um;
                    let rough = sim.assemblies[ai].parts[0].geom.roughness_um;
                    sim.capabilities.min_edge_radius_um =
                        sim.capabilities.min_edge_radius_um.min(edge);
                    sim.capabilities.min_feature_tolerance_um =
                        sim.capabilities.min_feature_tolerance_um.min(rough);
                    if edge < 25.0 && sim.capabilities.first_cutting_edge_day.is_none() {
                        sim.record_physical_first(
                            "First made cutting edge via grinding (edge radius < 25 um)",
                            Some(agent_id),
                            |c, d| c.first_cutting_edge_day = Some(d),
                        );
                    }
                    outcome.sharpness_gain = 0.6;
                }
            }
        }
        ActionOp::Cut => {
            if let Some(ai) = ctx.nearby_asm_idx {
                let tool = sim.assemblies[ai].clone();
                let target_part = sim
                    .assemblies
                    .iter()
                    .enumerate()
                    .find(|(j, a)| *j != ai && a.pos.distance_2d_m(agent_pos) < 80.0)
                    .and_then(|(_, a)| a.primary_part())
                    .cloned();
                if let Some(tp) = target_part {
                    let cut = evaluate_cut(&tool, &tp, 60.0, table);
                    if cut.succeeded {
                        outcome.sharpness_gain = 0.4;
                        outcome.food_or_water_gain = 0.35;
                    }
                }
            }
        }
        ActionOp::Spin | ActionOp::Press | ActionOp::Bend => {
            let flow = sim
                .region
                .patch_at_pos(agent_pos.x_m, agent_pos.y_m)
                .ground
                .flowing_water_kg;
            let power_w = if flow > 10.0 {
                (flow * 0.25).clamp(15.0, 2500.0)
            } else if sim.capabilities.max_controlled_temp_k >= 1358.0 {
                45.0
            } else {
                0.0
            };
            if power_w > sim.capabilities.max_mechanical_power_w {
                sim.capabilities.max_mechanical_power_w = power_w;
                if sim.capabilities.first_non_muscle_power_day.is_none() {
                    sim.record_physical_first(
                        "First sustained non-muscle mechanical power",
                        Some(agent_id),
                        |c, d| c.first_non_muscle_power_day = Some(d),
                    );
                }
            }
            if sim.capabilities.max_controlled_temp_k >= 1358.0 {
                let wt = sim.config.constants.hidden_sense_wake_threshold;
                if sim.humans[idx]
                    .mind
                    .senses
                    .try_wake_hidden(ObsVec::MAGNETIC, 0.5, wt)
                {
                    sim.humans[idx].mind.recently_woken_channel = Some(ObsVec::MAGNETIC as u8);
                }
                if sim.humans[idx]
                    .mind
                    .senses
                    .try_wake_hidden(ObsVec::ELECTRICAL, 0.5, wt)
                {
                    sim.humans[idx].mind.recently_woken_channel = Some(ObsVec::ELECTRICAL as u8);
                }
            }
        }
        ActionOp::BundledSkill => {
            if let Some(skill) = sim.humans[idx]
                .mind
                .rule_bank
                .skills
                .iter()
                .find(|s| s.active && s.step_count > 0)
            {
                outcome.sharpness_gain = 0.25 * f32::from(skill.step_count);
            }
        }
        _ => {}
    }
}
