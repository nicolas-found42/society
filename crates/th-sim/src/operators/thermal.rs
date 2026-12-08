use crate::engine::Simulation;
use crate::operators::OperatorContext;
use th_core::{AssemblyId, PartId};
use th_materials::{MaterialMix, MaterialTable};
use th_mind::{ActionOp, OutcomeVec};
use th_objects::{
    AssemblyInstance, PartGeometry, PhysicalJoint, PhysicalPart, evaluate_enclosure,
};

pub fn execute(
    sim: &mut Simulation,
    op: ActionOp,
    ctx: OperatorContext,
    table: &MaterialTable,
    outcome: &mut OutcomeVec,
) {
    let agent_id = ctx.agent_id;
    let agent_pos = ctx.agent_pos;

    match op {
        ActionOp::Heat => {
            let fire_temp_k = {
                let patch = sim.region.patch_at_pos_mut(agent_pos.x_m, agent_pos.y_m);
                let fuel_add = 4.0f32;
                let before_f = patch.active_fire_fuel_kg;
                patch.active_fire_fuel_kg += fuel_add;
                sim.boundary_mass_delta_kg +=
                    f64::from(patch.active_fire_fuel_kg) - f64::from(before_f);
                let boost = 1.0 + 0.5 * patch.enclosure_insulation_r + 0.6 * patch.forced_airflow_m_s;
                let new_temp = (620.0 * boost).clamp(520.0, 2200.0);
                patch.active_fire_temp_k = patch.active_fire_temp_k.max(new_temp);
                outcome.heat_gain_k = (patch.active_fire_temp_k - patch.air.temp_k).max(0.0);
                patch.active_fire_temp_k
            };
            if fire_temp_k > sim.capabilities.max_controlled_temp_k {
                sim.capabilities.max_controlled_temp_k = fire_temp_k;
            }
            if fire_temp_k >= 520.0 && sim.capabilities.first_sustained_fire_day.is_none() {
                sim.record_physical_first(
                    "First sustained controlled fire (> 520 K)",
                    Some(agent_id),
                    |c, d| c.first_sustained_fire_day = Some(d),
                );
            }
            if fire_temp_k >= 900.0 && sim.assemblies.len() < 360 {
                let mut geom = PartGeometry::from_box_and_edge(0.25, 0.25, 0.015, 1.4, 3000.0, 1.2);
                geom.hollow_vol_m3 = 0.008;
                let part = PhysicalPart::new(
                    PartId(sim.next_part_id),
                    MaterialMix::pure(9),
                    geom,
                    1.4,
                    fire_temp_k,
                );
                sim.next_part_id += 1;
                sim.capabilities.record_mix_hash(part.mix.physical_hash());
                let asm_id = AssemblyId(sim.next_assembly_id);
                sim.next_assembly_id += 1;
                let new_asm = AssemblyInstance::single_part(
                    asm_id,
                    agent_pos,
                    part,
                    Some(agent_id),
                    sim.time.tick,
                );
                sim.boundary_mass_delta_kg += new_asm.total_mass_kg();
                sim.boundary_energy_delta_j +=
                    new_asm.total_thermal_energy_j(table) + new_asm.total_chemical_energy_j(table);
                sim.assemblies.push(new_asm);
                if sim.capabilities.first_fired_vessel_day.is_none() {
                    sim.record_physical_first(
                        "First fired hollow ceramic vessel (> 900 K)",
                        Some(agent_id),
                        |c, d| c.first_fired_vessel_day = Some(d),
                    );
                }
            }
        }
        ActionOp::Ventilate => {
            let patch = sim.region.patch_at_pos_mut(agent_pos.x_m, agent_pos.y_m);
            patch.forced_airflow_m_s = (patch.forced_airflow_m_s + 0.85).min(3.5);
            if patch.active_fire_fuel_kg > 0.05 {
                let enc = patch.enclosure_insulation_r.clamp(0.0, 2.0);
                let t = (850.0
                    + 550.0 * patch.forced_airflow_m_s * sim.config.constants.airflow_heat_boost
                    + 450.0 * enc)
                    .min(2350.0);
                patch.active_fire_temp_k = patch.active_fire_temp_k.max(t);
                if t > sim.capabilities.max_controlled_temp_k {
                    sim.capabilities.max_controlled_temp_k = t;
                }
                outcome.heat_gain_k = t - 293.0;
                if t >= 1358.0 && sim.capabilities.first_copper_melt_day.is_none() {
                    sim.record_physical_first(
                        "First controlled heat past copper melting point (1,358 K)",
                        Some(agent_id),
                        |c, d| c.first_copper_melt_day = Some(d),
                    );
                }
                if t >= 1811.0 && sim.capabilities.first_iron_melt_day.is_none() {
                    sim.record_physical_first(
                        "First controlled heat past iron melting point (1,811 K)",
                        Some(agent_id),
                        |c, d| c.first_iron_melt_day = Some(d),
                    );
                }
            }
        }
        ActionOp::Insulate | ActionOp::Bind => {
            if sim.assemblies.len() < 260 {
                let wall_geom = PartGeometry::from_box_and_edge(1.8, 1.4, 0.12, 8.0, 4000.0, 1.4);
                let mat_id = if sim.capabilities.max_controlled_temp_k > 950.0 {
                    12
                } else {
                    26
                };
                let p0 = PhysicalPart::new(
                    PartId(sim.next_part_id),
                    MaterialMix::pure(mat_id),
                    wall_geom,
                    8.0,
                    290.0,
                );
                let p1 = PhysicalPart::new(
                    PartId(sim.next_part_id + 1),
                    MaterialMix::pure(mat_id),
                    wall_geom,
                    8.0,
                    290.0,
                );
                let p2 = PhysicalPart::new(
                    PartId(sim.next_part_id + 2),
                    MaterialMix::pure(mat_id),
                    wall_geom,
                    8.0,
                    290.0,
                );
                sim.next_part_id += 3;

                let mut asm = AssemblyInstance::single_part(
                    AssemblyId(sim.next_assembly_id),
                    agent_pos,
                    p0,
                    Some(agent_id),
                    sim.time.tick,
                );
                sim.next_assembly_id += 1;
                asm.parts.push(p1);
                asm.parts.push(p2);
                asm.joints.push(PhysicalJoint {
                    part_a_idx: 0,
                    part_b_idx: 1,
                    binding_mix: MaterialMix::pure(41),
                    binding_mass_kg: 0.2,
                    shear_limit_n: 800.0,
                    torque_limit_nm: 250.0,
                    tightness_0_1: 0.85,
                });
                asm.joints.push(PhysicalJoint {
                    part_a_idx: 1,
                    part_b_idx: 2,
                    binding_mix: MaterialMix::pure(41),
                    binding_mass_kg: 0.2,
                    shear_limit_n: 800.0,
                    torque_limit_nm: 250.0,
                    tightness_0_1: 0.85,
                });
                let patch = sim.region.patch_at_pos_mut(agent_pos.x_m, agent_pos.y_m);
                if let Some(enc) =
                    evaluate_enclosure(&asm, patch.air.temp_k, patch.air.humidity_0_1, table)
                {
                    patch.enclosure_insulation_r =
                        patch.enclosure_insulation_r.max(enc.insulation_r);
                    patch.enclosure_rain_shield =
                        patch.enclosure_rain_shield.max(enc.rain_shield_0_1);
                    asm.enclosure = Some(enc);
                    outcome.shelter_gain = 1.0;
                    if sim.capabilities.first_enclosed_shelter_day.is_none() {
                        sim.record_physical_first(
                            "First enclosed shelter (joined insulating surfaces)",
                            Some(agent_id),
                            |c, d| c.first_enclosed_shelter_day = Some(d),
                        );
                    }
                }
                sim.boundary_mass_delta_kg += asm.total_mass_kg();
                sim.boundary_energy_delta_j +=
                    asm.total_thermal_energy_j(table) + asm.total_chemical_energy_j(table);
                sim.assemblies.push(asm);
            }
        }
        ActionOp::Cool => {
            if let Some(ai) = ctx.nearby_asm_idx {
                let e_before = sim.assemblies[ai].parts[0].thermal_energy_j(table);
                let p = &mut sim.assemblies[ai].parts[0];
                if p.temp_k > 600.0 {
                    let quench_rate = (p.temp_k - 293.0) / 2.5;
                    p.temp_k = 300.0;
                    p.crystallinity = (p.crystallinity + 0.35).min(1.0);
                    let e_after = p.thermal_energy_j(table);
                    sim.boundary_energy_delta_j += e_after - e_before;
                    sim.capabilities.max_quench_rate_k_s =
                        sim.capabilities.max_quench_rate_k_s.max(quench_rate);
                    outcome.sharpness_gain = 0.5;
                }
            }
        }
        _ => {}
    }
}
