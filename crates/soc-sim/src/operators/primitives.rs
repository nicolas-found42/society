//! Execution of ALL 10 Irreducible Embodied `MotorPrimitive`s on Conserved Physics
//! (Issue #52 Phase 4, US #27, #29, #30 & Decision §6).
//!
//! 1. `Locomote { dir_rad, speed_frac }`
//! 2. `Orient { yaw_rad, pitch_rad, focus_dist_m }`
//! 3. `GraspRelease { hand, target_slot, grip_force_frac }`
//! 4. `ApplyImpulse { hand, dir_vec, energy_frac }`
//! 5. `ApplySustainedForce { hands_mode, force_vec, torque_nm, oscillatory_hz }`
//! 6. `TransferMatter { source, dest, rate_frac }`
//! 7. `AttachDetachBody { zone, assembly_slot, attach }`
//! 8. `IngestExhale { mode, rate_frac }`
//! 9. `EmitAcoustic { pitch_band, formant_vec, amplitude_frac }`
//! 10. `AlterSurface { hand, stroke_vec, pressure_frac }`

use super::{
    MotorContext, can_carry, dump_slice, exert, exert_into_part, exert_into_patch, heat_part_over,
    held_by_mass, make_part, patch_index, pick_up, place_new, rub_pair, walk_heading,
};
use crate::body;
use crate::engine::{REACH_M, Simulation, edible_energy_j};
use soc_biology::{FloraGenome, evaluate_garment_protection};
use soc_core::{SkinZone, SplitMix64};
use soc_matter::{Element, MaterialTable};
use soc_mind::{HandSide, HandsMode, IngestMode, MatterEndpoint, MotorPrimitive, PerceptualField};
use soc_objects::{
    PartGeometry, PhysicalJoint, PhysicalPart, SurfaceMarkGrid, apply_friction_contact,
    evaluate_cut, evaluate_grind, evaluate_strike_fracture,
};
use soc_world::AcousticPacket;

const MAX_STRUCTURE_PARTS: usize = 8;
const PICK_KG_S: f64 = 1.0 / 600.0;
const PICK_J_PER_KG: f64 = 1500.0;
const DRINK_KG_S: f64 = 1.0 / 60.0;

pub fn execute(sim: &mut Simulation, ctx: MotorContext, field: &PerceptualField, table: &MaterialTable) {
    match ctx.action.primitive {
        MotorPrimitive::Locomote { dir_rad, speed_frac } => {
            exec_locomote(sim, ctx, field, dir_rad, speed_frac, table);
        }
        MotorPrimitive::Orient {
            yaw_rad,
            pitch_rad,
            focus_dist_m,
        } => {
            exec_orient(sim, ctx, yaw_rad, pitch_rad, focus_dist_m);
        }
        MotorPrimitive::GraspRelease {
            hand,
            target_slot,
            grip_force_frac,
        } => {
            exec_grasp_release(sim, ctx, hand, target_slot, grip_force_frac, table);
        }
        MotorPrimitive::ApplyImpulse {
            hand,
            dir_vec,
            energy_frac,
        } => {
            exec_apply_impulse(sim, ctx, hand, dir_vec, energy_frac, table);
        }
        MotorPrimitive::ApplySustainedForce {
            hands_mode,
            force_vec,
            torque_nm,
            oscillatory_hz,
        } => {
            exec_apply_sustained_force(sim, ctx, hands_mode, force_vec, torque_nm, oscillatory_hz, table);
        }
        MotorPrimitive::TransferMatter {
            source,
            dest,
            rate_frac,
        } => {
            exec_transfer_matter(sim, ctx, source, dest, rate_frac, table);
        }
        MotorPrimitive::AttachDetachBody {
            zone,
            assembly_slot,
            attach,
        } => {
            exec_attach_detach_body(sim, ctx, zone, assembly_slot, attach);
        }
        MotorPrimitive::IngestExhale { mode, rate_frac } => {
            exec_ingest_exhale(sim, ctx, mode, rate_frac, table);
        }
        MotorPrimitive::EmitAcoustic {
            pitch_band,
            formant_vec,
            amplitude_frac,
        } => {
            exec_emit_acoustic(sim, ctx, pitch_band, formant_vec, amplitude_frac);
        }
        MotorPrimitive::AlterSurface {
            hand,
            stroke_vec,
            pressure_frac,
        } => {
            exec_alter_surface(sim, ctx, hand, stroke_vec, pressure_frac, table);
        }
    }
}

/// Primitive 1 (`Locomote`): Bipedal/crawl movement paying exact metabolic work into patch heat.
/// Naturally decelerates to stop upon arriving at the relevant sensed target along `dir_rad`!
fn exec_locomote(
    sim: &mut Simulation,
    ctx: MotorContext,
    field: &PerceptualField,
    dir_rad: f32,
    speed_frac: f32,
    table: &MaterialTable,
) {
    let idx = ctx.idx;
    let is_fleeing = field.intero.threat_arousal > 0.35;
    // Match deceleration ONLY against the bearing aligned with the active homeostatic gradient
    // so stray pebbles or peers along the ray never cut short a walk to water or food!
    let primary_target = if field.intero.hydration_deficit > 0.10 && !field.surface_water_underfoot && !field.holding_liquid {
        field.nearest_water
    } else if field.intero.energy_deficit > 0.08 && !field.holding_edible {
        field.nearest_edible
    } else if field.intero.thermal_cold_error > 0.18 || field.intero.thermal_heat_error > 0.25 {
        field.nearest_shelter
    } else {
        field
            .nearest_loose_solid
            .or(field.nearest_edible)
            .or(field.nearest_peer)
    };
    let stop_cap = if is_fleeing {
        None
    } else {
        primary_target
            .filter(|b| {
                let diff = (b.dir_rad - dir_rad).sin().atan2((b.dir_rad - dir_rad).cos()).abs();
                diff < 0.55 && b.dist_m > 0.25
            })
            .map(|b| f64::from(b.dist_m))
            .or(Some(80.0))
    };
    let walked_m = walk_heading(sim, idx, dir_rad, speed_frac, ctx.busy_s(), stop_cap, ctx.world_span, table);
    let speed_m_s = (super::WALK_M_S * f64::from(sim.humans[idx].anatomy.locomotion_speed_scale()) * f64::from(speed_frac.clamp(0.05, 1.0))).max(0.2);
    let rem_s = (ctx.busy_s() - walked_m / speed_m_s).max(0.0);

    // If the person arrived at surface water while thirsty on this macro step, sip immediately.
    let pos = sim.humans[idx].pos;
    let pi = patch_index(sim, pos);
    let surf = sim.region.patches[pi].ground.standing_water_kg + sim.region.patches[pi].ground.flowing_water_kg;
    if surf > 1.0 && sim.humans[idx].water_ratio() < 0.96 {
        let want = (sim.humans[idx].nominal_kg().1 - sim.humans[idx].water_kg).clamp(0.0, 6.0);
        let drank = body::drink_from_patch(&mut sim.humans[idx], &mut sim.region.patches[pi], want, table);
        let wm = sim.region.patches[pi].ground.water_microbes;
        if drank > 0.0 && wm.load_0_1 > 0.30 {
            sim.expose_human_microbe(idx, wm.genome, wm.load_0_1);
        }
    }
    // If the person arrived within reach of an edible plant with remaining bout time while hungry,
    // immediately grasp & harvest (avoiding spending an entire 4-12h macro slot on a 20-second walk!).
    if rem_s >= 180.0
        && (sim.humans[idx].fed_ratio(table) < 1.02 || !field.holding_edible)
        && sim
            .ecology
            .nearest_plant_matching(pos.x_m, pos.y_m, REACH_M * 1.8, |p| {
                p.harvest_kg > 0.02 && p.genome.harvest_is_edible()
            })
            .is_some()
    {
        harvest_edible_bout(sim, idx, rem_s, ctx.effort(), ctx.world_span, table);
    }
}

/// Primitive 2 (`Orient`): Directs visual/auditory/tactile gaze cone, eases fatigue, raises focal
/// sensory precision, and visually decodes nearby `16×16` `SurfaceMarkGrid`s strictly via private
/// CPC!
fn exec_orient(sim: &mut Simulation, ctx: MotorContext, yaw_rad: f32, _pitch_rad: f32, focus_dist_m: f32) {
    let idx = ctx.idx;
    let h = &mut sim.humans[idx];
    h.mind.gaze_yaw_rad = yaw_rad;
    // Calm orientation/rest recovers neuromuscular fatigue.
    h.fatigue_0_1 = (h.fatigue_0_1 - (ctx.busy_s() / (5.5 * 3600.0)) as f32).max(0.0);
    // Focused attention gently sharpens active bare sensory channels.
    for ch in 0..6 {
        h.mind.senses.improve_precision(ch, 0.0004);
    }

    // Visually perceive any marked surface within the attended focus cone (`ZERO bincode`!).
    let pos = h.pos;
    let my_id = h.id;
    let z_joint = h.mind.world_model.belief_z;
    let range = f64::from(focus_dist_m.clamp(2.0, 6.0));
    let marked = sim
        .assemblies
        .iter()
        .filter(|a| a.pos.distance_2d_m(pos) <= range)
        .find_map(|a| {
            a.surface_marks
                .as_ref()
                .filter(|m| m.has_visible_marks())
                .map(|m| (m.extract_visual_features(), m.last_author_id))
        });
    if let Some((feats, author_opt)) = marked {
        let (_, conf) = sim.humans[idx].mind.cpc.observe_surface_glyph(feats, z_joint, 1.0);
        if conf > 0.35
            && let Some(author) = author_opt
            && author != my_id
            && sim.humans.iter().any(|o| o.id == author && !o.alive)
        {
            sim.capabilities.first_recorded_rule_outlived_author = true;
        }
    }
}

/// Primitive 3 (`GraspRelease`): Closes (`grip_force_frac > 0.1`) or opens (`<= 0.1`) manipulator
/// on a reachable plant harvest, loose solid, calm non-predator fauna, or held seed!
fn exec_grasp_release(
    sim: &mut Simulation,
    ctx: MotorContext,
    _hand: HandSide,
    target_slot: u8,
    grip_force_frac: f32,
    table: &MaterialTable,
) {
    let idx = ctx.idx;
    let pos = sim.humans[idx].pos;

    // Release (`grip_force_frac <= 0.1`): open fingers on a held item (if edible seed, drop onto soil!).
    if grip_force_frac <= 0.1 {
        let held = held_by_mass(sim, idx);
        if let Some(&ai) = held.last() {
            if target_slot == 3 && try_germinate_from_assembly(sim, idx, ai, table) {
                return;
            }
            sim.set_holder(ai, None);
            sim.move_assembly(ai, pos);
        }
        return;
    }

    // Grasp slot 0: reachable edible morsel OR bearing edible plant harvest bout!
    if target_slot == 0 {
        if let Some(ai) = sim.nearest_loose(pos, REACH_M * 1.4, |a| {
            !a.is_burning() && a.parts.iter().any(|p| p.dry_kg() >= 0.005 && p.props().bio_utility > 0.1 && body::chewable(&p.props()) && !body::tastes_bitter(p, table))
        }) {
            pick_up(sim, idx, ai);
            return;
        }
        if harvest_edible_bout(sim, idx, ctx.dt_s.clamp(60.0, 10_800.0), ctx.effort(), ctx.world_span, table) {
            return;
        }
    }

    // Grasp slot 2: gentle non-harmful tactile contact with nearby non-predator fauna!
    if target_slot == 2 {
        let near_fauna = sim
            .ecology
            .animals
            .iter()
            .enumerate()
            .filter(|(_, a)| !a.is_predator && !a.dead && a.pos.distance_2d_m(pos) <= REACH_M * 3.0)
            .min_by(|(_, a), (_, b)| a.pos.distance_2d_m(pos).total_cmp(&b.pos.distance_2d_m(pos)).then(a.id.cmp(&b.id)))
            .map(|(i, _)| i);
        if let Some(ai) = near_fauna {
            let a = &sim.ecology.animals[ai];
            let pi = patch_index(sim, a.pos);
            let patch = &sim.region.patches[pi];
            if sim.humans[idx].intero.energy_deficit > 0.20 && grip_force_frac > 0.6
                && a.genome.aquatic_tolerance_0_1() > 0.65 && a.body_kg > 0.05
                && a.body_kg <= 3.0 * f64::from(sim.humans[idx].traits.strength)
                && patch.ground.water_depth_m(patch.area_m2) > 0.25 && can_carry(sim, idx, a.body_kg)
            {
                let mass = a.body_kg;
                let location = a.pos;
                let comp = a.composition().map(|(id, f)| (id, mass * f));
                let cost = mass * 80.0;
                if exert_into_patch(sim, idx, cost, table) >= cost * 0.99
                    && let Some(part) = make_part(sim, pi, &comp, 0.0, (3.0, 1.0, 1.0), 1000.0, table)
                {
                    sim.ecology.animals[ai].take_body(mass);
                    sim.ecology.animals[ai].dead = true;
                    sim.ecology.hunting_pressure.disturb(location, &sim.region, 0.5);
                    sim.mark_fauna_changed();
                    place_new(sim, idx, part);
                    return;
                }
            }
            exert_into_patch(sim, idx, 25.0 * ctx.effort(), table);
            let a = &mut sim.ecology.animals[ai];
            a.reflex.on_nonharmful_interaction(a.genome.habituation_plasticity(), (grip_force_frac * ctx.effort() as f32).clamp(0.2, 1.5));
            return;
        }
    }

    // Default / slot 1: pick up nearest reachable loose solid object (stone, wood, hide, clay, vessel).
    if let Some(ai) = sim.nearest_loose(pos, REACH_M * 1.4, |a| !a.is_burning()) {
        pick_up(sim, idx, ai);
    }
}

/// Multi-plant conserved edible gathering bout inside one macro wake interval (pays exact walking +
/// picking muscle work for every step and gram, merges soft harvest into a held ration bundle).
fn harvest_edible_bout(
    sim: &mut Simulation,
    idx: usize,
    budget_s: f64,
    effort: f64,
    world_span: f64,
    table: &MaterialTable,
) -> bool {
    let agent_id = sim.humans[idx].id;
    let mut rem_s = budget_s;
    let mut harvested_any = false;
    for visit in 0..4 {
        if rem_s < 60.0 {
            break;
        }
        let pos = sim.humans[idx].pos;
        let search_r = if visit == 0 { REACH_M * 2.0 } else { 45.0 };
        let Some((pli, dist)) = sim
            .ecology
            .nearest_plant_matching(pos.x_m, pos.y_m, search_r, |p| {
                p.harvest_kg > 0.02 && p.genome.harvest_is_edible()
            })
        else {
            break;
        };
        if dist > REACH_M {
            let ppos = sim.ecology.plants[pli].pos;
            let dir = (ppos.y_m - pos.y_m).atan2(ppos.x_m - pos.x_m) as f32;
            let walked = walk_heading(sim, idx, dir, 0.9, rem_s, Some(dist), world_span, table);
            rem_s = (rem_s - walked / super::WALK_M_S).max(0.0);
            if sim.humans[idx].pos.distance_2d_m(ppos) > REACH_M * 1.5 || rem_s < 30.0 {
                break;
            }
        }
        let pos = sim.humans[idx].pos;
        let mut kg = (PICK_KG_S * rem_s * effort)
            .min(sim.ecology.plants[pli].harvest_kg)
            .min(3.5);
        let will_eat = sim.humans[idx].fed_ratio(table) < 1.03 && sim.humans[idx].gut_room_kg() > 0.15;
        while !will_eat && kg > 0.02 && !can_carry(sim, idx, kg) {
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
        rem_s = (rem_s - kg / PICK_KG_S).max(0.0);
        let plant = &mut sim.ecology.plants[pli];
        plant.harvest_kg -= kg;
        let mat = plant.harvest_mat_id;
        if plant.is_selected_lineage() {
            sim.ecology.cultivated_harvests += 1;
        }
        let pi = patch_index(sim, pos);
        soc_world::record_harvest_exhaustion(&mut sim.region.patches[pi], kg);
        let Some(mut part) = make_part(sim, pi, &[(mat, kg)], 0.0, (1.0, 1.0, 1.0), 2000.0, table) else {
            break;
        };
        harvested_any = true;
        if will_eat && body::chewable(&part.props()) && !body::tastes_bitter(&part, table) {
            let bite_kg = (1.4 * (budget_s / 3600.0).max(1.0)).min(3.5).min(sim.humans[idx].gut_room_kg());
            let frac = (bite_kg / part.total_kg().max(1e-9)).min(1.0);
            if frac > 0.0 {
                let microbes = part.microbes;
                let slice = part.take_fraction(frac);
                sim.eat_food_slice(idx, pi, slice, microbes, table);
            }
            if part.dry_kg() < 0.05 {
                sim.region.patches[pi].ground.add_loose_matter(&part.matter);
                sim.region.patches[pi].ground.soil_water_kg += part.water_kg;
                sim.region.patches[pi].add_heat(part.heat_j);
                part.matter = soc_matter::MatterSample::default();
                part.water_kg = 0.0;
                part.heat_j = 0.0;
            }
        }
        if part.dry_kg() > 1e-6 {
            let mut merged = false;
            if can_carry(sim, idx, part.total_kg()) {
                for ai in sim.held_indices(agent_id) {
                    if sim.assemblies[ai].parts.len() == 1 {
                        let dst = &mut sim.assemblies[ai].parts[0];
                        if dst.matter.bonds.carbohydrate > 0.95
                            && part.matter.bonds.carbohydrate > 0.95
                            && body::chewable(&dst.props())
                            && dst.total_kg() + part.total_kg() <= 9.0
                        {
                            let slice = part.take_fraction(1.0);
                            dst.absorb(&slice);
                            merged = true;
                            break;
                        }
                    }
                }
            }
            if !merged {
                place_new(sim, idx, part);
            }
        }
        let held_food: f64 = sim
            .held_indices(agent_id)
            .into_iter()
            .flat_map(|ai| sim.assemblies[ai].parts.iter())
            .filter(|p| body::chewable(&p.props()) && !body::tastes_bitter(p, table))
            .map(PhysicalPart::dry_kg)
            .sum();
        if sim.humans[idx].fed_ratio(table) >= 1.02 && held_food >= 2.2 {
            break;
        }
    }
    harvested_any
}

/// Primitive 4 (`ApplyImpulse`): Fast kinetic blow, throw, or shove via held assembly or bare
/// limb. Produces conchoidal flaking, sharp-edge cutting, forging, or fauna trauma purely via
/// `soc-objects`!
fn exec_apply_impulse(
    sim: &mut Simulation,
    ctx: MotorContext,
    _hand: HandSide,
    _dir_vec: [f32; 3],
    energy_frac: f32,
    table: &MaterialTable,
) {
    let idx = ctx.idx;
    let agent = ctx.agent_id;
    let pos = ctx.agent_pos;
    let held = sim.held_indices(agent);
    // Select the hardest held rigid solid as the striker and a distinct rigid solid as the target
    // (avoid swinging soft berries/food against flint when holding both!).
    let striker_idx = held
        .iter()
        .copied()
        .filter(|&ai| !sim.assemblies[ai].parts.is_empty() && sim.assemblies[ai].parts[0].props().hardness_mohs >= 2.0)
        .max_by(|&a, &b| {
            sim.assemblies[a].parts[0]
                .props()
                .hardness_mohs
                .total_cmp(&sim.assemblies[b].parts[0].props().hardness_mohs)
                .then(a.cmp(&b))
        })
        .or_else(|| held.first().copied());
    let target_idx = held
        .iter()
        .copied()
        .find(|&ai| {
            Some(ai) != striker_idx
                && !sim.assemblies[ai].parts.is_empty()
                && sim.assemblies[ai].parts[0].props().hardness_mohs >= 1.2
        })
        .or_else(|| {
            sim.nearest_loose(pos, REACH_M * 1.8, |a| {
                !a.parts.is_empty() && a.parts[0].props().hardness_mohs >= 1.2
            })
        })
        .or_else(|| held.get(1).copied())
        .or_else(|| sim.nearest_loose(pos, REACH_M * 1.5, |_| true));

    let grip = f64::from(sim.humans[idx].anatomy.manipulator_grip_scale());
    let blow_j = (28.0 * ctx.effort() * f64::from(energy_frac.clamp(0.15, 1.0)) * f64::from(sim.humans[idx].traits.strength) * grip)
        .clamp(4.0, 95.0);

    let (Some(si), Some(ti)) = (striker_idx, target_idx) else {
        // Check if an aggressive animal is in reach to shove/strike!
        if let Some((ai, _)) = sim
            .ecology
            .animals
            .iter()
            .enumerate()
            .filter(|(_, a)| !a.dead && a.pos.distance_2d_m(pos) <= REACH_M * 1.8)
            .min_by(|(_, a), (_, b)| a.pos.distance_2d_m(pos).total_cmp(&b.pos.distance_2d_m(pos)))
        {
            let w = exert_into_patch(sim, idx, blow_j, table);
            let dmg = (w / 220.0).clamp(0.05, 0.5) as f32;
            let a = &mut sim.ecology.animals[ai];
            a.health_0_1 = (a.health_0_1 - dmg).max(0.0);
            a.reflex.on_aversive_stimulus(dmg * 2.0);
            if a.health_0_1 <= 0.0 {
                a.dead = true;
            }
            sim.ecology.hunting_pressure.disturb(a.pos, &sim.region, if a.dead { 0.5 } else { dmg });
            sim.mark_fauna_changed();
        } else {
            exert_into_patch(sim, idx, blow_j * 0.5, table);
        }
        return;
    };
    if si == ti || sim.assemblies[si].parts.is_empty() || sim.assemblies[ti].parts.is_empty() {
        return;
    }

    let w = exert(sim, idx, blow_j, table);
    if w <= 1.0 {
        return;
    }

    // Sharp striker (< 100 µm) against softer target -> cutting physics!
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
            }
        }
        return;
    }

    // Conchoidal brittle flaking or ductile hammering (Newton's 3rd law: symmetric impact impulse
    // can flake either the struck target or a brittle held striker!).
    let striker_copy = sim.assemblies[si].parts[0].clone();
    let new_pid = sim.next_part();
    let mut frac = evaluate_strike_fracture(
        &striker_copy,
        &mut sim.assemblies[ti].parts[0],
        w as f32,
        new_pid,
        table,
    );
    if frac.flake.is_none() && sim.assemblies[si].parts[0].props().brittleness_0_1 >= 0.65 {
        let target_copy = sim.assemblies[ti].parts[0].clone();
        let alt_pid = sim.next_part();
        frac = evaluate_strike_fracture(
            &target_copy,
            &mut sim.assemblies[si].parts[0],
            w as f32,
            alt_pid,
            table,
        );
    }
    heat_part_over(sim, ti, 0, w * 0.65, ctx.busy_s());
    heat_part_over(sim, si, 0, w * 0.35, ctx.busy_s());

    if let Some(flake) = frac.flake {
        let edge_um = flake.geom.edge_radius_um;
        sim.capabilities.record_edge(edge_um);
        if edge_um < 25.0 && sim.capabilities.first_cutting_edge_day.is_none() {
            sim.record_physical_first("First made cutting edge (edge radius < 25 um)", Some(agent), |c, d| {
                c.first_cutting_edge_day = Some(d);
            });
        }
        place_new(sim, idx, flake);
    } else {
        let edge_um = sim.assemblies[ti].parts[0]
            .geom
            .edge_radius_um
            .min(sim.assemblies[si].parts[0].geom.edge_radius_um);
        sim.capabilities.record_edge(edge_um);
    }
}

/// Primitive 5 (`ApplySustainedForce`): Continuous rubbing/grinding (friction fire & sharpening),
/// cord-tension joint binding, revolute torque spinning, or clay/soft-solid cavity shaping!
#[allow(clippy::too_many_arguments)]
fn exec_apply_sustained_force(
    sim: &mut Simulation,
    ctx: MotorContext,
    _hands_mode: HandsMode,
    _force_vec: [f32; 3],
    torque_nm: f32,
    _oscillatory_hz: f32,
    table: &MaterialTable,
) {
    let idx = ctx.idx;
    let agent = ctx.agent_id;
    let pos = ctx.agent_pos;
    let held = sim.held_indices(agent);
    let busy = ctx.busy_s();
    let grip = f64::from(sim.humans[idx].anatomy.manipulator_grip_scale());
    let prec = sim.humans[idx].anatomy.manipulator_precision_scale();

    let non_food_held: smallvec::SmallVec<[usize; 6]> = held
        .iter()
        .copied()
        .filter(|&ai| !sim.assemblies[ai].parts.is_empty() && sim.assemblies[ai].parts[0].props().hardness_mohs >= 1.0)
        .collect();
    let a_idx = non_food_held.first().copied().or_else(|| held.first().copied());
    let b_idx = non_food_held
        .get(1)
        .copied()
        .or_else(|| {
            sim.nearest_loose(pos, REACH_M * 1.8, |a| {
                !a.parts.is_empty() && a.parts[0].props().hardness_mohs >= 1.0
            })
        })
        .or_else(|| held.get(1).copied())
        .or_else(|| sim.nearest_loose(pos, REACH_M * 1.5, |_| true));
    if let (Some(ai), Some(bi)) = (a_idx, b_idx)
        && ai != bi
        && !sim.assemblies[ai].parts.is_empty()
        && !sim.assemblies[bi].parts.is_empty()
    {
        // A vigorous manual rubbing/drilling burst lasts up to ~45 s at 40–80 W, fully paid from muscle glycogen!
        let burst_s = busy.clamp(8.0, 45.0);
        let work_j = (2200.0 * ctx.effort() * grip * (burst_s / 35.0)).clamp(120.0, 3600.0);
        let pa_props = sim.assemblies[ai].parts[0].props();
        let pb_props = sim.assemblies[bi].parts[0].props();

        // Flexible cord/fiber wraps & binds two parts into a multi-part assembly!
        let a_cord = pa_props.tensile_mpa >= 25.0 && pa_props.brittleness_0_1 < 0.35 && sim.assemblies[ai].parts[0].dry_kg() < 0.8;
        let b_solid = pb_props.hardness_mohs >= 1.5 && sim.assemblies[bi].parts.len() < MAX_STRUCTURE_PARTS;
        if a_cord
            && b_solid
            && held.len() >= 2
            && sim.assemblies[ai].parts.len() == 1
            && let Some(other_loose) = sim.nearest_loose(pos, REACH_M * 1.5, |a| {
                a.instance_id != sim.assemblies[bi].instance_id && a.parts.len() == 1 && a.total_mass_kg() < 25.0
            })
        {
            exert_into_patch(sim, idx, 180.0 * ctx.effort(), table);
            let cord_slice = sim.assemblies[ai].parts[0].take_fraction(0.25);
            let part_to_add = sim.assemblies[other_loose].parts.remove(0);
            let new_part_idx = sim.assemblies[bi].parts.len() as u16;
            sim.assemblies[bi].parts.push(part_to_add);
            sim.assemblies[bi].joints.push(PhysicalJoint::rigid(
                0,
                new_part_idx,
                cord_slice.matter,
                0.82,
            ));
            sim.assemblies[bi].parts[0].add_heat(cord_slice.heat_j);
            let pi = patch_index(sim, pos);
            sim.region.patches[pi].ground.soil_water_kg += cord_slice.water_kg;
            sim.check_for_pruning(ai);
            sim.check_for_pruning(other_loose);
            return;
        }

        // Revolute joint spinning (dynamos / bow drills / flywheels).
        if torque_nm.abs() > 0.1
            && sim.assemblies[bi].joints.iter().any(|j| matches!(j.dof, soc_objects::JointDof::Revolute { .. }))
        {
            let w = exert(sim, idx, work_j, table);
            let p = &mut sim.assemblies[bi].parts[0];
            let i_rot = f64::from(p.geom.inertia_diag[2].max(0.02));
            let ke0 = p.rotational_energy_j();
            p.angular_vel_rad_s = (2.0 * (ke0 + w * 0.6) / i_rot).sqrt();
            p.add_heat(w * 0.4);
            return;
        }

        // Abrasive rubbing & grinding -> friction heating (ignition!) + edge sharpening!
        let _ = rub_pair(sim, idx, ai, bi, work_j, burst_s, table);
        let a_copy = sim.assemblies[ai].parts[0].clone();
        if evaluate_grind(&a_copy, &mut sim.assemblies[bi].parts[0], (work_j as f32) * prec, table) {
            let edge_after = sim.assemblies[bi].parts[0].geom.edge_radius_um;
            sim.capabilities.record_edge(edge_after);
            if edge_after < 25.0 && sim.capabilities.first_cutting_edge_day.is_none() {
                sim.record_physical_first("First made cutting edge (edge radius < 25 um)", Some(agent), |c, d| {
                    c.first_cutting_edge_day = Some(d);
                });
            }
        }
        let (lo_i, hi_i) = if ai < bi { (ai, bi) } else { (bi, ai) };
        let (left, right) = sim.assemblies.split_at_mut(hi_i);
        apply_friction_contact(&mut left[lo_i].parts[0], &mut right[0].parts[0], 0.0);
        sim.capabilities.record_temp(sim.assemblies[bi].parts[0].temp_k.max(sim.assemblies[ai].parts[0].temp_k));
        return;
    }

    // Single soft/moldable held part (wet clay) -> hollow ceramic vessel shaping!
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
            return;
        }
    }

    exert_into_patch(sim, idx, 60.0 * ctx.effort(), table);
}

/// Primitive 6 (`TransferMatter`): Scoop water into vessel, hand food/items to peer, stack parts
/// into 3D cavities/hearths/dams, or drop seeds onto soil!
fn exec_transfer_matter(
    sim: &mut Simulation,
    ctx: MotorContext,
    source: MatterEndpoint,
    dest: MatterEndpoint,
    rate_frac: f32,
    table: &MaterialTable,
) {
    let idx = ctx.idx;
    let agent_id = ctx.agent_id;
    let pos = sim.humans[idx].pos;
    let pi = patch_index(sim, pos);
    let held = held_by_mass(sim, idx);

    // Scoop surface water into held hollow vessel!
    if matches!(source, MatterEndpoint::SurfaceWater) {
        let surf = sim.region.patches[pi].ground.standing_water_kg + sim.region.patches[pi].ground.flowing_water_kg;
        if surf > 1.0 {
            for ai in held {
                let Some(k) = sim.assemblies[ai].parts.iter().position(|p| p.liquid_capacity_kg() > p.free_liquid_kg() + 0.05) else {
                    continue;
                };
                let room = (sim.assemblies[ai].parts[k].liquid_capacity_kg() - sim.assemblies[ai].parts[k].free_liquid_kg())
                    * f64::from(rate_frac.clamp(0.2, 1.0));
                if !can_carry(sim, idx, room) {
                    continue;
                }
                let (kg, q) = sim.region.patches[pi].take_surface_water(room.min(surf * 0.5));
                let patch_wm = sim.region.patches[pi].ground.water_microbes;
                let p = &mut sim.assemblies[ai].parts[k];
                p.water_kg += kg;
                p.heat_j += q;
                if patch_wm.load_0_1 > p.microbes.load_0_1 {
                    p.microbes = patch_wm;
                }
                p.microbe_load = p.microbes.load_0_1;
                p.sync();
                return;
            }
        }
        return;
    }

    // Hand held edible/item to a nearby peer!
    if matches!(dest, MatterEndpoint::NearbyPeer) {
        let Some(food_ai) = held
            .iter()
            .copied()
            .find(|&a| sim.assemblies[a].parts.iter().any(|p| edible_energy_j(p, table) > 0.0))
        else {
            return;
        };
        let mine = sim.humans[idx].tissue_ratio();
        let kg = sim.assemblies[food_ai].total_mass_kg();
        let recipient = sim
            .humans
            .iter()
            .enumerate()
            .filter(|(j, o)| *j != idx && o.alive && o.pos.distance_2d_m(pos) <= REACH_M * 2.5 && o.tissue_ratio() < mine)
            .min_by(|(_, a), (_, b)| a.tissue_ratio().total_cmp(&b.tissue_ratio()).then(a.id.raw().cmp(&b.id.raw())))
            .map(|(j, o)| (j, o.id, o.pos));
        if let Some((j, oid, opos)) = recipient
            && can_carry(sim, j, kg)
        {
            sim.set_holder(food_ai, Some(oid));
            sim.move_assembly(food_ai, opos);
            sim.humans[idx].mind.peers.touch(oid, 0.0, 0.14);
            sim.humans[j].mind.peers.touch(agent_id, 0.0, 0.20);
        }
        return;
    }

    // Stack/place held part into a nearby grounded assembly (multi-part 3D shelter/hearth/kiln) or pour liquid!
    if matches!(dest, MatterEndpoint::NearbyCavity)
        && let Some(&src_ai) = held
            .iter()
            .find(|&&a| !sim.assemblies[a].parts.is_empty() && sim.assemblies[a].parts[0].props().hardness_mohs >= 1.2)
            .or_else(|| held.first())
        && let Some(dst_ai) = sim.nearest_loose(pos, REACH_M * 2.5, |a| {
            a.parts.len() < MAX_STRUCTURE_PARTS && !a.parts.is_empty() && a.parts[0].props().hardness_mohs >= 1.2
        })
        && src_ai != dst_ai
    {
        // Pour liquid if source has free water and destination has liquid room.
        let src_water = sim.assemblies[src_ai].parts[0].free_liquid_kg();
        let dst_room = sim.assemblies[dst_ai].parts[0].liquid_capacity_kg()
            - sim.assemblies[dst_ai].parts[0].free_liquid_kg();
        if src_water > 0.05 && dst_room > 0.05 {
            let move_w = src_water.min(dst_room) * f64::from(rate_frac.clamp(0.2, 1.0));
            let frac_w = (move_w / sim.assemblies[src_ai].parts[0].water_kg.max(1e-9)).min(1.0);
            let src_p = &mut sim.assemblies[src_ai].parts[0];
            let q_w = src_p.heat_j * (move_w * soc_matter::chem::WATER_SPECIFIC_HEAT / src_p.heat_capacity_j_k().max(1e-9)).min(0.9);
            let wm = src_p.microbes;
            src_p.water_kg -= move_w;
            src_p.heat_j = (src_p.heat_j - q_w).max(0.0);
            src_p.sync();
            let dst_p = &mut sim.assemblies[dst_ai].parts[0];
            dst_p.water_kg += move_w;
            dst_p.heat_j += q_w;
            if wm.load_0_1 > dst_p.microbes.load_0_1 {
                dst_p.microbes = wm;
            }
            dst_p.sync();
            let _ = frac_w;
            return;
        }
        // Otherwise place solid part into the grounded structure!
        let props_src = sim.assemblies[src_ai].parts[0].props();
        if props_src.hardness_mohs >= 1.2 && sim.assemblies[src_ai].parts.len() == 1 {
            exert_into_patch(sim, idx, 90.0 * ctx.effort(), table);
            let mut moved_part = sim.assemblies[src_ai].parts.remove(0);
            let n_existing = sim.assemblies[dst_ai].parts.len();
            // Orient and seat each added wall/roof beam or slab around the assembly footprint.
            moved_part.geom.local_offset_m = match n_existing {
                1 => [0.65, 0.0, 0.55],
                2 => [-0.65, 0.0, 0.55],
                3 => [0.0, 0.65, 0.55],
                4 => [0.0, -0.65, 0.55],
                5 => [0.0, 0.0, 1.15],
                _ => [0.0, 0.0, 1.25],
            };
            let new_idx = sim.assemblies[dst_ai].parts.len() as u16;
            let wheel = moved_part.geom.shape == soc_objects::ShapePrimitive::Plate
                && (moved_part.geom.length_m / moved_part.geom.width_m - 1.0).abs() < 0.2
                && sim.assemblies[dst_ai].parts[0].geom.shape == soc_objects::ShapePrimitive::Rod;
            sim.assemblies[dst_ai].parts.push(moved_part);
            let mut joint = PhysicalJoint::rigid(
                0,
                new_idx,
                soc_matter::MatterSample::default(),
                0.45,
            );
            if wheel { joint.dof = soc_objects::JointDof::Revolute { axis: [0.0, 1.0, 0.0] }; }
            sim.assemblies[dst_ai].joints.push(joint);
            let amb_t = sim.region.patches[pi].air.temp_k;
            let amb_h = sim.region.patches[pi].air.humidity_0_1;
            sim.assemblies[dst_ai].cavity = soc_objects::evaluate_cavity(&sim.assemblies[dst_ai], amb_t, amb_h);
            sim.check_for_pruning(src_ai);
            return;
        }
    }

    if dest == MatterEndpoint::GroundPatch
        && matches!(source, MatterEndpoint::LeftHand | MatterEndpoint::RightHand)
    {
        let hand = usize::from(source == MatterEndpoint::RightHand);
        if let Some(&ai) = held.get(hand).or_else(|| held.first())
            && let Some(vessel) = sim.assemblies[ai].parts.iter_mut().find(|p| p.free_liquid_kg() > 0.05)
        {
            let kg = vessel.free_liquid_kg() * f64::from(rate_frac.clamp(0.0, 1.0));
            let heat = (kg * 4184.0 * f64::from(vessel.temp_k)).min(vessel.heat_j);
            vessel.water_kg -= kg;
            vessel.heat_j -= heat;
            vessel.sync();
            let patch = &mut sim.region.patches[pi];
            patch.ground.standing_water_kg += kg;
            patch.add_heat(heat);
            return;
        }
    }
    // GroundPatch drop: germinate edible seed into disturbed soil if held, else set item down.
    if let Some(&src_ai) = held.last() {
        if try_germinate_from_assembly(sim, idx, src_ai, table) {
            return;
        }
        sim.set_holder(src_ai, None);
        sim.move_assembly(src_ai, pos);
    }
}

/// 7. `AttachDetachBody`: Physically don or remove a wearable garment onto/from a [`SkinZone`].
fn exec_attach_detach_body(
    sim: &mut Simulation,
    ctx: MotorContext,
    zone: SkinZone,
    _assembly_slot: u8,
    attach: bool,
) {
    let idx = ctx.idx;
    if !attach {
        sim.detach_garment(idx, zone);
        return;
    }
    // Prefer requested `zone`, falling back to first uncovered zone so cold agents layer naturally.
    let target_zone = if sim.humans[idx].anatomy.skin_zone(zone).worn_assembly.is_none() {
        Some(zone)
    } else {
        SkinZone::ALL
            .into_iter()
            .find(|&z| sim.humans[idx].anatomy.skin_zone(z).worn_assembly.is_none())
    };
    let Some(z) = target_zone else { return };
    let candidate = held_by_mass(sim, idx).into_iter().find(|&ai| {
        let a = &sim.assemblies[ai];
        a.parts.iter().any(|p| p.props().hardness_mohs < 2.5 && p.props().thermal_cond_w_mk < 0.35)
            && evaluate_garment_protection(a, z).cover_r_m2k_w > 0.08
    });
    if let Some(ai) = candidate {
        sim.attach_garment(idx, z, ai);
    }
}

/// 8. `IngestExhale`: Bite/chew soft food, sip liquid, spit bitter bolus, or exhale forced airflow!
fn exec_ingest_exhale(
    sim: &mut Simulation,
    ctx: MotorContext,
    mode: IngestMode,
    rate_frac: f32,
    table: &MaterialTable,
) {
    let idx = ctx.idx;
    let pos = sim.humans[idx].pos;
    let pi = patch_index(sim, pos);
    let rate = f64::from(rate_frac.clamp(0.2, 1.0));

    match mode {
        IngestMode::BiteChew => {
            let held = held_by_mass(sim, idx);
            let target = held
                .into_iter()
                .find_map(|ai| {
                    sim.assemblies[ai]
                        .parts
                        .iter()
                        .position(|p| p.dry_kg() >= 0.004 && body::chewable(&p.props()))
                        .map(|k| (ai, k))
                })
                .or_else(|| {
                    sim.nearest_loose(pos, REACH_M * 1.4, |a| {
                        !a.is_burning() && a.parts.iter().any(|p| p.dry_kg() >= 0.004 && body::chewable(&p.props()))
                    })
                    .and_then(|ai| {
                        sim.assemblies[ai]
                            .parts
                            .iter()
                            .position(|p| p.dry_kg() >= 0.004 && body::chewable(&p.props()))
                            .map(|k| (ai, k))
                    })
                });
            if let Some((ai, k)) = target {
                if body::tastes_bitter(&sim.assemblies[ai].parts[k], table) {
                    sim.set_holder(ai, None);
                    return;
                }
                sim.check_for_pruning(ai);
                let meal_cap = (1.2 * rate * (ctx.dt_s / 3600.0).max(1.0)).min(3.5);
                let room = sim.humans[idx].gut_room_kg();
                let p = &mut sim.assemblies[ai].parts[k];
                let bite = (meal_cap.min(room) / p.total_kg().max(1e-9)).min(1.0);
                if bite > 0.0 {
                    let microbes = p.microbes;
                    let slice = p.take_fraction(bite);
                    sim.eat_food_slice(idx, pi, slice, microbes, table);
                }
            }
        }
        IngestMode::SipLiquid => {
            let (nominal_w, have_w) = (sim.humans[idx].nominal_kg().1, sim.humans[idx].water_kg);
            let drink_budget = (DRINK_KG_S * rate * ctx.dt_s.clamp(60.0, 10_800.0)).min(12.0);
            let want = (nominal_w - have_w).max(0.0).min(drink_budget);
            let surf = sim.region.patches[pi].ground.standing_water_kg + sim.region.patches[pi].ground.flowing_water_kg;
            if surf > 1.0 && want > 0.0 {
                let drank = body::drink_from_patch(&mut sim.humans[idx], &mut sim.region.patches[pi], want, table);
                let wm = sim.region.patches[pi].ground.water_microbes;
                if drank > 0.0 && wm.load_0_1 > 0.25 {
                    sim.expose_human_microbe(idx, wm.genome, wm.load_0_1);
                }
                return;
            }
            for ai in held_by_mass(sim, idx) {
                if let Some(k) = sim.assemblies[ai].parts.iter().position(|p| p.free_liquid_kg() > 0.0) {
                    let pm = sim.assemblies[ai].parts[k].microbes;
                    sim.check_for_pruning(ai);
                    let drank = body::drink_from_part(&mut sim.humans[idx], &mut sim.assemblies[ai].parts[k], want, table);
                    if drank > 0.0 && pm.load_0_1 > 0.35 {
                        sim.expose_human_microbe(idx, pm.genome, pm.load_0_1);
                    }
                    return;
                }
            }
        }
        IngestMode::SpitBolus => {
            if let Some(&ai) = held_by_mass(sim, idx).first() {
                sim.set_holder(ai, None);
            }
        }
        IngestMode::ExhaleAir => {
            let w = exert_into_patch(sim, idx, 45.0 * rate * ctx.effort(), table);
            if w > 0.0 {
                let boost = ((w / 15.0) as f32).clamp(0.4, 8.5);
                sim.region.patches[pi].forced_airflow_m_s =
                    (sim.region.patches[pi].forced_airflow_m_s + boost).min(18.0);
            }
        }
    }
}

/// Primitive 9 (`EmitAcoustic`): Excites a real physical [`AcousticPacket`] in `region.waves`,
/// attenuated by inverse-square distance, wind advection, and wall shielding, updating every
/// audible listener's OWN private CPC codec via local contrastive predictive coding (ZERO struct
/// copying!).
fn exec_emit_acoustic(
    sim: &mut Simulation,
    ctx: MotorContext,
    pitch_band: f32,
    formant_vec: [f32; 4],
    amplitude_frac: f32,
) {
    let idx = ctx.idx;
    let agent_id = sim.humans[idx].id;
    let pos = sim.humans[idx].pos;
    let now_s = sim.time.elapsed_s;
    let amp = amplitude_frac.clamp(0.1, 1.0);
    let pkt = AcousticPacket {
        origin: pos,
        pitch_band: pitch_band.clamp(-1.0, 1.0),
        formant: formant_vec.map(|v| v.clamp(-1.0, 1.0)),
        power_w: 0.012 * amp,
        emitted_s: now_s,
        source_agent: Some(agent_id),
    };
    sim.region.waves.emit_acoustic(pkt);
    let u_full = [pkt.pitch_band, pkt.formant[0], pkt.formant[1], pkt.formant[2], pkt.formant[3]];
    let z_speaker = sim.humans[idx].mind.world_model.belief_z;
    sim.humans[idx].mind.last_emitted_acoustic = Some((u_full, now_s));
    sim.humans[idx].mind.cpc.record_prototype(u_full, z_speaker, 0.35);

    // Physical wave reception across nearby living listeners (NEVER copies speaker weights!).
    let pi = patch_index(sim, pos);
    let (wx, wy) = (sim.region.patches[pi].air.wind_x_m_s, sim.region.patches[pi].air.wind_y_m_s);
    let wall_shield = sim.enclosure_at(pos).map_or(0.0, |e| e.2 * 0.5);
    let mut listeners: smallvec::SmallVec<[usize; 16]> = smallvec::SmallVec::new();
    if let Some(indices) = sim.nearby_human_indices(pos, 32.0) {
        for j in indices {
            if j != idx && sim.humans[j].alive {
                listeners.push(j);
                if listeners.len() >= 16 {
                    break;
                }
            }
        }
    } else {
        for (j, o) in sim.humans.iter().enumerate() {
            if j != idx && o.alive && o.pos.distance_2d_m(pos) <= 32.0 {
                listeners.push(j);
                if listeners.len() >= 16 {
                    break;
                }
            }
        }
    }
    for j in listeners {
        let lpos = sim.humans[j].pos;
        let intensity = pkt.received_intensity_w_m2(lpos, wx, wy, wall_shield);
        if intensity < 1e-7 {
            continue;
        }
        // Co-attended physical context: listener observes the same local physical scene with its OWN senses!
        let lr_scale = ((intensity * 1e5).sqrt()).clamp(0.25, 1.0);
        let z_listener = sim.humans[j].mind.world_model.belief_z;
        // Blend listener's own immediate latent belief with mild co-attended ambient signal
        let z_joint: [f32; 8] = std::array::from_fn(|k| (0.5 * z_listener[k] + 0.5 * z_speaker[k]).clamp(-1.0, 1.0));
        let (_, sim_score) = sim.humans[j].mind.cpc.observe_joint_acoustic(u_full, z_joint, lr_scale);
        let listener_id = sim.humans[j].id;
        sim.humans[j].mind.peers.touch(agent_id, 0.0, 0.04);
        sim.humans[idx].mind.peers.touch(listener_id, 0.0, 0.04);
        if sim_score > 0.45 {
            sim.humans[idx].mind.cpc.record_prototype(u_full, z_speaker, sim_score);
        }
    }
}

/// Primitive 10 (`AlterSurface`): Drags held stylus across held/reachable solid surface, incising
/// durable micro-grooves (`grooves_i8`) or depositing mineral/charcoal pigment (`pigment_u8`) into
/// its `16×16` [`SurfaceMarkGrid`] while conserving carved dust / stylus wear!
fn exec_alter_surface(
    sim: &mut Simulation,
    ctx: MotorContext,
    _hand: HandSide,
    stroke_vec: [f32; 2],
    pressure_frac: f32,
    table: &MaterialTable,
) {
    let idx = ctx.idx;
    let agent_id = sim.humans[idx].id;
    let pos = sim.humans[idx].pos;
    let held = held_by_mass(sim, idx);
    let stylus_ai = held.first().copied();
    let target_ai = held
        .get(1)
        .copied()
        .or_else(|| sim.nearest_loose(pos, REACH_M * 1.5, |a| !a.is_burning()));
    let (Some(si), Some(ti)) = (stylus_ai, target_ai) else {
        return;
    };
    if si == ti || sim.assemblies[si].parts.is_empty() || sim.assemblies[ti].parts.is_empty() {
        return;
    }
    let stylus_hard = sim.assemblies[si].parts[0].props().hardness_mohs;
    let surface_hard = sim.assemblies[ti].parts[0].props().hardness_mohs;
    let pigment_rgb = SurfaceMarkGrid::pigment_rgb_from_matter(&sim.assemblies[si].parts[0].matter);
    let z_author = sim.humans[idx].mind.world_model.belief_z;
    let anchor = ((z_author[0] * 6.0 + z_author[1] * 5.0 + 16.0).abs() as u8) % 16;
    let tick = sim.time.tick;

    let grid = sim.assemblies[ti]
        .surface_marks
        .get_or_insert_with(|| Box::new(SurfaceMarkGrid::default()));
    let outcome = grid.apply_stroke(
        stroke_vec,
        pressure_frac,
        stylus_hard,
        surface_hard,
        pigment_rgb,
        anchor,
        agent_id,
        tick,
    );
    if !outcome.incised && !outcome.pigmented {
        return;
    }
    let visual_feats = sim.assemblies[ti]
        .surface_marks
        .as_ref()
        .map_or([0.0; 8], |g| g.extract_visual_features());
    exert_into_part(sim, idx, ti, 0, 140.0 * ctx.effort(), ctx.busy_s(), table);

    let pi = patch_index(sim, pos);
    if outcome.dust_frac > 0.0 {
        sim.check_for_pruning(ti);
        let slice = sim.assemblies[ti].parts[0].take_fraction(outcome.dust_frac);
        dump_slice(sim, pi, &slice);
    }
    if outcome.pigment_wear_frac > 0.0 {
        sim.check_for_pruning(si);
        let slice = sim.assemblies[si].parts[0].take_fraction(outcome.pigment_wear_frac);
        // Transfer pigment trace onto target surface (exact conservation!).
        sim.assemblies[ti].parts[0].absorb(&slice);
    }
    // Author visually observes their own fresh mark so their glyph decoder grounds it!
    sim.humans[idx].mind.cpc.observe_surface_glyph(visual_feats, z_author, 0.65);
}

/// Germinate a small slice of held unfermented edible carbohydrate seed dropped onto moist soil.
fn try_germinate_from_assembly(sim: &mut Simulation, idx: usize, ai: usize, table: &MaterialTable) -> bool {
    let capacity = soc_biology::plant_capacity(&sim.region);
    if sim.ecology.plants.len() >= capacity || sim.assemblies[ai].parts.is_empty() {
        return false;
    }
    let Some(k) = sim.assemblies[ai].parts.iter().position(|p| {
        let dry = p.dry_kg();
        let c_frac = if dry > 0.0 { p.matter.elem_kg[Element::C as usize] / dry } else { 0.0 };
        let n_frac = if dry > 0.0 { p.matter.elem_kg[Element::N as usize] / dry } else { 0.0 };
        dry >= 0.005
            && p.matter.bonds.carbohydrate > 0.98
            && (c_frac - 0.444_466).abs() < 1e-3
            && n_frac < 1e-6
            && p.props().bio_utility > 0.2
    }) else {
        return false;
    };
    let pos = sim.humans[idx].pos;
    let parent_genome = sim
        .ecology
        .plants
        .iter()
        .filter(|p| p.genome.harvest_is_edible())
        .min_by(|a, b| a.pos.distance_2d_m(pos).total_cmp(&b.pos.distance_2d_m(pos)).then(a.id.cmp(&b.id)))
        .map_or_else(FloraGenome::default, |p| p.genome);
    exert_into_patch(sim, idx, 200.0, table);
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
    true
}
