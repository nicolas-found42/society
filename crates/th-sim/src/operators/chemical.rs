use crate::engine::Simulation;
use crate::operators::OperatorContext;
use th_core::{AssemblyId, PartId};
use th_materials::{MaterialMix, MaterialTable, rx_reaction_rate};
use th_mind::OutcomeVec;
use th_objects::{AssemblyInstance, PartGeometry, PhysicalPart};

pub fn execute(
    sim: &mut Simulation,
    ctx: OperatorContext,
    table: &MaterialTable,
    outcome: &mut OutcomeVec,
) {
    let agent_id = ctx.agent_id;
    let agent_pos = ctx.agent_pos;

    let hearth_t = sim
        .region
        .patch_at_pos(agent_pos.x_m, agent_pos.y_m)
        .active_fire_temp_k
        .max(sim.capabilities.max_controlled_temp_k * 0.85);
    let coke = &table.get(58).props;
    let ore = &table.get(63).props;
    let rate = rx_reaction_rate(coke, ore, hearth_t);
    if rate > 0.2 {
        let rx_gap = (coke.rx_polarity - ore.rx_polarity).abs();
        sim.capabilities.max_delta_rx_harnessed =
            sim.capabilities.max_delta_rx_harnessed.max(rx_gap);
        let refined_id = if hearth_t >= 1811.0 {
            87
        } else if hearth_t >= 1687.0 {
            183
        } else if hearth_t >= 1358.0 {
            81
        } else {
            56
        };
        let mix = MaterialMix::pure(refined_id);
        sim.capabilities.record_mix_hash(mix.physical_hash());
        if sim.assemblies.len() < 360 {
            let part = PhysicalPart::new(
                PartId(sim.next_part_id),
                mix,
                PartGeometry::from_box_and_edge(0.15, 0.05, 0.015, 0.8, 12.0, 0.3),
                0.8,
                hearth_t,
            );
            sim.next_part_id += 1;
            let new_asm = AssemblyInstance::single_part(
                AssemblyId(sim.next_assembly_id),
                agent_pos,
                part,
                Some(agent_id),
                sim.time.tick,
            );
            sim.boundary_mass_delta_kg += new_asm.total_mass_kg();
            sim.boundary_energy_delta_j +=
                new_asm.total_thermal_energy_j(table) + new_asm.total_chemical_energy_j(table);
            sim.assemblies.push(new_asm);
            sim.next_assembly_id += 1;
        }
        outcome.heat_gain_k = 120.0;
    }
}
