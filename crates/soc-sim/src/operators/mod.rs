//! Stage 5 embodied execution of the 10 irreducible [`MotorPrimitive`]s.
//!
//! Every primitive moves real conserved matter and energy. Muscle work oxidizes body tissue
//! ([`body::exert`], booked in the mass ledger) and dissipates as sensible heat in whatever was
//! worked on. ZERO domain verbs, ZERO goal enums, ZERO `bincode` brain structs on marks.

pub mod primitives;

use crate::body;
use crate::engine::{REACH_M, Simulation};
use soc_core::{AgentId, WorldPos};
use soc_matter::{MaterialTable, chem};
use soc_mind::{MotorAction, PerceptualField};
use soc_objects::{AssemblyInstance, PartGeometry, PartSlice, PhysicalPart};

/// Walking speed (m/s).
pub const WALK_M_S: f64 = 1.3;
/// Net metabolic work of walking per kilogram moved per metre (J/kg/m).
pub const WALK_J_PER_KG_M: f64 = 2.2;
/// Visual horizon distance (m).
pub const SIGHT_M: f64 = 300.0;
/// Base carrying load for strength 1.0 (kg).
pub const CARRY_KG: f64 = 30.0;
/// Social proximity horizon (m).
pub const COMPANY_SIGHT_M: f64 = 100.0;

/// Per-agent execution context passed into the 10 irreducible motor primitive handlers.
#[derive(Debug, Clone, Copy)]
pub struct MotorContext {
    pub idx: usize,
    pub agent_id: AgentId,
    pub agent_pos: WorldPos,
    pub focus_asm_idx: Option<usize>,
    pub dt_s: f64,
    pub world_span: f64,
    pub action: MotorAction,
}

impl MotorContext {
    #[inline]
    pub fn effort(&self) -> f64 {
        f64::from(self.action.effort).clamp(0.25, 2.0)
    }

    #[inline]
    pub fn busy_s(&self) -> f64 {
        self.dt_s.clamp(1.0, 3600.0)
    }
}

/// Execute one resolved [`MotorAction`] strictly through the 10 irreducible [`MotorPrimitive`]s.
pub fn execute_motor_primitive(
    sim: &mut Simulation,
    ctx: MotorContext,
    field: &PerceptualField,
    table: &MaterialTable,
) {
    if !sim.humans[ctx.idx].alive {
        return;
    }
    primitives::execute(sim, ctx, field, table);
}

// ----------------------------------------------------------------------------------------------
// Shared conserved mechanical/thermal helpers
// ----------------------------------------------------------------------------------------------

pub(crate) fn patch_index(sim: &Simulation, pos: WorldPos) -> usize {
    sim.region.patch_index_at_pos(pos.x_m, pos.y_m)
}

pub(crate) fn carried_kg(sim: &Simulation, agent: AgentId) -> f64 {
    sim.held_indices(agent)
        .into_iter()
        .map(|i| sim.assemblies[i].total_mass_kg())
        .sum()
}

pub(crate) fn can_carry(sim: &Simulation, idx: usize, add_kg: f64) -> bool {
    let h = &sim.humans[idx];
    let limit = CARRY_KG * f64::from(h.traits.strength) * h.size_factor().min(1.2);
    let rolling_capacity: f64 = sim.held_indices(h.id).iter().map(|&i| sim.assemblies[i].axle_load_kg()).sum();
    carried_kg(sim, h.id) + add_kg <= limit + rolling_capacity
}

/// Pay `work_j` of muscle work by oxidizing body tissue; return the work actually produced.
pub(crate) fn exert(sim: &mut Simulation, idx: usize, work_j: f64, table: &MaterialTable) -> f64 {
    let pos = sim.humans[idx].pos;
    let pi = patch_index(sim, pos);
    let (rx, w) = body::exert(&mut sim.humans[idx], &mut sim.region.patches[pi], work_j, table);
    sim.book_opt(rx);
    w
}

pub(crate) fn exert_into_patch(sim: &mut Simulation, idx: usize, work_j: f64, table: &MaterialTable) -> f64 {
    let w = exert(sim, idx, work_j, table);
    if w > 0.0 {
        let pos = sim.humans[idx].pos;
        let pi = patch_index(sim, pos);
        sim.region.patches[pi].add_heat(w);
    }
    w
}

pub(crate) fn exert_into_part(sim: &mut Simulation, idx: usize, ai: usize, part: usize, work_j: f64, busy_s: f64, table: &MaterialTable) -> f64 {
    let w = exert(sim, idx, work_j, table);
    heat_part_over(sim, ai, part, w, busy_s);
    w
}

pub(crate) fn heat_part_over(sim: &mut Simulation, ai: usize, part: usize, work_j: f64, dt_s: f64) {
    if work_j <= 0.0 {
        return;
    }
    let pos = sim.assemblies[ai].pos;
    let pi = patch_index(sim, pos);
    let patch = &mut sim.region.patches[pi];
    let p = &mut sim.assemblies[ai].parts[part];
    let g = soc_world::surface_conductance_w_k(p, patch.temp_k(), f64::from(patch.air.wind_speed_m_s()), 0.0);
    let c = p.heat_capacity_j_k();
    let k = g / c.max(1e-9);
    let keep = if k * dt_s > 1e-6 {
        (1.0 - (-k * dt_s).exp()) / (k * dt_s)
    } else {
        1.0
    };
    let to_part = work_j * keep.clamp(0.0, 1.0);
    p.add_heat(to_part);
    patch.add_heat(work_j - to_part);
}

/// Rub two parts together; friction work turns into heat at the contact spot, potentially igniting dry wood!
pub(crate) fn rub_pair(sim: &mut Simulation, idx: usize, a: usize, b: usize, work_j: f64, dt_s: f64, table: &MaterialTable) -> f32 {
    let w = exert(sim, idx, work_j, table);
    if w <= 0.0 {
        return 0.0;
    }
    let before = sim.assemblies[a].parts[0].temp_k.max(sim.assemblies[b].parts[0].temp_k);
    heat_part_over(sim, a, 0, w * 0.5, dt_s);
    heat_part_over(sim, b, 0, w * 0.5, dt_s);
    let after = sim.assemblies[a].parts[0].temp_k.max(sim.assemblies[b].parts[0].temp_k);

    // Hot spot at the rubbing contact: if the work density is high enough, a dry fuel lights.
    let power_w = w / dt_s.max(1.0);
    for ai in [a, b] {
        let p = &mut sim.assemblies[ai].parts[0];
        let props = p.effective_props(table);
        let ig = soc_world::fire::ignition_temp_k(&props);
        if ig.is_finite() && p.moisture < 0.25 {
            let k = f64::from(props.thermal_cond_w_mk).max(0.05);
            let spot_k = f64::from(p.temp_k) + (power_w / (k * 0.06)).min(420.0);
            if spot_k >= ig {
                p.burning = true;
            }
        }
    }
    (after - before).max(0.0)
}

/// Move along heading `dir_rad` for up to `max_dist_m` meters, paying real metabolic work and
/// scaling speed strictly by `legs_locomotion.locomotion_speed_scale()`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn walk_heading(
    sim: &mut Simulation,
    idx: usize,
    dir_rad: f32,
    speed_frac: f32,
    max_s: f64,
    target_stop_m: Option<f64>,
    world_span: f64,
    table: &MaterialTable,
) -> f64 {
    let pos = sim.humans[idx].pos;
    let cur_pi = patch_index(sim, pos);
    let cur_patch = &sim.region.patches[cur_pi];
    let wading = cur_patch.ground.water_depth_m(cur_patch.area_m2) > 0.35
        && !cur_patch.ground.is_frozen_passable(cur_patch.area_m2);
    let terrain_speed_mult = if wading { 0.55 } else { 1.0 };
    let path_wear = f64::from(cur_patch.ground.path_wear);
    let terrain_energy_mult = if wading { 1.45 } else { 1.0 - 0.22 * path_wear };
    let speed_scale = f64::from(sim.humans[idx].anatomy.locomotion_speed_scale()) * terrain_speed_mult;
    let mut want = WALK_M_S * speed_scale * f64::from(speed_frac.clamp(0.05, 1.0)) * max_s.max(0.0);
    if let Some(stop_m) = target_stop_m {
        want = want.min(stop_m.max(0.0));
    }
    if want < 1e-3 {
        return 0.0;
    }
    let to = WorldPos::new(
        (pos.x_m + f64::from(dir_rad.cos()) * want).clamp(1.0, world_span - 1.0),
        (pos.y_m + f64::from(dir_rad.sin()) * want).clamp(1.0, world_span - 1.0),
        pos.layer,
    );
    if (cur_patch.ground.water_depth_m(cur_patch.area_m2) > 0.1 || cur_patch.ground.landings > 0)
        && let Some(sailed) = crate::watercraft::travel(sim, idx, to, table)
    {
        return sailed;
    }
    let carried = carried_kg(sim, sim.humans[idx].id);
    let deck_load = sim.humans[idx].total_kg() + carried;
    let side = sim.region.patch_size_m;
    let n = usize::from(sim.region.size);
    let axle_capacity: f64 = sim.held_indices(sim.humans[idx].id).iter().map(|&i| sim.assemblies[i].axle_load_kg()).sum();
    let guide = if axle_capacity > 0.0 && !wading {
        sim.nearby_loose_assemblies(pos, side).into_iter()
            .find_map(|i| sim.assemblies[i].guided_destination(pos, to))
    } else { None };
    let to = guide.unwrap_or(to);
    let route = crate::navigation::route(&sim.region, pos, to, &|pi| {
        let center = WorldPos::new((pi % n) as f64 * side + side * 0.5,
            (pi / n) as f64 * side + side * 0.5, pos.layer);
        sim.nearest_loose(center, side * 0.5, |a| a.deck_load_kg(side) >= deck_load).is_some()
    });
    if guide.is_some() && route.as_slice() != [to] { return 0.0; }
    let (_, distance) = crate::navigation::advance(pos, &route, want);
    if distance < 1e-3 { return 0.0; }
    let cargo = carried;
    let rolling = if wading { 0.0 } else { cargo.min(axle_capacity) };
    let load = sim.humans[idx].total_kg() + cargo - rolling * if guide.is_some() { 0.95 } else { 0.5 + 0.4 * path_wear };
    let cost = WALK_J_PER_KG_M * terrain_energy_mult * load;
    let got = exert_into_patch(sim, idx, cost * distance, table);
    let (end, step) = crate::navigation::advance(pos, &route, (got / cost).min(distance));
    if !wading && step > 0.0 {
        let mut from = pos;
        let mut left = step;
        for &waypoint in &route {
            let leg = from.distance_2d_m(waypoint).min(left);
            if leg <= 1e-8 { break; }
            let n = (leg / (sim.region.patch_size_m * 0.5)).ceil() as usize;
            for k in 0..n {
                let f = leg * (k as f64 + 0.5) / (n as f64 * from.distance_2d_m(waypoint));
                let pi = sim.region.patch_index_at_pos(from.x_m + f * (waypoint.x_m - from.x_m), from.y_m + f * (waypoint.y_m - from.y_m));
                let p = &mut sim.region.patches[pi];
                p.ground.path_wear = (p.ground.path_wear + (leg * (load + rolling) / (n as f64 * p.area_m2 * 1500.0)) as f32).min(1.0);
                sim.mark_patch_changed(pi);
            }
            left -= leg;
            from = waypoint;
        }
    }
    let h = &mut sim.humans[idx];
    h.pos = end;
    let aid = h.id;
    sim.sync_held_positions(aid);
    step
}

pub(crate) fn heat_from_patch(sim: &mut Simulation, pi: usize, c_j_k: f64) -> f64 {
    let p = &mut sim.region.patches[pi];
    let q = (c_j_k * p.temp_k()).clamp(0.0, p.heat_j * 0.5);
    p.heat_j -= q;
    p.sync();
    q
}

pub(crate) fn lump_dims(kg: f64, density_g_cm3: f32, shape: (f32, f32, f32)) -> (f32, f32, f32) {
    let vol = (kg / (f64::from(density_g_cm3).max(0.05) * 1000.0)).max(1e-9) as f32;
    let k = (vol / (shape.0 * shape.1 * shape.2)).cbrt();
    (shape.0 * k, shape.1 * k, shape.2 * k)
}

pub(crate) fn make_part(
    sim: &mut Simulation,
    pi: usize,
    comp: &[(u16, f64)],
    water_kg: f64,
    shape: (f32, f32, f32),
    edge_um: f32,
    table: &MaterialTable,
) -> Option<PhysicalPart> {
    let mut ids = [0u16; 4];
    let mut kg = [0.0f64; 4];
    for &(id, m) in comp {
        if id == 0 || m <= 0.0 {
            continue;
        }
        let slot = (0..4).find(|&i| ids[i] == id).or_else(|| (0..4).find(|&i| ids[i] == 0))?;
        ids[slot] = id;
        kg[slot] += m;
    }
    let dry: f64 = kg.iter().sum();
    if dry <= 0.0 {
        return None;
    }
    let density = (0..4)
        .filter(|&i| ids[i] != 0)
        .map(|i| table.get(ids[i]).props.density_g_cm3 * (kg[i] / dry) as f32)
        .sum::<f32>();
    let (l, w, t) = lump_dims(dry + water_kg, density, shape);
    let geom = PartGeometry::from_box_and_edge(l, w, t, (dry + water_kg) as f32, edge_um, 1.2);
    let c: f64 = (0..4)
        .filter(|&i| ids[i] != 0)
        .map(|i| kg[i] * chem::specific_heat_j_kg_k(&table.get(ids[i]).props))
        .sum::<f64>()
        + water_kg * chem::WATER_SPECIFIC_HEAT;
    let q = heat_from_patch(sim, pi, c);
    let t_patch = sim.region.patches[pi].temp_k() as f32;
    let id = sim.next_part();
    let mut p = PhysicalPart::from_components(id, ids, kg, water_kg, geom, t_patch);
    p.heat_j = q;
    p.sync();
    Some(p)
}

pub(crate) fn dump_slice(sim: &mut Simulation, pi: usize, slice: &PartSlice) {
    let patch = &mut sim.region.patches[pi];
    patch.ground.add_loose_matter(&slice.matter);
    patch.ground.soil_water_kg += slice.water_kg;
    patch.add_heat(slice.heat_j);
}

pub(crate) fn place_new(sim: &mut Simulation, idx: usize, part: PhysicalPart) -> usize {
    let h = &sim.humans[idx];
    let (pos, aid) = (h.pos, h.id);
    let carry = can_carry(sim, idx, part.total_kg());
    sim.spawn_assembly(part, pos, Some(aid), if carry { Some(aid) } else { None })
}

pub(crate) fn pick_up(sim: &mut Simulation, idx: usize, ai: usize) -> bool {
    let h = &sim.humans[idx];
    let (pos, aid) = (h.pos, h.id);
    let a = &sim.assemblies[ai];
    if a.is_carried_or_worn() || a.pos.distance_2d_m(pos) > REACH_M || !can_carry(sim, idx, a.total_mass_kg()) {
        return false;
    }
    sim.set_holder(ai, Some(aid));
    sim.move_assembly(ai, pos);
    true
}

pub(crate) fn held_by_mass(sim: &Simulation, idx: usize) -> smallvec::SmallVec<[usize; 16]> {
    let mut v = sim.held_indices(sim.humans[idx].id);
    v.sort_by(|&a, &b| {
        sim.assemblies[b]
            .total_mass_kg()
            .total_cmp(&sim.assemblies[a].total_mass_kg())
            .then(sim.assemblies[a].instance_id.raw().cmp(&sim.assemblies[b].instance_id.raw()))
    });
    v
}

#[allow(dead_code)]
pub(crate) fn two_asms_mut(v: &mut [AssemblyInstance], a: usize, b: usize) -> (&mut AssemblyInstance, &mut AssemblyInstance) {
    assert_ne!(a, b);
    if a < b {
        let (l, r) = v.split_at_mut(b);
        (&mut l[a], &mut r[0])
    } else {
        let (l, r) = v.split_at_mut(a);
        (&mut r[0], &mut l[b])
    }
}
