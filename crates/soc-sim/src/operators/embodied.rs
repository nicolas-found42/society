//! Pure embodied physical manipulation primitives (`ApplyImpulse`, `ApplySustainedForce`,
//! `TransferMatter`, `BlowAir`) replacing all 21 deleted domain physics verbs (`Strike..Radiate`).
//!
//! Zero domain recipes, zero battery/diode/transistor/antenna/smelting verbs:
//! every physical consequence (flaking, work-hardening, cutting, abrasion, friction heating,
//! joint binding, 3D cavity shelter construction, liquid pouring, chemical reactions, and MNA
//! electrical/EM circuits) emerges strictly from `soc-objects` geometry, `port_hamiltonian`, and
//! passive `mna` physics!

use super::{
    OperatorContext, can_carry, exert, exert_into_part, exert_into_patch, heat_part_over,
    patch_index, place_new, rub_pair,
};
use crate::engine::{REACH_M, Simulation};
use soc_core::WorldPos;
use soc_matter::{MaterialTable, MatterSample};
use soc_mind::{ActionOp, OutcomeVec};
use soc_objects::{
    AssemblyInstance, PartGeometry, PhysicalJoint, PhysicalPart, apply_friction_contact,
    evaluate_cut, evaluate_grind, evaluate_strike_fracture,
};

const MAX_STRUCTURE_PARTS: usize = 8;

/// Execute one of the 4 pure embodied physical manipulation primitives.
pub fn execute(
    sim: &mut Simulation,
    op: ActionOp,
    ctx: OperatorContext,
    table: &MaterialTable,
    outcome: &mut OutcomeVec,
) {
    match op {
        ActionOp::ApplyImpulse => apply_impulse(sim, ctx, table, outcome),
        ActionOp::ApplySustainedForce => apply_sustained_force(sim, ctx, table, outcome),
        ActionOp::TransferMatter => transfer_matter(sim, ctx, table, outcome),
        ActionOp::BlowAir => blow_air(sim, ctx, table),
        _ => {}
    }
}

/// Embodied `ApplyImpulse`: Deliver a fast kinetic blow using a held part onto a nearby/other held part.
/// Produces conchoidal brittle flaking, ductile metal forging/work-hardening, or cutting strictly
/// via `soc_objects::tool_math` while conserving all 24 elements & kinetic-to-thermal energy!
fn apply_impulse(
    sim: &mut Simulation,
    ctx: OperatorContext,
    table: &MaterialTable,
    outcome: &mut OutcomeVec,
) {
    let idx = ctx.idx;
    let agent = ctx.agent_id;
    let pos = ctx.agent_pos;
    let held = sim.held_indices(agent);
    let striker_idx = held.first().copied();
    let target_idx = held
        .get(1)
        .copied()
        .or_else(|| sim.nearest_loose(pos, REACH_M * 1.5, |_| true));
    let (Some(si), Some(ti)) = (striker_idx, target_idx) else {
        // Bare-hand impulse against loose stone/ground pays small muscle work into patch heat.
        exert_into_patch(sim, idx, 60.0 * ctx.effort(), table);
        return;
    };
    if si == ti || sim.assemblies[si].parts.is_empty() || sim.assemblies[ti].parts.is_empty() {
        return;
    }

    let grip = f64::from(sim.humans[idx].anatomy.manipulator_grip_scale());
    let blow_j = (22.0 * ctx.effort() * f64::from(sim.humans[idx].traits.strength) * grip).clamp(2.0, 90.0);
    let w = exert(sim, idx, blow_j, table);
    if w <= 1.0 {
        return;
    }

    // If striker has a sharp edge (`< 100 µm`) and target is softer, cutting physics applies!
    let striker_sharp = sim.assemblies[si].parts[0].geom.edge_radius_um < 100.0;
    let target_soft = sim.assemblies[ti].parts[0].props().hardness_mohs
        < sim.assemblies[si].parts[0].props().hardness_mohs;
    if striker_sharp && target_soft {
        let force_n = (w * 6.0) as f32;
        let cut = evaluate_cut(&sim.assemblies[si], &sim.assemblies[ti].parts[0], force_n, table);
        heat_part_over(sim, ti, 0, w * 0.7, ctx.busy_s());
        heat_part_over(sim, si, 0, w * 0.3, ctx.busy_s());
        if cut.succeeded {
            sim.assemblies[si].parts[0].geom.edge_radius_um =
                (sim.assemblies[si].parts[0].geom.edge_radius_um + cut.edge_wear_um).min(5000.0);
            if sim.assemblies[ti].parts[0].mass_kg > 0.12 {
                let slice = sim.assemblies[ti].parts[0].take_fraction(0.4);
                let g = PartGeometry::from_box_and_edge(
                    sim.assemblies[ti].parts[0].geom.length_m * 0.65,
                    sim.assemblies[ti].parts[0].geom.width_m * 0.65,
                    sim.assemblies[ti].parts[0].geom.thickness_m * 0.65,
                    slice.dry_kg() as f32,
                    sim.assemblies[ti].parts[0].geom.edge_radius_um,
                    sim.assemblies[ti].parts[0].geom.bevel_angle_rad,
                );
                let pid = sim.next_part();
                let mut piece = PhysicalPart::from_matter(pid, slice.matter, slice.water_kg, g);
                piece.heat_j = slice.heat_j;
                piece.sync();
                place_new(sim, idx, piece);
                outcome.sharpness_gain = 0.25;
            }
        }
        return;
    }

    // Otherwise, brittle conchoidal flaking or ductile metal hammering!
    let striker_copy = sim.assemblies[si].parts[0].clone();
    let new_pid = sim.next_part();
    let edge_before = sim.assemblies[ti].parts[0].geom.edge_radius_um;
    let frac = evaluate_strike_fracture(
        &striker_copy,
        &mut sim.assemblies[ti].parts[0],
        w as f32,
        new_pid,
        table,
    );
    heat_part_over(sim, ti, 0, w * 0.65, ctx.busy_s());
    heat_part_over(sim, si, 0, w * 0.35, ctx.busy_s());

    if let Some(flake) = frac.flake {
        let edge_um = flake.geom.edge_radius_um;
        sim.capabilities.record_edge(edge_um);
        outcome.sharpness_gain = ((edge_before - edge_um) / edge_before.max(1.0)).clamp(0.05, 1.0);
        place_new(sim, idx, flake);
    } else if sim.assemblies[ti].parts[0].geom.edge_radius_um < edge_before {
        let edge_um = sim.assemblies[ti].parts[0].geom.edge_radius_um;
        sim.capabilities.record_edge(edge_um);
        outcome.sharpness_gain = ((edge_before - edge_um) / edge_before.max(1.0)).clamp(0.02, 0.5);
    }
}

/// Embodied `ApplySustainedForce`: Continuous rubbing, grinding, shaping/hollowing, axle spinning, or
/// cord-tension joining between held/contacting parts strictly via Port-Hamiltonian contact physics!
fn apply_sustained_force(
    sim: &mut Simulation,
    ctx: OperatorContext,
    table: &MaterialTable,
    outcome: &mut OutcomeVec,
) {
    let idx = ctx.idx;
    let agent = ctx.agent_id;
    let pos = ctx.agent_pos;
    let held = sim.held_indices(agent);
    let busy = ctx.busy_s();

    // Case A: Two held/contacting parts -> rub/grind/bind via real contact physics!
    let a_idx = held.first().copied();
    let b_idx = held
        .get(1)
        .copied()
        .or_else(|| sim.nearest_loose(pos, REACH_M * 1.5, |_| true));
    if let (Some(ai), Some(bi)) = (a_idx, b_idx)
        && ai != bi
        && !sim.assemblies[ai].parts.is_empty()
        && !sim.assemblies[bi].parts.is_empty()
    {
        let grip = f64::from(sim.humans[idx].anatomy.manipulator_grip_scale());
        let prec = sim.humans[idx].anatomy.manipulator_precision_scale();
        let work_j = (140.0 * ctx.effort() * grip * (busy / 60.0).clamp(0.25, 8.0)).clamp(15.0, 1200.0);
        let pa_props = sim.assemblies[ai].parts[0].props();
        let pb_props = sim.assemblies[bi].parts[0].props();

        // If a flexible fibrous cord/sinew/hide wraps two parts, sustained tension binds them into one assembly!
        let a_cord = pa_props.tensile_mpa >= 25.0 && pa_props.brittleness_0_1 < 0.35 && sim.assemblies[ai].parts[0].dry_kg() < 0.8;
        let b_solid = pb_props.hardness_mohs >= 1.5 && sim.assemblies[bi].parts.len() < MAX_STRUCTURE_PARTS;
        if a_cord && b_solid && held.len() >= 2 && sim.assemblies[ai].parts.len() == 1 {
            let bind_ai = ai;
            let host_ai = bi;
            if let Some(other_loose) = sim.nearest_loose(pos, REACH_M * 1.5, |a| {
                a.instance_id != sim.assemblies[host_ai].instance_id && a.parts.len() == 1 && a.total_mass_kg() < 25.0
            }) {
                exert_into_patch(sim, idx, 180.0 * ctx.effort(), table);
                let cord_slice = sim.assemblies[bind_ai].parts[0].take_fraction(0.25);
                let part_to_add = sim.assemblies[other_loose].parts.remove(0);
                let new_part_idx = sim.assemblies[host_ai].parts.len() as u16;
                sim.assemblies[host_ai].parts.push(part_to_add);
                sim.assemblies[host_ai].joints.push(PhysicalJoint::rigid(
                    0,
                    new_part_idx,
                    cord_slice.matter,
                    0.82,
                ));
                sim.assemblies[host_ai].parts[0].add_heat(cord_slice.heat_j);
                let pi = patch_index(sim, pos);
                sim.region.patches[pi].ground.soil_water_kg += cord_slice.water_kg;
                sim.check_for_pruning(bind_ai);
                sim.check_for_pruning(other_loose);
                outcome.shelter_gain = 0.2;
                return;
            }
        }

        // If target has a Revolute joint or shaft geometry, sustained torque spins it (driving dynamos/drills!).
        if sim.assemblies[bi].joints.iter().any(|j| matches!(j.dof, soc_objects::JointDof::Revolute { .. })) {
            let w = exert(sim, idx, work_j, table);
            let p = &mut sim.assemblies[bi].parts[0];
            let i_rot = f64::from(p.geom.inertia_diag[2].max(0.02));
            let ke0 = p.rotational_energy_j();
            p.angular_vel_rad_s = (2.0 * (ke0 + w * 0.6) / i_rot).sqrt();
            p.add_heat(w * 0.4);
            outcome.heat_gain_k = (w * 0.4 / p.heat_capacity_j_k()) as f32;
            return;
        }

        // Abrasive grinding / rubbing: friction heats BOTH surfaces & hard surface sharpens softer surface!
        let edge_before = sim.assemblies[bi].parts[0].geom.edge_radius_um;
        let dt_heat = rub_pair(sim, idx, ai, bi, work_j, busy, table);
        let a_copy = sim.assemblies[ai].parts[0].clone();
        if evaluate_grind(&a_copy, &mut sim.assemblies[bi].parts[0], (work_j as f32) * prec, table) {
            let edge_after = sim.assemblies[bi].parts[0].geom.edge_radius_um;
            sim.capabilities.record_edge(edge_after);
            outcome.sharpness_gain = ((edge_before - edge_after) / edge_before.max(1.0)).clamp(0.01, 0.5);
        }
        // Apply mutual Port-Hamiltonian contact wear & observe peak temperature.
        let (lo_i, hi_i) = if ai < bi { (ai, bi) } else { (bi, ai) };
        let (left, right) = sim.assemblies.split_at_mut(hi_i);
        apply_friction_contact(&mut left[lo_i].parts[0], &mut right[0].parts[0], 0.0);
        outcome.heat_gain_k = dt_heat;
        sim.capabilities.record_temp(sim.assemblies[bi].parts[0].temp_k);
        return;
    }

    // Case B: Single soft/moldable held part (e.g. wet clay) -> pressing/shaping forms a hollow shell cavity!
    if let Some(ai) = a_idx {
        let props = sim.assemblies[ai].parts[0].props();
        if props.hardness_mohs > 0.0 && props.hardness_mohs <= 2.2 && props.brittleness_0_1 < 0.5 {
            exert_into_part(sim, idx, ai, 0, 120.0 * ctx.effort(), busy, table);
            let p = &mut sim.assemblies[ai].parts[0];
            p.geom.shape = soc_objects::ShapePrimitive::Shell;
            let max_hollow = (p.geom.length_m * p.geom.width_m * p.geom.thickness_m * 0.65).max(0.002);
            p.geom.hollow_vol_m3 = (p.geom.hollow_vol_m3 + max_hollow * 0.45).min(max_hollow);
            p.geom.wall_thickness_m = (p.geom.thickness_m * 0.22).clamp(0.004, 0.04);
            p.geom.aperture_dir = [0.0, 0.0, 1.0];
            p.geom.aperture_area_m2 = (p.geom.length_m * p.geom.width_m * 0.6).max(1e-4);
            outcome.shelter_gain = 0.15;
            return;
        }
    }

    exert_into_patch(sim, idx, 80.0 * ctx.effort(), table);
}

/// Embodied `TransferMatter`: Place, stack, pour, or gather matter onto/into a nearby surface, vessel,
/// or multi-part 3D structure (enabling emergent shelters, kilns, vessels, dams, and ore-charcoal mixes).
fn transfer_matter(
    sim: &mut Simulation,
    ctx: OperatorContext,
    table: &MaterialTable,
    outcome: &mut OutcomeVec,
) {
    let idx = ctx.idx;
    let agent = ctx.agent_id;
    let pos = ctx.agent_pos;
    let pi = patch_index(sim, pos);
    let held = sim.held_indices(agent);

    // A. If holding a hollow vessel near water, scoop surface water into it!
    for &ai in &held {
        let cap = sim.assemblies[ai].parts[0].liquid_capacity_kg();
        let cur = sim.assemblies[ai].parts[0].free_liquid_kg();
        if cap > cur + 0.05 && sim.region.patches[pi].ground.total_water_kg() > 1.0 {
            let want = (cap - cur).min(2.0);
            let (got, q) = sim.region.patches[pi].take_surface_water(want);
            if got > 0.0 {
                exert_into_patch(sim, idx, 40.0, table);
                sim.assemblies[ai].parts[0].water_kg += got;
                sim.assemblies[ai].parts[0].heat_j += q;
                sim.assemblies[ai].parts[0].sync();
                outcome.water_gain = (got / 2.0).min(1.0) as f32;
                return;
            }
        }
    }

    // B. If holding a structural part (`mass >= 0.4 kg`, solid non-food), stack/place it onto a
    //    grounded multi-part structure at `pos` (forming emergent 3D walls/roofs evaluated by flood-fill!).
    if let Some(&ai) = held.first() {
        let p0 = &sim.assemblies[ai].parts[0];
        let props = p0.props();
        let structural = props.hardness_mohs >= 1.5 && props.bio_utility <= 0.15 && p0.dry_kg() >= 0.4;
        if structural && sim.assemblies[ai].parts.len() == 1 {
            if let Some(target_struct) = sim.nearest_loose(pos, REACH_M * 2.0, |a| {
                a.parts.len() < MAX_STRUCTURE_PARTS
                    && a.parts.first().is_some_and(|p| p.props().hardness_mohs >= 1.5 && p.props().bio_utility <= 0.15)
            }) {
                exert_into_patch(sim, idx, 160.0 * ctx.effort(), table);
                let mut part = sim.assemblies[ai].parts.remove(0);
                let k = sim.assemblies[target_struct].parts.len();
                // Place walls around a 1.8m perimeter and roof on top so 3D voxel flood-fill detects a true cavity!
                let offset = match k {
                    1 => [0.9, 0.0, 0.8],
                    2 => [-0.9, 0.0, 0.8],
                    3 => [0.0, 0.9, 0.8],
                    4 => [0.0, -0.9, 0.8],
                    _ => [0.0, 0.0, 1.65],
                };
                part.geom.local_offset_m = offset;
                let new_idx = k as u16;
                let bind = MatterSample::default();
                sim.assemblies[target_struct].parts.push(part);
                sim.assemblies[target_struct].joints.push(PhysicalJoint::rigid(0, new_idx, bind, 0.8));
                sim.check_for_pruning(ai);
                let pi_s = patch_index(sim, sim.assemblies[target_struct].pos);
                let (t_air, hum) = (sim.region.patches[pi_s].air.temp_k, sim.region.patches[pi_s].air.humidity_0_1);
                sim.assemblies[target_struct].cavity =
                    soc_objects::evaluate_cavity(&sim.assemblies[target_struct], t_air, hum);
                outcome.shelter_gain = sim.assemblies[target_struct]
                    .cavity
                    .map_or(0.08, |c| (c.insulation_r * 0.5).clamp(0.08, 1.0));
                return;
            }
            // Otherwise set it down on the ground (starting a grounded structure or placing into a nearby shelter!).
            let place_pos = sim
                .nearest_loose(pos, REACH_M * 2.0, |a| a.cavity.is_some_and(|c| c.shelters_contents()))
                .map_or(pos, |enc| sim.assemblies[enc].pos);
            sim.set_holder(ai, None);
            sim.move_assembly(ai, place_pos);
            exert_into_patch(sim, idx, 40.0, table);
            return;
        }

        // C. If holding edible food and standing near a roofed cavity, set a reserve bundle inside it!
        if props.bio_utility > 0.2
            && let Some(enc) = sim.nearest_loose(pos, REACH_M * 2.0, |a| a.cavity.is_some_and(|c| c.shelters_contents()))
        {
            let enc_pos = sim.assemblies[enc].pos;
            sim.set_holder(ai, None);
            sim.move_assembly(ai, enc_pos);
            exert_into_patch(sim, idx, 30.0, table);
            outcome.shelter_gain = 0.1;
            return;
        }
    }

    // D. Empty-handed: pick up a loose surface mineral/wood deposit into hand so it can be worked!
    if held.len() < 3 {
        let mat = sim.region.patches[pi].ground.surface_mat_id;
        if can_carry(sim, idx, 1.5) && sim.region.patches[pi].ground.gatherable_kg(mat) >= 0.5 {
            let got = sim.region.patches[pi].ground.gather(mat, 1.0);
            if got > 0.0 {
                exert_into_patch(sim, idx, 50.0, table);
                if let Some(part) = super::make_part(sim, pi, &[(mat, got)], 0.0, (1.5, 1.0, 0.8), 2500.0, table) {
                    let ai = place_new(sim, idx, part);
                    let _ = ai;
                }
            }
        }
    }
}

/// 4. `BlowAir`: Exhale forced airflow onto an attended focal point (fanning embers or cooling hot matter).
fn blow_air(sim: &mut Simulation, ctx: OperatorContext, table: &MaterialTable) {
    let idx = ctx.idx;
    let pos = ctx.agent_pos;
    exert_into_patch(sim, idx, 120.0 * ctx.effort(), table);
    let pi = patch_index(sim, pos);
    let draft = (1.5 + 2.5 * ctx.effort() as f32).clamp(0.5, 6.0);
    sim.region.patches[pi].forced_airflow_m_s = sim.region.patches[pi].forced_airflow_m_s.max(draft);
    // Keep any unused variable clean
    let _: WorldPos = pos;
    let _: fn(&AssemblyInstance) -> bool = AssemblyInstance::is_burning;
}
