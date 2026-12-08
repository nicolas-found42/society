//! Stage 5 operators: what a person's chosen action does to the world.
//!
//! Every operator moves real matter and energy. Muscle work is paid for by oxidizing body tissue
//! ([`body::exert`], booked in the mass ledger) and ends up as heat in whatever was worked on.
//! Matter is only ever sliced off, merged, transmuted by a booked reaction, or moved between
//! stores; nothing is created or deleted. Outcomes are what the person's body and senses register
//! afterward, never a verdict from the operator about what "worked".

pub mod chemical;
pub mod electromagnetic;
pub mod mechanical;
pub mod social;
pub mod survival;
pub mod thermal;

use crate::body;
use crate::engine::{REACH_M, Simulation};
use soc_core::{AgentId, WorldPos};
use soc_biology::SpeciesCatalog;
use soc_matter::{MaterialTable, chem};
use soc_mind::{ActionOp, IntendedAction, ObsVec, OutcomeVec};
use soc_objects::{AssemblyInstance, PartGeometry, PartSlice, PhysicalPart};

/// Walking speed (m/s).
pub const WALK_M_S: f64 = 1.3;
/// Net metabolic work of walking per kilogram moved per metre (J/kg/m).
pub const WALK_J_PER_KG_M: f64 = 2.2;
/// How far a person can see objects, plants, animals and water (m).
pub const SIGHT_M: f64 = 300.0;
/// Load a person of strength 1.0 can carry (kg).
pub const CARRY_KG: f64 = 30.0;

/// Per-agent execution context passed into domain operator handlers during Stage 5.
#[derive(Debug, Clone, Copy)]
pub struct OperatorContext {
    pub idx: usize,
    pub agent_id: AgentId,
    pub agent_pos: WorldPos,
    /// Assembly the person's attention is on: the first held one, else the nearest loose one.
    pub focus_asm_idx: Option<usize>,
    pub dt_s: f64,
    pub world_span: f64,
    pub intent: IntendedAction,
}

impl OperatorContext {
    /// Effort the mind chose: a control sweep pushes it up or down from habit (1.0).
    pub fn effort(&self) -> f64 {
        if self.intent.sweep_axis.is_some() {
            (1.0 + 0.5 * f64::from(self.intent.sweep_target_delta)).clamp(0.25, 2.0)
        } else {
            1.0
        }
    }

    /// Seconds of this step the action occupies (one action is at most ten minutes of work).
    pub fn busy_s(&self) -> f64 {
        self.dt_s.clamp(1.0, 600.0)
    }
}

/// Map a stored skill step back to its operator.
pub fn op_from_u8(v: u8) -> Option<ActionOp> {
    ActionOp::from_u8(v)
}

/// Dispatch one agent's resolved `ActionOp` to its domain module.
pub fn execute_operator(
    sim: &mut Simulation,
    op: ActionOp,
    ctx: OperatorContext,
    obs_a: &ObsVec,
    table: &MaterialTable,
    catalog: &SpeciesCatalog,
) -> OutcomeVec {
    let mut outcome = OutcomeVec::default();
    if !sim.humans[ctx.idx].alive {
        return outcome;
    }
    match op {
        ActionOp::Forage
        | ActionOp::Drink
        | ActionOp::Rest
        | ActionOp::Flee
        | ActionOp::SeekComfort
        | ActionOp::SeekCompany
        | ActionOp::PlantSeed
        | ActionOp::TendAnimal => survival::execute(sim, op, ctx, table, catalog, &mut outcome),
        ActionOp::Strike | ActionOp::Grind | ActionOp::Cut | ActionOp::Spin | ActionOp::Press | ActionOp::Bend => {
            mechanical::execute(sim, op, ctx, table, &mut outcome);
        }
        ActionOp::BundledSkill => {
            // A learned chain of operators run back to back in the same step.
            // The skill for the goal the person is working toward.
            let goal = sim.humans[ctx.idx].mind.plan_goal;
            let skill = sim.humans[ctx.idx]
                .mind
                .rule_bank
                .skills
                .iter()
                .find(|s| s.active && s.step_count > 0 && s.goal == goal)
                .copied();
            if let Some(s) = skill {
                let n = usize::from(s.step_count.min(4));
                let sub = OperatorContext {
                    dt_s: ctx.dt_s / n as f64,
                    ..ctx
                };
                for &step in &s.steps[..n] {
                    let Some(step_op) = op_from_u8(step) else { continue };
                    if step_op == ActionOp::BundledSkill {
                        continue;
                    }
                    let mut c = sub;
                    c.agent_pos = sim.humans[ctx.idx].pos;
                    let o = execute_operator(sim, step_op, c, obs_a, table, catalog);
                    sim.sync_held_positions(c.agent_id);
                    sim.prune_empty_assemblies();
                    outcome.sharpness_gain += o.sharpness_gain;
                    outcome.heat_gain_k = outcome.heat_gain_k.max(o.heat_gain_k);
                    outcome.food_or_water_gain += o.food_or_water_gain;
                    outcome.water_gain += o.water_gain;
                    outcome.shelter_gain += o.shelter_gain;
                    outcome.voltage_gain_v = outcome.voltage_gain_v.max(o.voltage_gain_v);
                    outcome.signal_gain += o.signal_gain;
                    outcome.pain_incurred += o.pain_incurred;
                }
            }
        }
        ActionOp::Heat | ActionOp::Ventilate | ActionOp::Insulate | ActionOp::Bind | ActionOp::Cool => {
            thermal::execute(sim, op, ctx, table, &mut outcome);
        }
        ActionOp::Refine | ActionOp::React | ActionOp::Mix | ActionOp::Dissolve | ActionOp::Ferment => {
            chemical::execute(sim, op, ctx, table, &mut outcome);
        }
        ActionOp::Conduct | ActionOp::Induce | ActionOp::Store | ActionOp::Switch | ActionOp::Radiate => {
            electromagnetic::execute(sim, op, ctx, table, &mut outcome);
        }
        ActionOp::MarkRecord | ActionOp::ReadRecord | ActionOp::ShareFood | ActionOp::TeachNearby => {
            social::execute(sim, op, ctx, obs_a, table, &mut outcome);
        }
    }
    outcome
}

// ------------------------------------------------------------------------------------------------
// Shared physical helpers
// ------------------------------------------------------------------------------------------------

pub(crate) fn patch_index(sim: &Simulation, pos: WorldPos) -> usize {
    sim.region.patch_index_at_pos(pos.x_m, pos.y_m)
}

/// Muscle work by person `idx`. Tissue is oxidized (booked) and the work delivered (J) is
/// returned; the caller must deposit it where it lands.
pub(crate) fn exert(sim: &mut Simulation, idx: usize, work_j: f64, table: &MaterialTable) -> f64 {
    let pi = patch_index(sim, sim.humans[idx].pos);
    let (terms, w) = body::exert(&mut sim.humans[idx], &mut sim.region.patches[pi], work_j, table);
    sim.book_opt(terms);
    w
}

/// Muscle work that ends as friction heat in the ground and air underfoot.
pub(crate) fn exert_into_patch(sim: &mut Simulation, idx: usize, work_j: f64, table: &MaterialTable) -> f64 {
    let w = exert(sim, idx, work_j, table);
    let pi = patch_index(sim, sim.humans[idx].pos);
    sim.region.patches[pi].add_heat(w);
    w
}

/// Muscle work over `dt_s` that ends as heat in one part of an assembly.
///
/// While being worked the part sheds heat to the air by convection and radiation, so it can
/// get no hotter than the temperature at which those losses match the power put in. Heat past
/// that point has already gone to the air.
pub(crate) fn exert_into_part(
    sim: &mut Simulation,
    idx: usize,
    ai: usize,
    k: usize,
    work_j: f64,
    dt_s: f64,
    table: &MaterialTable,
) -> f64 {
    let w = exert(sim, idx, work_j, table);
    heat_part_over(sim, ai, k, w, dt_s);
    w
}

/// Rub two held things together for `dt_s`: the muscle work becomes friction heat shared by
/// both surfaces. Returns how much warmer the lighter one got (K).
pub(crate) fn rub_pair(sim: &mut Simulation, idx: usize, heavier: usize, lighter: usize, work_j: f64, dt_s: f64, table: &MaterialTable) -> f32 {
    let t0 = sim.assemblies[lighter].parts[0].temp_k;
    let w = exert(sim, idx, work_j, table);
    heat_part_over(sim, lighter, 0, 0.5 * w, dt_s);
    heat_part_over(sim, heavier, 0, 0.5 * w, dt_s);
    (sim.assemblies[lighter].parts[0].temp_k - t0).max(0.0)
}

/// Put `q_j` of heat into a part over `dt_s`, losing to the air whatever would take it past
/// the temperature where its losses match that power.
pub(crate) fn heat_part_over(sim: &mut Simulation, ai: usize, k: usize, q_j: f64, dt_s: f64) {
    let pi = patch_index(sim, sim.assemblies[ai].pos);
    let air_k = sim.region.patches[pi].air.temp_k;
    let part = &mut sim.assemblies[ai].parts[k];
    let t_eq = steady_temp_k(q_j / dt_s.max(1.0), part.surface_area_m2(), f64::from(air_k));
    let t0 = f64::from(part.temp_k);
    part.add_heat(q_j);
    let t1 = f64::from(part.temp_k);
    let cap = t_eq.max(t0);
    if t1 > cap {
        let lost = ((t1 - cap) * part.heat_capacity_j_k()).min(q_j);
        part.add_heat(-lost);
        sim.region.patches[pi].add_heat(lost);
    }
}

/// Temperature at which a surface of `area_m2` in still air at `air_k` sheds `power_w` by
/// natural convection (h = 10 W/m^2 K) and radiation (emissivity 0.9).
pub(crate) fn steady_temp_k(power_w: f64, area_m2: f64, air_k: f64) -> f64 {
    const H: f64 = 10.0;
    const EPS_SIGMA: f64 = 0.9 * 5.670_374e-8;
    let area = area_m2.max(1e-8);
    let loss = |t: f64| area * (H * (t - air_k) + EPS_SIGMA * (t.powi(4) - air_k.powi(4)));
    let (mut lo, mut hi) = (air_k, air_k + 10.0);
    while loss(hi) < power_w && hi < 1.0e5 {
        hi = air_k + (hi - air_k) * 2.0;
    }
    for _ in 0..60 {
        let mid = 0.5 * (lo + hi);
        if loss(mid) < power_w { lo = mid } else { hi = mid }
    }
    0.5 * (lo + hi)
}

/// Mass a person carries (kg).
pub(crate) fn carried_kg(sim: &Simulation, agent: AgentId) -> f64 {
    sim.held_indices(agent).iter().map(|&i| sim.assemblies[i].total_mass_kg()).sum()
}

/// Whether person `idx` can take on `extra_kg` more load.
pub(crate) fn can_carry(sim: &Simulation, idx: usize, extra_kg: f64) -> bool {
    let h = &sim.humans[idx];
    let limit = CARRY_KG * f64::from(h.traits.strength) * (h.total_kg() / 68.0).clamp(0.1, 1.2);
    carried_kg(sim, h.id) + extra_kg <= limit
}

/// Walk toward `target` for up to `max_s` seconds. The work of walking is paid by the body and
/// ends as heat underfoot; a starving body covers less ground. Returns metres covered.
pub(crate) fn walk_toward(sim: &mut Simulation, idx: usize, target: WorldPos, world_span: f64, max_s: f64, table: &MaterialTable) -> f64 {
    let pos = sim.humans[idx].pos;
    let dist = pos.distance_2d_m(target);
    if dist < 1e-3 {
        return 0.0;
    }
    let want = (WALK_M_S * max_s.max(0.0)).min(dist);
    let load = sim.humans[idx].total_kg() + carried_kg(sim, sim.humans[idx].id);
    let need = WALK_J_PER_KG_M * load * want;
    let got = exert_into_patch(sim, idx, need, table);
    let step = if need > 0.0 { want * (got / need).clamp(0.0, 1.0) } else { 0.0 };
    let h = &mut sim.humans[idx];
    h.pos.x_m = (pos.x_m + (target.x_m - pos.x_m) / dist * step).clamp(1.0, world_span - 1.0);
    h.pos.y_m = (pos.y_m + (target.y_m - pos.y_m) / dist * step).clamp(1.0, world_span - 1.0);
    let aid = h.id;
    sim.sync_held_positions(aid);
    step
}

/// Walk directly away from `threat`.
pub(crate) fn walk_away(sim: &mut Simulation, idx: usize, threat: WorldPos, world_span: f64, max_s: f64, table: &MaterialTable) -> f64 {
    let pos = sim.humans[idx].pos;
    let (dx, dy) = (pos.x_m - threat.x_m, pos.y_m - threat.y_m);
    let d = dx.hypot(dy).max(1e-6);
    let far = WALK_M_S * max_s;
    let target = WorldPos::new(pos.x_m + dx / d * far, pos.y_m + dy / d * far, pos.layer);
    walk_toward(sim, idx, target, world_span, max_s, table)
}

/// Remove the sensible heat that `c_j_k` (J/K) of matter holds at the patch's temperature. Used
/// when matter leaves ground or living stores (whose heat is part of the patch) to become a part.
pub(crate) fn heat_from_patch(sim: &mut Simulation, pi: usize, c_j_k: f64) -> f64 {
    let p = &mut sim.region.patches[pi];
    let q = (c_j_k * p.temp_k()).clamp(0.0, p.heat_j * 0.5);
    p.heat_j -= q;
    p.sync();
    q
}

/// Bounding box (l, w, t) of a lump of `kg` at `density_g_cm3`, with the given length:width:thickness shape.
pub(crate) fn lump_dims(kg: f64, density_g_cm3: f32, shape: (f32, f32, f32)) -> (f32, f32, f32) {
    let vol = (kg / (f64::from(density_g_cm3).max(0.05) * 1000.0)).max(1e-9) as f32;
    let k = (vol / (shape.0 * shape.1 * shape.2)).cbrt();
    (shape.0 * k, shape.1 * k, shape.2 * k)
}

/// Build a part from matter already removed from its store (`comp`: material, kg; at most four
/// materials). Its heat is drawn from the patch at the patch's temperature.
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

/// Put a sliced-off share of a part back on the ground: matter as loose deposits, water into
/// the soil, heat into the patch.
pub(crate) fn dump_slice(sim: &mut Simulation, pi: usize, slice: &PartSlice) {
    let patch = &mut sim.region.patches[pi];
    for &(id, kg) in &slice.comp {
        if id != 0 && kg > 0.0 {
            patch.ground.add_deposit(id, kg);
        }
    }
    patch.ground.soil_water_kg += slice.water_kg;
    patch.add_heat(slice.heat_j);
}

/// Give a freshly made object to its maker's hands if they can carry it, else leave it at their feet.
pub(crate) fn place_new(sim: &mut Simulation, idx: usize, part: PhysicalPart) -> usize {
    let h = &sim.humans[idx];
    let (pos, aid) = (h.pos, h.id);
    let carry = can_carry(sim, idx, part.total_kg());
    sim.spawn_assembly(part, pos, Some(aid), if carry { Some(aid) } else { None })
}

/// Pick up a loose object within reach if the load allows.
pub(crate) fn pick_up(sim: &mut Simulation, idx: usize, ai: usize) -> bool {
    let h = &sim.humans[idx];
    let (pos, aid) = (h.pos, h.id);
    let a = &sim.assemblies[ai];
    if a.holder.is_some() || a.pos.distance_2d_m(pos) > REACH_M || !can_carry(sim, idx, a.total_mass_kg()) {
        return false;
    }
    sim.set_holder(ai, Some(aid));
    sim.move_assembly(ai, pos);
    true
}

/// Held object indices of person `idx`, heaviest first (ties by assembly ID).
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

/// The person's hunger and thirst as felt (0 = sated).
pub(crate) fn hunger(sim: &Simulation, idx: usize, table: &MaterialTable) -> f64 {
    let h = &sim.humans[idx];
    if h.gut_room_kg() < 0.05 {
        return 0.0;
    }
    // Appetite lasts until the stomach is full or the body is a little above its lean weight.
    (1.05 - h.fed_ratio(table)).max(0.0)
}

pub(crate) fn thirst(sim: &Simulation, idx: usize) -> f64 {
    (1.0 - sim.humans[idx].water_ratio()).max(0.0)
}

/// Two distinct assemblies borrowed mutably at once.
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

/// Turn a slice cut from a part into a new part of its own (same matter, water and heat).
pub(crate) fn part_from_slice(sim: &mut Simulation, slice: &PartSlice, shape: (f32, f32, f32), edge_um: f32, table: &MaterialTable) -> Option<PhysicalPart> {
    let dry = slice.dry_kg();
    if dry <= 0.0 && slice.water_kg <= 0.0 {
        return None;
    }
    let mut ids = [0u16; 4];
    let mut kg = [0.0f64; 4];
    for (i, &(id, m)) in slice.comp.iter().enumerate() {
        ids[i] = id;
        kg[i] = m;
    }
    let density = if dry > 0.0 {
        (0..4)
            .filter(|&i| ids[i] != 0)
            .map(|i| table.get(ids[i]).props.density_g_cm3 * (kg[i] / dry) as f32)
            .sum::<f32>()
    } else {
        1.0
    };
    let total = dry + slice.water_kg;
    let (l, w, t) = lump_dims(total, density, shape);
    let geom = PartGeometry::from_box_and_edge(l, w, t, total as f32, edge_um, 0.6);
    let id = sim.next_part();
    let mut p = PhysicalPart::from_components(id, ids, kg, slice.water_kg, geom, 300.0);
    p.heat_j = slice.heat_j;
    p.sync();
    Some(p)
}

/// Note a new sharpest edge or finest surface, and the first edge fine enough to cut.
pub(crate) fn record_edge(sim: &mut Simulation, agent: AgentId, edge_um: f32, roughness_um: f32) {
    let c = &mut sim.capabilities;
    c.min_edge_radius_um = c.min_edge_radius_um.min(edge_um);
    c.min_feature_tolerance_um = c.min_feature_tolerance_um.min(roughness_um);
    if edge_um < 25.0 && sim.capabilities.first_cutting_edge_day.is_none() {
        sim.record_physical_first("First made cutting edge (edge radius < 25 um)", Some(agent), |c, d| {
            c.first_cutting_edge_day = Some(d);
        });
    }
}
