//! Chemical operators: mixing, dissolving, fermenting, reacting and separating real matter.

use crate::engine::Simulation;
use crate::operators::{OperatorContext, dump_slice, exert_into_part, held_by_mass, part_from_slice, patch_index, two_asms_mut};
use soc_matter::{MaterialTable, chem};
use soc_mind::{ActionOp, OutcomeVec};
use soc_objects::PartSlice;
use soc_world::step_reduction;

pub fn execute(sim: &mut Simulation, op: ActionOp, ctx: OperatorContext, table: &MaterialTable, outcome: &mut OutcomeVec) {
    match op {
        ActionOp::Mix => mix(sim, ctx, table, outcome),
        ActionOp::Dissolve => dissolve(sim, ctx, table),
        ActionOp::Ferment => ferment(sim, ctx, table),
        ActionOp::React => react(sim, ctx, table, outcome),
        ActionOp::Refine => refine(sim, ctx, table, outcome),
        _ => {}
    }
}

/// Dominant component of a part (slot with most mass).
fn dominant(p: &soc_objects::PhysicalPart) -> Option<usize> {
    (0..4).filter(|&i| p.mix.mat_ids[i] != 0 && p.comp_kg[i] > 0.0).max_by(|&a, &b| p.comp_kg[a].total_cmp(&p.comp_kg[b]))
}

fn mix(sim: &mut Simulation, ctx: OperatorContext, table: &MaterialTable, outcome: &mut OutcomeVec) {
    let _ = outcome;
    let idx = ctx.idx;
    let held = held_by_mass(sim, idx);
    match held.as_slice() {
        [] => {}
        [only] => {
            // Work water from the ground into the held matter.
            let ai = *only;
            let pi = patch_index(sim, sim.humans[idx].pos);
            let want = 0.3 * sim.assemblies[ai].parts[0].dry_kg() - sim.assemblies[ai].parts[0].water_kg;
            if want <= 0.0 {
                return;
            }
            let (kg, q) = sim.region.patches[pi].take_surface_water(want);
            if kg <= 0.0 {
                return;
            }
            let p = &mut sim.assemblies[ai].parts[0];
            p.water_kg += kg;
            p.heat_j += q;
            p.sync();
            exert_into_part(sim, idx, ai, 0, 200.0 * ctx.effort(), ctx.busy_s(), table);
        }
        _ => {
            let a = held[0];
            let b = held[held.len() - 1];
            if sim.assemblies[b].parts[0].effective_props(table).hardness_mohs >= 3.5 {
                return;
            }
            let (base, added) = {
                let pa = &sim.assemblies[a].parts[0];
                let pb = &sim.assemblies[b].parts[0];
                (dominant(pa).map(|s| pa.mix.mat_ids[s]), dominant(pb).map(|s| pb.mix.mat_ids[s]))
            };
            let mixed = {
                sim.check_for_pruning(a);
                sim.check_for_pruning(b);
                let (pa, pb) = two_asms_mut(&mut sim.assemblies, a, b);
                let (pa, pb) = (&mut pa.parts[0], &mut pb.parts[0]);
                let share_of = pa.dry_kg();
                let slice = pb.take_fraction(0.5);
                if pa.absorb(&slice) {
                    let share = slice.dry_kg() / (share_of + slice.dry_kg()).max(1e-12);
                    // A trace of a different element in a semiconductor shifts its carrier balance.
                    if let (Some(bm), Some(am)) = (base, added) {
                        let bp = &table.get(bm).props;
                        let ap = &table.get(am).props;
                        if (0.5..=3.6).contains(&bp.bandgap_ev) && share < 0.05 && am != bm {
                            pa.dopant_rx = (pa.dopant_rx + (ap.rx_polarity - bp.rx_polarity) * share as f32 * 20.0).clamp(-1.0, 1.0);
                        }
                    }
                    Some(pa.mix.physical_hash())
                } else {
                    pb.absorb(&slice);
                    None
                }
            };
            if let Some(h) = mixed {
                sim.capabilities.record_mix_hash(h);
                exert_into_part(sim, idx, a, 0, 300.0 * ctx.effort(), ctx.busy_s(), table);
            }
        }
    }
}

/// Salts and similar soft, non-burning, non-metallic minerals go into water.
fn is_soluble(p: &soc_matter::MaterialProps) -> bool {
    p.hardness_mohs > 0.0
        && p.hardness_mohs <= 3.0
        && p.combustion_mj_kg <= 0.0
        && !chem::is_metallic(p)
        && p.bio_utility.abs() < 0.9
        && p.brittleness_0_1 >= 0.4
}

/// A held vessel holding free liquid: (assembly index, part index).
fn vessel(sim: &Simulation, held: &[usize]) -> Option<(usize, usize)> {
    held.iter().find_map(|&a| sim.assemblies[a].parts.iter().position(|p| p.free_liquid_kg() > 0.1).map(|k| (a, k)))
}

fn dissolve(sim: &mut Simulation, ctx: OperatorContext, table: &MaterialTable) {
    let idx = ctx.idx;
    let held = held_by_mass(sim, idx);
    let Some((v, k)) = vessel(sim, &held) else { return };
    let solute = held.iter().copied().filter(|&a| a != v).find_map(|a| {
        let p = &sim.assemblies[a].parts[0];
        (0..4).find(|&s| p.mix.mat_ids[s] != 0 && p.comp_kg[s] > 1e-4 && is_soluble(&table.get(p.mix.mat_ids[s]).props)).map(|s| (a, s))
    });
    let Some((sa, slot)) = solute else { return };
    let room = sim.assemblies[v].parts[k].free_liquid_kg() * 0.3;
    let mat = sim.assemblies[sa].parts[0].mix.mat_ids[slot];
    sim.check_for_pruning(sa);
    let (kg, q) = sim.assemblies[sa].parts[0].take_component(slot, (0.1 * ctx.effort()).min(room));
    if kg <= 0.0 {
        return;
    }
    if !sim.assemblies[v].parts[k].add_material(mat, kg, q) {
        sim.assemblies[sa].parts[0].add_material(mat, kg, q);
        return;
    }
    exert_into_part(sim, idx, v, k, 200.0 * ctx.effort(), ctx.busy_s(), table);
    let h = sim.assemblies[v].parts[k].mix.physical_hash();
    sim.capabilities.record_mix_hash(h);
}

fn ferment(sim: &mut Simulation, ctx: OperatorContext, table: &MaterialTable) {
    let idx = ctx.idx;
    let held = held_by_mass(sim, idx);
    let Some((v, k)) = vessel(sim, &held) else { return };
    // Put food into the water of the vessel; microbes and time do the rest (Subsystem E).
    let food = held.iter().copied().filter(|&a| a != v).find(|&a| {
        let p = &sim.assemblies[a].parts[0];
        crate::engine::edible_energy_j(p, table) > 0.0
    });
    let Some(f) = food else { return };
    let ok = {
        sim.check_for_pruning(v);
        sim.check_for_pruning(f);
        let (va, fa) = two_asms_mut(&mut sim.assemblies, v, f);
        let fp = &mut fa.parts[0];
        let frac = (0.5 / fp.total_kg().max(1e-9)).min(1.0);
        let slice = fp.take_fraction(frac);
        let vp = &mut va.parts[k];
        if vp.absorb(&slice) {
            vp.microbe_load = vp.microbe_load.max(0.3);
            true
        } else {
            fp.absorb(&slice);
            false
        }
    };
    if ok {
        exert_into_part(sim, idx, v, k, 100.0, ctx.busy_s(), table);
    }
}

fn react(sim: &mut Simulation, ctx: OperatorContext, table: &MaterialTable, outcome: &mut OutcomeVec) {
    let idx = ctx.idx;
    let held = held_by_mass(sim, idx);
    let [a, b, ..] = held.as_slice() else { return };
    let (a, b) = (*a, *b);
    let pi = patch_index(sim, sim.humans[idx].pos);
    // Hold the two pieces pressed together: whatever their temperatures drive happens now.
    let (reactions, gap, dt_k) = {
        sim.check_for_pruning(a);
        sim.check_for_pruning(b);
        let (aa, bb) = two_asms_mut(&mut sim.assemblies, a, b);
        let t0 = aa.parts[0].temp_k + bb.parts[0].temp_k;
        let patch = &mut sim.region.patches[pi];
        let mut r = step_reduction(&mut aa.parts[0], Some(&mut bb.parts[0]), patch, ctx.busy_s(), table);
        r.extend(step_reduction(&mut bb.parts[0], Some(&mut aa.parts[0]), patch, ctx.busy_s(), table));
        let rx = |p: &soc_objects::PhysicalPart| dominant(p).map_or(0.0, |s| table.get(p.mix.mat_ids[s]).props.rx_polarity);
        let gap = (rx(&aa.parts[0]) - rx(&bb.parts[0])).abs();
        (r, gap, aa.parts[0].temp_k + bb.parts[0].temp_k - t0)
    };
    if reactions.is_empty() {
        return;
    }
    sim.book_all(reactions);
    sim.capabilities.max_delta_rx_harnessed = sim.capabilities.max_delta_rx_harnessed.max(gap);
    for ai in [a, b] {
        let h = sim.assemblies[ai].parts[0].mix.physical_hash();
        sim.capabilities.record_mix_hash(h);
    }
    outcome.heat_gain_k = dt_k * 0.5;
}

fn refine(sim: &mut Simulation, ctx: OperatorContext, table: &MaterialTable, outcome: &mut OutcomeVec) {
    let idx = ctx.idx;
    let pos = sim.humans[idx].pos;
    let held = held_by_mass(sim, idx);
    for ai in held {
        let p = &sim.assemblies[ai].parts[0];
        let t = p.temp_k;
        let present: Vec<usize> = (0..4).filter(|&s| p.mix.mat_ids[s] != 0 && p.comp_kg[s] > 1e-4).collect();
        if present.len() < 2 {
            continue;
        }
        let props = |s: usize| table.get(p.mix.mat_ids[s]).props;
        // Liquation: a molten component runs out of a still-solid one.
        let molten = present.iter().copied().find(|&s| props(s).thermal_ceiling_k < t);
        let solid_left = present.iter().any(|&s| props(s).thermal_ceiling_k >= t);
        // Winnowing: a light component blows off a much denser one.
        let max_rho = present.iter().map(|&s| props(s).density_g_cm3).fold(0.0f32, f32::max);
        let chaff = present.iter().copied().find(|&s| props(s).density_g_cm3 < 0.6 * max_rho);
        let (slot, hot) = match (molten, solid_left, chaff) {
            (Some(s), true, _) => (s, true),
            (_, _, Some(s)) => (s, false),
            _ => continue,
        };
        let mat = p.mix.mat_ids[slot];
        let kg_all = p.comp_kg[slot];
        let work = if hot { 200.0 } else { 600.0 } * ctx.effort();
        exert_into_part(sim, idx, ai, 0, work, ctx.busy_s(), table);
        sim.check_for_pruning(ai);
        let (kg, q) = sim.assemblies[ai].parts[0].take_component(slot, kg_all);
        if kg <= 0.0 {
            return;
        }
        let mut slice = PartSlice::default();
        slice.comp[0] = (mat, kg);
        slice.heat_j = q;
        if hot {
            // Molten matter runs out onto the ground rather than into the hand.
            let Some(np) = part_from_slice(sim, &slice, (3.0, 2.0, 1.0), 2000.0, table) else { return };
            let aid = sim.humans[idx].id;
            sim.spawn_assembly(np, pos, Some(aid), None);
            outcome.heat_gain_k = t - sim.region.patches[patch_index(sim, pos)].air.temp_k;
        } else {
            // Chaff blows away onto the ground as loose litter.
            let pi = patch_index(sim, pos);
            dump_slice(sim, pi, &slice);
        }
        return;
    }
}
