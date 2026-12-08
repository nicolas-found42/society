//! Thermal operators: kindling and feeding fires, draft, building insulating walls, binding
//! parts together, and quenching hot work in water.

use crate::engine::{REACH_M, Simulation};
use crate::operators::{heat_part_over, rub_pair,
    OperatorContext, SIGHT_M, exert, exert_into_part, exert_into_patch, held_by_mass, make_part, patch_index,
    two_asms_mut, walk_toward,
};
use soc_matter::{MaterialMix, MaterialTable, chem};
use soc_mind::{ActionOp, OutcomeVec};
use soc_objects::{AssemblyInstance, PhysicalJoint};

/// Muscle power of rubbing or drilling one object on another (W).
const FRICTION_W: f64 = 60.0;
/// Muscle power of fanning or blowing (W).
const FAN_W: f64 = 30.0;
/// Work of digging and carrying a kilogram of earth (J/kg).
const DIG_J_PER_KG: f64 = 400.0;
/// Most parts one built structure holds.
const MAX_STRUCTURE_PARTS: usize = 24;

pub fn execute(sim: &mut Simulation, op: ActionOp, ctx: OperatorContext, table: &MaterialTable, outcome: &mut OutcomeVec) {
    match op {
        ActionOp::Heat => heat(sim, ctx, table, outcome),
        ActionOp::Ventilate => {
            let idx = ctx.idx;
            let pi = patch_index(sim, sim.humans[idx].pos);
            exert_into_patch(sim, idx, FAN_W * ctx.busy_s() * ctx.effort(), table);
            let p = &mut sim.region.patches[pi];
            p.forced_airflow_m_s = (p.forced_airflow_m_s + ctx.effort() as f32).min(4.0);
            if p.active_fire_fuel_kg > 0.0 {
                outcome.heat_gain_k = (p.active_fire_temp_k - p.air.temp_k).max(0.0);
            }
        }
        ActionOp::Insulate => insulate(sim, ctx, table, outcome),
        ActionOp::Bind => bind(sim, ctx, table, outcome),
        ActionOp::Cool => cool(sim, ctx, table, outcome),
        _ => {}
    }
}

fn heat(sim: &mut Simulation, ctx: OperatorContext, table: &MaterialTable, outcome: &mut OutcomeVec) {
    let idx = ctx.idx;
    let pos = sim.humans[idx].pos;
    let held = held_by_mass(sim, idx);
    let fire = sim.nearest_loose(pos, REACH_M * 1.5, |a| a.is_burning());
    if let Some(f) = fire {
        if let Some(&ai) = held.last() {
            // Lay the lightest held thing into the fire (fuel, or something to be heated).
            let fpos = sim.assemblies[f].pos;
            let ft = sim.assemblies[f].max_temp_k();
            sim.set_holder(ai, None);
            outcome.heat_gain_k = (ft - sim.assemblies[ai].max_temp_k()).max(0.0);
            sim.move_assembly(ai, fpos);
        } else {
            // Warm up beside it (the body exchange happens in Stage 3).
            outcome.heat_gain_k = (sim.assemblies[f].max_temp_k() - sim.humans[idx].body_temp_k).max(0.0) * 0.1;
        }
        return;
    }
    match held.len() {
        0 => {
            // No fire within reach: go toward one that can be seen.
            let seen = sim.nearest_loose(pos, SIGHT_M, |a| a.is_burning()).map(|f| sim.assemblies[f].pos);
            if let Some(t) = seen {
                walk_toward(sim, idx, t, ctx.world_span, ctx.busy_s(), table);
            }
        }
        1 => {
            // Rub the held object on the ground: half the friction heat stays in it.
            let ai = held[0];
            let w = exert(sim, idx, FRICTION_W * ctx.busy_s() * ctx.effort(), table);
            let t0 = sim.assemblies[ai].parts[0].temp_k;
            heat_part_over(sim, ai, 0, 0.5 * w, ctx.busy_s());
            let pi = patch_index(sim, pos);
            sim.region.patches[pi].add_heat(0.5 * w);
            outcome.heat_gain_k = (sim.assemblies[ai].parts[0].temp_k - t0).max(0.0);
        }
        _ => {
            // Drill or saw one held object against another: friction heats both.
            let (heavier, lighter) = (held[0], held[held.len() - 1]);
            outcome.heat_gain_k = rub_pair(sim, idx, heavier, lighter, FRICTION_W * ctx.busy_s() * ctx.effort(), ctx.busy_s(), table);
        }
    }
}

fn insulate(sim: &mut Simulation, ctx: OperatorContext, table: &MaterialTable, outcome: &mut OutcomeVec) {
    let idx = ctx.idx;
    let pos = sim.humans[idx].pos;
    let agent = sim.humans[idx].id;
    let held = held_by_mass(sim, idx);
    // Put what is carried inside an enclosure within reach.
    if !held.is_empty()
        && let Some(enc) = sim.nearest_loose(pos, REACH_M * 2.0, |a| a.enclosure.is_some())
    {
        let enclosure_id = sim.assemblies[enc].instance_id;
        let epos = sim.assemblies[enc].pos;
        let capacity = sim.assemblies[enc].enclosure.unwrap().interior_vol_m3;
        let occupied: f32 = sim.nearby_loose_assemblies(epos, 0.0)
            .into_iter()
            .map(|i| &sim.assemblies[i])
            .filter(|a| a.storage.is_some_and(|s| s.enclosure_id == enclosure_id))
            .map(AssemblyInstance::storage_volume_m3)
            .sum();
        let mut room = capacity - occupied;
        for ai in held {
            let volume = sim.assemblies[ai].storage_volume_m3();
            if volume > room {
                continue;
            }
            sim.set_holder(ai, None);
            sim.move_assembly(ai, epos);
            sim.assemblies[ai].storage = Some(soc_objects::StoragePlacement {
                enclosure_id,
                placed_tick: sim.time.tick,
                entered_lean_season: false,
            });
            room -= volume;
            outcome.shelter_gain = 0.3;
        }
        if outcome.shelter_gain > 0.0 {
            return;
        }
    }
    // Dig earth and pile it as a slab, joined onto this person's own structure nearby.
    let pi = patch_index(sim, pos);
    let (mat, avail, by_digging) = {
        let g = &sim.region.patches[pi].ground;
        if g.surface_mat_id != 0 && g.surface_kg > 1.0 {
            (g.surface_mat_id, g.surface_kg, false)
        } else if g.subsoil_mat_id != 0 && g.subsoil_kg > 1.0 {
            (g.subsoil_mat_id, g.subsoil_kg, true)
        } else {
            return;
        }
    };
    let want = (15.0 * ctx.effort() * ctx.busy_s() / 600.0 * f64::from(sim.humans[idx].traits.strength)).min(avail);
    if want < 0.5 {
        return;
    }
    let need = DIG_J_PER_KG * want * if by_digging { 2.0 } else { 1.0 };
    let got = exert_into_patch(sim, idx, need, table);
    let kg_want = want * (got / need).clamp(0.0, 1.0);
    let kg = {
        let g = &mut sim.region.patches[pi].ground;
        if by_digging { g.dig(mat, kg_want) } else { g.gather(mat, kg_want) }
    };
    let Some(slab) = make_part(sim, pi, &[(mat, kg)], 0.0, (10.0, 8.0, 1.0), 8000.0, table) else {
        return;
    };
    let own = sim.nearest_loose(pos, REACH_M * 2.0, |a| {
        a.creator_id == Some(agent) && a.parts.len() < MAX_STRUCTURE_PARTS && a.parts.iter().all(|p| p.mix.mat_ids[0] == mat)
    });
    match own {
        Some(s) => {
            let asm = &mut sim.assemblies[s];
            let n = asm.parts.len() as u16;
            asm.parts.push(slab);
            asm.joints.push(PhysicalJoint {
                part_a_idx: n - 1,
                part_b_idx: n,
                binding_mix: MaterialMix::pure(mat),
                binding_mass_kg: 0.0,
                shear_limit_n: 150.0,
                torque_limit_nm: 30.0,
                tightness_0_1: 0.5,
            });
            asm.cache = None;
            outcome.shelter_gain = asm.enclosure.map_or(0.05, |e| e.insulation_r.min(2.0) * 0.5);
        }
        None => {
            sim.spawn_assembly(slab, pos, Some(agent), None);
            outcome.shelter_gain = 0.02;
        }
    }
}

/// Fibrous matter that can be wound and tied: strong in tension, flexible, soft.
fn is_cordage(props: &soc_matter::MaterialProps) -> bool {
    props.tensile_mpa >= 20.0 && props.brittleness_0_1 <= 0.3 && props.hardness_mohs <= 2.5 && props.hardness_mohs > 0.0
}

fn bind(sim: &mut Simulation, ctx: OperatorContext, table: &MaterialTable, outcome: &mut OutcomeVec) {
    let idx = ctx.idx;
    let pos = sim.humans[idx].pos;
    let agent = sim.humans[idx].id;
    let held = held_by_mass(sim, idx);
    // Cordage: a held single part of fibrous matter.
    let cord = held.iter().copied().rev().find_map(|a| {
        let asm = &sim.assemblies[a];
        if asm.parts.len() != 1 {
            return None;
        }
        let p = &asm.parts[0];
        (0..4).find_map(|s| {
            let id = p.mix.mat_ids[s];
            (id != 0 && p.comp_kg[s] >= 0.02 && is_cordage(&table.get(id).props)).then_some((a, s, id))
        })
    });
    let Some((cord_ai, slot, cord_mat)) = cord else { return };
    let others: Vec<usize> = held.iter().copied().filter(|&a| a != cord_ai).collect();
    let (a_idx, b_idx) = match others.as_slice() {
        [a, b, ..] => (*a, *b),
        [b] => {
            // One held piece: tie it onto this person's own structure within reach.
            match sim.nearest_loose(pos, REACH_M * 2.0, |x| x.creator_id == Some(agent) && x.parts.len() < MAX_STRUCTURE_PARTS) {
                Some(s) => (s, *b),
                None => return,
            }
        }
        [] => return,
    };
    sim.check_for_pruning(cord_ai);
    let (kg, q) = sim.assemblies[cord_ai].parts[0].take_component(slot, 0.02);
    if kg <= 0.0 {
        return;
    }
    let tensile = table.get(cord_mat).props.tensile_mpa;
    exert_into_part(sim, idx, a_idx, 0, 300.0 * ctx.effort(), ctx.busy_s(), table);
    {
        sim.check_for_pruning(a_idx);
        sim.check_for_pruning(b_idx);
        let (a, b) = two_asms_mut(&mut sim.assemblies, a_idx, b_idx);
        let off = a.parts.len() as u16;
        a.parts.append(&mut b.parts);
        // The cord's own warmth goes to the bulk of what it now holds together.
        let bulk = (0..a.parts.len()).max_by(|&i, &j| a.parts[i].total_kg().total_cmp(&a.parts[j].total_kg()).then(j.cmp(&i))).unwrap_or(0);
        a.parts[bulk].add_heat(q);
        for mut j in b.joints.drain(..) {
            j.part_a_idx += off;
            j.part_b_idx += off;
            a.joints.push(j);
        }
        a.marks.append(&mut b.marks);
        a.joints.push(PhysicalJoint {
            part_a_idx: 0,
            part_b_idx: off,
            binding_mix: MaterialMix::pure(cord_mat),
            binding_mass_kg: kg as f32,
            shear_limit_n: tensile * 10.0,
            torque_limit_nm: tensile * 0.5,
            tightness_0_1: (0.6 * ctx.effort() as f32).clamp(0.2, 0.95),
        });
        a.cache = None;
        if a.creator_id.is_none() {
            a.creator_id = Some(agent);
        }
    }
    // `b` is now empty; Stage 5 prunes it.
    outcome.sharpness_gain = 0.2;
    outcome.shelter_gain = 0.05;
}

fn cool(sim: &mut Simulation, ctx: OperatorContext, table: &MaterialTable, outcome: &mut OutcomeVec) {
    let idx = ctx.idx;
    let pos = sim.humans[idx].pos;
    let pi = patch_index(sim, pos);
    let held = held_by_mass(sim, idx);
    let air_t = f64::from(sim.region.patches[pi].air.temp_k);
    let Some(hot) = held
        .iter()
        .copied()
        .find(|&a| f64::from(sim.assemblies[a].parts[0].temp_k) > air_t + 50.0)
        .or_else(|| sim.nearest_loose(pos, REACH_M, |a| f64::from(a.parts[0].temp_k) > air_t + 50.0 && !a.is_burning()))
    else {
        return;
    };
    // Plunge it into water: standing or flowing water here, else a held vessel of water.
    let surface = {
        let g = &sim.region.patches[pi].ground;
        g.standing_water_kg + g.flowing_water_kg
    };
    let m_w = 5.0f64;
    let (w_kg, w_heat) = if surface > 20.0 {
        let (kg, q) = sim.region.patches[pi].take_surface_water(m_w);
        (kg, q)
    } else if let Some((v, k)) = held.iter().copied().filter(|&a| a != hot).find_map(|a| {
        sim.assemblies[a].parts.iter().position(|p| p.free_liquid_kg() > 0.5).map(|k| (a, k))
    }) {
        sim.check_for_pruning(v);
        let p = &mut sim.assemblies[v].parts[k];
        let kg = p.free_liquid_kg().min(m_w);
        let frac = kg / p.water_kg.max(1e-9);
        let c_w = kg * chem::WATER_SPECIFIC_HEAT;
        let q = (c_w * f64::from(p.temp_k)).min(p.heat_j * frac.min(1.0));
        p.water_kg -= kg;
        p.heat_j -= q;
        p.sync();
        (kg, q)
    } else {
        return;
    };
    if w_kg <= 0.0 {
        return;
    }
    let (t0, c_p, h_p) = {
        let p = &sim.assemblies[hot].parts[0];
        (f64::from(p.temp_k), p.heat_capacity_j_k(), p.heat_j)
    };
    let c_w = w_kg * chem::WATER_SPECIFIC_HEAT;
    let total = h_p + w_heat;
    let mut t_eq = total / (c_p + c_w).max(1e-9);
    // Heat above boiling flashes water to steam (latent heat leaves with the vapor's store).
    let mut boiled = 0.0;
    if t_eq > 373.15 {
        let excess = total - (c_p + c_w) * 373.15;
        boiled = (excess / chem::WATER_LATENT_J_PER_KG).min(w_kg);
        t_eq = (total - boiled * chem::WATER_LATENT_J_PER_KG) / (c_p + c_w).max(1e-9);
    }
    let vapor_heat = boiled * chem::WATER_SPECIFIC_HEAT * t_eq;
    let liquid_heat = (w_kg - boiled) * chem::WATER_SPECIFIC_HEAT * t_eq;
    let part_heat = total - boiled * chem::WATER_LATENT_J_PER_KG - vapor_heat - liquid_heat;
    {
        let p = &mut sim.assemblies[hot].parts[0];
        p.heat_j = part_heat.max(0.0);
        p.sync();
        let rate = ((t0 - f64::from(p.temp_k)) / 2.0) as f32;
        let metallic = p.effective_props(table).log10_elec_cond_s_m >= 5.0;
        if metallic && rate > 100.0 {
            p.work_hardening = (p.work_hardening + 0.3).min(1.0);
            p.crystallinity = (p.crystallinity - 0.2).max(0.0);
            outcome.sharpness_gain = 0.5;
        }
        sim.capabilities.max_quench_rate_k_s = sim.capabilities.max_quench_rate_k_s.max(rate);
        outcome.heat_gain_k = -(t0 as f32 - p.temp_k);
    }
    let patch = &mut sim.region.patches[pi];
    // Steam carries its latent heat in the vapor store; the rest of the water runs off here.
    patch.add_vapor(boiled, vapor_heat);
    patch.add_surface_water(w_kg - boiled, liquid_heat);
}
