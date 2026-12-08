//! Mechanical operators: striking, grinding, cutting, spinning, pressing and bending real parts.

use crate::engine::{REACH_M, Simulation};
use crate::operators::{heat_part_over, rub_pair,
    OperatorContext, can_carry, dump_slice, exert, exert_into_part, held_by_mass, make_part, part_from_slice, patch_index,
    pick_up, place_new, record_edge,
};
use soc_core::PartId;
use soc_matter::{MaterialMix, MaterialTable, chem};
use soc_mind::{ActionOp, OutcomeVec};
use soc_objects::{PartGeometry, PhysicalPart, evaluate_cut, evaluate_grind, evaluate_strike_fracture};

/// Muscle work put into one blow (J).
const BLOW_J: f64 = 30.0;
/// Seconds between blows.
const BLOW_S: f64 = 4.0;
/// Sustained muscle power for grinding, drilling and sawing (W).
const STEADY_W: f64 = 50.0;

pub fn execute(sim: &mut Simulation, op: ActionOp, ctx: OperatorContext, table: &MaterialTable, outcome: &mut OutcomeVec) {
    match op {
        ActionOp::Strike => strike(sim, ctx, table, outcome),
        ActionOp::Grind => grind(sim, ctx, table, outcome),
        ActionOp::Cut => cut(sim, ctx, table, outcome),
        ActionOp::Spin => spin(sim, ctx, table, outcome),
        ActionOp::Press => press(sim, ctx, table, outcome),
        ActionOp::Bend => bend(sim, ctx, table, outcome),
        _ => {}
    }
}

fn heft(sim: &Simulation, ai: usize, table: &MaterialTable) -> f64 {
    let p = &sim.assemblies[ai].parts[0];
    p.total_kg() * f64::from(p.effective_props(table).hardness_mohs)
}

/// A probe of a material for cutting-resistance checks (never enters the world).
fn probe(mat: u16, kg: f32) -> PhysicalPart {
    PhysicalPart::new(PartId(0), MaterialMix::pure(mat), PartGeometry::from_box_and_edge(0.3, 0.15, 0.08, kg, 5000.0, 1.2), kg, 300.0)
}

fn strike(sim: &mut Simulation, ctx: OperatorContext, table: &MaterialTable, outcome: &mut OutcomeVec) {
    let idx = ctx.idx;
    let pos = sim.humans[idx].pos;
    let agent = sim.humans[idx].id;
    let held = held_by_mass(sim, idx);
    if held.is_empty() {
        // Empty hands: take up the nearest loose thing within reach to strike with.
        if let Some(ai) = sim.nearest_loose(pos, REACH_M, |a| a.total_mass_kg() < 5.0 && !a.is_burning()) {
            pick_up(sim, idx, ai);
        }
        return;
    }
    let striker = held
        .iter()
        .copied()
        .max_by(|&a, &b| heft(sim, a, table).total_cmp(&heft(sim, b, table)).then(b.cmp(&a)))
        .unwrap_or(held[0]);
    let striker_part = sim.assemblies[striker].parts[0].clone();
    let blows = ((ctx.busy_s() / BLOW_S) as usize).clamp(1, 30);
    let target = held
        .iter()
        .copied()
        .find(|&a| a != striker)
        .or_else(|| sim.nearest_loose(pos, REACH_M, |a| !a.is_burning() && a.holder.is_none()));

    if let Some(t) = target {
        for _ in 0..blows {
            let e = exert(sim, idx, BLOW_J * ctx.effort(), table);
            if e <= 0.0 {
                break;
            }
            let pid = sim.next_part();
            let out = {
                sim.check_for_pruning(t);
                let tp = &mut sim.assemblies[t].parts[0];
                evaluate_strike_fracture(&striker_part, tp, e as f32, pid, table)
            };
            heat_part_over(sim, t, 0, e, ctx.busy_s() / blows as f64);
            if let Some(flake) = out.flake {
                let (edge, rough) = (flake.geom.edge_radius_um, flake.geom.roughness_um);
                place_new(sim, idx, flake);
                record_edge(sim, agent, edge, rough);
                outcome.sharpness_gain = (10.0 / edge.max(0.05)).min(5.0);
                break;
            }
        }
        return;
    }

    let pi = patch_index(sim, pos);
    // Nothing loose to strike: a blow at an animal within reach.
    let animal = sim
        .ecology
        .animals
        .iter()
        .enumerate()
        .filter(|(_, a)| !a.dead && a.pos.distance_2d_m(pos) <= REACH_M)
        .min_by(|(_, a), (_, b)| a.pos.distance_2d_m(pos).total_cmp(&b.pos.distance_2d_m(pos)).then(a.id.cmp(&b.id)))
        .map(|(i, _)| i);
    if let Some(an) = animal {
        let mut total = 0.0;
        for _ in 0..blows.min(10) {
            total += exert(sim, idx, BLOW_J * 1.5 * ctx.effort(), table);
        }
        sim.region.patches[pi].add_heat(total);
        // Blow energy on a fine edge or point does far more harm than on a blunt face.
        let edge = f64::from(striker_part.geom.edge_radius_um);
        let roll = f64::from(sim.humans[idx].rng.next_f32());
        let fear = f64::from(sim.humans[idx].rng.next_f32());
        let a = &mut sim.ecology.animals[an];
        let harm = total * (1.0 + 30.0 / edge.max(1.0)) / (a.body_kg.max(1.0) * 40.0);
        if roll < harm.min(0.95) {
            a.dead = true;
            outcome.food_or_water_gain = 0.3;
            let kg = a.body_kg;
            sim.push_causal_event(None, Some(agent), None, format!("Agent {} killed an animal of {kg:.0} kg", agent.raw()));
        } else {
            let (dx, dy) = (a.pos.x_m - pos.x_m, a.pos.y_m - pos.y_m);
            let d = dx.hypot(dy).max(1e-3);
            a.pos.x_m = (a.pos.x_m + dx / d * 15.0).clamp(1.0, ctx.world_span - 1.0);
            a.pos.y_m = (a.pos.y_m + dy / d * 15.0).clamp(1.0, ctx.world_span - 1.0);
            if a.is_predator && fear < f64::from(a.traits.aggression_0_1) {
                let h = &mut sim.humans[idx];
                h.injury_0_1 = (h.injury_0_1 + 0.2).min(1.0);
                h.health_0_1 = (h.health_0_1 - 0.1).max(0.0);
                outcome.pain_incurred = 1.0;
            }
        }
        return;
    }

    // Or at a plant: a branch or stem snaps off.
    let plant = sim
        .ecology
        .plants_within(pos.x_m, pos.y_m, REACH_M)
        .into_iter()
        .map(|i| (i, &sim.ecology.plants[i]))
        .filter(|(_, p)| p.body_kg > 0.5)
        .min_by(|(_, a), (_, b)| a.pos.distance_2d_m(pos).total_cmp(&b.pos.distance_2d_m(pos)).then(a.id.cmp(&b.id)))
        .map(|(i, _)| i);
    if let Some(pl) = plant {
        let mut total = 0.0;
        for _ in 0..blows {
            total += exert(sim, idx, BLOW_J * ctx.effort(), table);
        }
        sim.region.patches[pi].add_heat(total);
        let want = (total * 0.002).min(1.5).min(sim.ecology.plants[pl].body_kg * 0.3);
        if want < 0.01 || !can_carry(sim, idx, want) {
            return;
        }
        let kg = sim.ecology.plants[pl].take_body(want);
        let mat = sim.ecology.plants[pl].body_mat_id;
        if let Some(part) = make_part(sim, pi, &[(mat, kg)], 0.0, (20.0, 1.5, 1.5), 3000.0, table) {
            place_new(sim, idx, part);
        }
    }
}

fn grind(sim: &mut Simulation, ctx: OperatorContext, table: &MaterialTable, outcome: &mut OutcomeVec) {
    let idx = ctx.idx;
    let pos = sim.humans[idx].pos;
    let agent = sim.humans[idx].id;
    let held = held_by_mass(sim, idx);
    // The piece being worked is the held one with the finest edge.
    let Some(target) = held.iter().copied().min_by(|&a, &b| {
        sim.assemblies[a].parts[0]
            .geom
            .edge_radius_um
            .total_cmp(&sim.assemblies[b].parts[0].geom.edge_radius_um)
            .then(a.cmp(&b))
    }) else {
        return;
    };
    let pi = patch_index(sim, pos);
    // Rub it on another held stone, a loose boulder, or the bare ground.
    let abrasive = held
        .iter()
        .copied()
        .filter(|&a| a != target)
        .max_by(|&a, &b| {
            let ha = sim.assemblies[a].parts[0].effective_props(table).hardness_mohs;
            let hb = sim.assemblies[b].parts[0].effective_props(table).hardness_mohs;
            ha.total_cmp(&hb).then(b.cmp(&a))
        })
        .or_else(|| sim.nearest_loose(pos, REACH_M, |a| a.total_mass_kg() >= 2.0 && !a.is_burning()))
        .map(|a| sim.assemblies[a].parts[0].clone())
        .or_else(|| {
            let g = &sim.region.patches[pi].ground;
            (g.surface_kg > 1.0 && g.surface_mat_id != 0).then(|| probe(g.surface_mat_id, 10.0))
        });
    let Some(ab) = abrasive else { return };
    let w = exert(sim, idx, STEADY_W * ctx.busy_s() * ctx.effort(), table);
    if w <= 0.0 {
        return;
    }
    let (ok, dust) = {
        sim.check_for_pruning(target);
        let tp = &mut sim.assemblies[target].parts[0];
        let ok = evaluate_grind(&ab, tp, w as f32, table);
        let dust = if ok {
            let old_dry = tp.dry_kg();
            let s = tp.take_fraction((w / 2.0e6).min(0.02));
            tp.rescale_geometry_to_mass(old_dry);
            Some(s)
        } else {
            None
        };
        (ok, dust)
    };
    heat_part_over(sim, target, 0, w, ctx.busy_s());
    if let Some(s) = dust {
        dump_slice(sim, pi, &s);
    }
    if ok {
        let g = sim.assemblies[target].parts[0].geom;
        record_edge(sim, agent, g.edge_radius_um, g.roughness_um);
        outcome.sharpness_gain = 0.6;
    }
}

fn cut(sim: &mut Simulation, ctx: OperatorContext, table: &MaterialTable, outcome: &mut OutcomeVec) {
    let idx = ctx.idx;
    let pos = sim.humans[idx].pos;
    let held = held_by_mass(sim, idx);
    let Some(tool) = held
        .iter()
        .copied()
        .filter(|&a| sim.assemblies[a].parts[0].geom.edge_radius_um < 500.0)
        .min_by(|&a, &b| {
            sim.assemblies[a].parts[0]
                .geom
                .edge_radius_um
                .total_cmp(&sim.assemblies[b].parts[0].geom.edge_radius_um)
                .then(a.cmp(&b))
        })
    else {
        return;
    };
    let tool_asm = sim.assemblies[tool].clone();
    let force = (150.0 * f64::from(sim.humans[idx].traits.strength) * ctx.effort()) as f32;
    let strokes = (ctx.busy_s() / 5.0).clamp(1.0, 60.0);
    let pi = patch_index(sim, pos);

    // 1. Butcher a carcass within reach.
    let carcass = sim
        .ecology
        .animals
        .iter()
        .enumerate()
        .filter(|(_, a)| a.dead && a.body_kg > 0.05 && a.pos.distance_2d_m(pos) <= REACH_M)
        .min_by(|(_, a), (_, b)| a.pos.distance_2d_m(pos).total_cmp(&b.pos.distance_2d_m(pos)).then(a.id.cmp(&b.id)))
        .map(|(i, _)| i);
    if let Some(c) = carcass {
        let meat = sim.ecology.animals[c].meat_mat_id;
        let res = evaluate_cut(&tool_asm, &probe(meat, 6.0), force, table);
        let w = exert(sim, idx, f64::from(res.control_cost_j).max(20.0) * strokes, table);
        sim.region.patches[pi].add_heat(w);
        if !res.succeeded {
            return;
        }
        let mut kg = (2.0 * ctx.effort() * ctx.busy_s() / 600.0).min(sim.ecology.animals[c].body_kg);
        while kg > 0.01 && !can_carry(sim, idx, kg) {
            kg *= 0.5;
        }
        if kg <= 0.01 {
            return;
        }
        let cover = sim.ecology.animals[c].cover_mat_id;
        let terms = sim.ecology.animals[c].take_body(kg);
        let flesh: Vec<(u16, f64)> = terms.iter().filter(|t| t.0 != cover).map(|t| (t.0, -t.1)).collect();
        let hide: Vec<(u16, f64)> = terms.iter().filter(|t| t.0 == cover).map(|t| (t.0, -t.1)).collect();
        if let Some(p) = make_part(sim, pi, &flesh, 0.0, (2.0, 1.5, 1.0), 5000.0, table) {
            outcome.food_or_water_gain = crate::operators::survival::smells_like_food_mj(&p, table);
            place_new(sim, idx, p);
        }
        if let Some(p) = make_part(sim, pi, &hide, 0.0, (20.0, 15.0, 1.0), 3000.0, table) {
            place_new(sim, idx, p);
        }
        sim.assemblies[tool].parts[0].geom.edge_radius_um += res.edge_wear_um;
        outcome.sharpness_gain = 0.2;
        return;
    }

    // 2. Split an object: another held one, else the nearest loose one in reach.
    let target = held
        .iter()
        .copied()
        .find(|&a| a != tool)
        .or_else(|| sim.nearest_loose(pos, REACH_M, |a| !a.is_burning()));
    if let Some(t) = target {
        let tp = sim.assemblies[t].parts[0].clone();
        let res = evaluate_cut(&tool_asm, &tp, force, table);
        let w = exert_into_part(sim, idx, t, 0, f64::from(res.control_cost_j).max(20.0) * strokes, ctx.busy_s(), table);
        let _ = w;
        if !res.succeeded || tp.total_kg() < 0.02 {
            return;
        }
        let (waste, piece) = {
            sim.check_for_pruning(t);
            let part = &mut sim.assemblies[t].parts[0];
            let old_dry = part.dry_kg();
            let waste = part.take_fraction(f64::from(res.crush_waste_frac).clamp(0.0, 0.3));
            let piece = part.take_fraction(0.5);
            part.rescale_geometry_to_mass(old_dry);
            (waste, piece)
        };
        dump_slice(sim, pi, &waste);
        let shape = (tp.geom.length_m, tp.geom.width_m, tp.geom.thickness_m * 0.5);
        if let Some(p) = part_from_slice(sim, &piece, shape, tp.geom.edge_radius_um.min(200.0), table) {
            place_new(sim, idx, p);
        }
        sim.assemblies[tool].parts[0].geom.edge_radius_um += res.edge_wear_um;
        outcome.sharpness_gain = 0.3;
        return;
    }

    // 3. Cut a pole from a plant within reach.
    let plant = sim
        .ecology
        .plants_within(pos.x_m, pos.y_m, REACH_M)
        .into_iter()
        .map(|i| (i, &sim.ecology.plants[i]))
        .filter(|(_, p)| p.body_kg > 1.0)
        .min_by(|(_, a), (_, b)| a.pos.distance_2d_m(pos).total_cmp(&b.pos.distance_2d_m(pos)).then(a.id.cmp(&b.id)))
        .map(|(i, _)| i);
    if let Some(pl) = plant {
        let mat = sim.ecology.plants[pl].body_mat_id;
        let res = evaluate_cut(&tool_asm, &probe(mat, 3.0), force, table);
        let w = exert(sim, idx, f64::from(res.control_cost_j).max(20.0) * strokes, table);
        sim.region.patches[pi].add_heat(w);
        if !res.succeeded {
            return;
        }
        let want = (2.5 * ctx.effort()).min(sim.ecology.plants[pl].body_kg * 0.4);
        if !can_carry(sim, idx, want) {
            return;
        }
        let kg = sim.ecology.plants[pl].take_body(want);
        if let Some(p) = make_part(sim, pi, &[(mat, kg)], 0.0, (40.0, 1.0, 1.0), 3000.0, table) {
            place_new(sim, idx, p);
        }
        sim.assemblies[tool].parts[0].geom.edge_radius_um += res.edge_wear_um;
    }
}

fn spin(sim: &mut Simulation, ctx: OperatorContext, table: &MaterialTable, outcome: &mut OutcomeVec) {
    let idx = ctx.idx;
    let pos = sim.humans[idx].pos;
    let agent = sim.humans[idx].id;
    let pi = patch_index(sim, pos);
    let held = held_by_mass(sim, idx);
    // Joined surfaces can intercept a current. A single loose shard does not act as a rotor.
    let area = held.iter().copied().find_map(|i| {
        let a = &sim.assemblies[i];
        if a.parts.len() < 2 || a.joints.len() + 1 < a.parts.len() {
            return None;
        }
        Some(a.parts.iter().map(|p| f64::from(p.geom.length_m * p.geom.width_m)).sum::<f64>())
    });
    if let Some(area) = area {
        let water_w = sim.region.river_power_w(pi, area);
        let wind = f64::from(sim.region.patches[pi].air.wind_speed_m_s());
        let air_w = 0.5 * 1.2 * area * wind.powi(3);
        // A crude rotor extracts only a fraction of the kinetic energy crossing its blades.
        let power_w = 0.30 * water_w.max(air_w);
        if power_w <= 0.0 {
            return;
        }
        let e = power_w * ctx.busy_s();
        // The region accounts for heat and matter but not flow kinetic energy. Work extracted
        // from the imposed current enters that ledger and thermalizes in the rotor's load.
        sim.energy_ledger.boundary_j += e;
        sim.region.patches[pi].add_heat(e);
        if power_w as f32 > sim.capabilities.max_mechanical_power_w {
            sim.capabilities.max_mechanical_power_w = power_w as f32;
        }
        if ctx.busy_s() >= 60.0 && e >= 1.0 && sim.capabilities.first_non_muscle_power_day.is_none() {
            sim.record_physical_first("First sustained mechanical power from wind or water", Some(agent), |c, d| {
                c.first_non_muscle_power_day = Some(d);
            });
        }
        outcome.signal_gain = (power_w / 100.0).min(2.0) as f32;
        return;
    }
    // Twirl one held object against another: friction heats both.
    if held.len() >= 2 {
        let (heavier, lighter) = (held[0], held[held.len() - 1]);
        outcome.heat_gain_k = rub_pair(sim, idx, heavier, lighter, STEADY_W * ctx.busy_s() * ctx.effort(), ctx.busy_s(), table);
    }
}

fn press(sim: &mut Simulation, ctx: OperatorContext, table: &MaterialTable, outcome: &mut OutcomeVec) {
    let idx = ctx.idx;
    let pi = patch_index(sim, sim.humans[idx].pos);
    let held = held_by_mass(sim, idx);
    let Some(&ai) = held.first() else { return };
    exert_into_part(sim, idx, ai, 0, 800.0 * ctx.effort(), ctx.busy_s(), table);
    let props = sim.assemblies[ai].parts[0].effective_props(table);
    let (out, q) = {
        sim.check_for_pruning(ai);
        let p = &mut sim.assemblies[ai].parts[0];
        let out = ((p.water_kg - 0.15 * p.dry_kg()).max(0.0) * 0.5 * ctx.effort().min(1.0)).min(p.water_kg);
        let q = (out * chem::WATER_SPECIFIC_HEAT * f64::from(p.temp_k)).min(p.heat_j);
        p.water_kg -= out;
        p.heat_j -= q;
        p.sync();
        (out, q)
    };
    if out > 0.0 {
        sim.region.patches[pi].add_surface_water(out, q);
    }
    // Wet, soft, non-brittle matter keeps the shape pressed into it: a hollow.
    let p = &mut sim.assemblies[ai].parts[0];
    if props.hardness_mohs < 2.5 && props.brittleness_0_1 < 0.9 && p.water_kg > 0.08 * p.dry_kg() && p.geom.hollow_vol_m3 < 1e-4 {
        let vol = p.geom.length_m * p.geom.width_m * p.geom.thickness_m;
        p.geom.hollow_vol_m3 = 0.4 * vol;
        outcome.shelter_gain = 0.2;
    }
}

fn bend(sim: &mut Simulation, ctx: OperatorContext, table: &MaterialTable, outcome: &mut OutcomeVec) {
    let idx = ctx.idx;
    let held = held_by_mass(sim, idx);
    let Some(ai) = held.iter().copied().max_by(|&a, &b| {
        sim.assemblies[a].parts[0]
            .geom
            .length_m
            .total_cmp(&sim.assemblies[b].parts[0].geom.length_m)
            .then(b.cmp(&a))
    }) else {
        return;
    };
    exert_into_part(sim, idx, ai, 0, 600.0 * ctx.effort(), ctx.busy_s(), table);
    let props = sim.assemblies[ai].parts[0].effective_props(table);
    if props.brittleness_0_1 > 0.65 {
        // Brittle and thin: it snaps in two.
        let piece = {
            let p = &mut sim.assemblies[ai].parts[0];
            if p.geom.thickness_m >= 0.03 || p.total_kg() < 0.01 {
                return;
            }
            let old = p.dry_kg();
            let s = p.take_fraction(0.5);
            p.rescale_geometry_to_mass(old);
            s
        };
        let g = sim.assemblies[ai].parts[0].geom;
        if let Some(np) = part_from_slice(sim, &piece, (g.length_m, g.width_m, g.thickness_m), 40.0, table) {
            place_new(sim, idx, np);
        }
        outcome.sharpness_gain = 0.1;
    } else {
        sim.check_for_pruning(ai);
        let p = &mut sim.assemblies[ai].parts[0];
        p.geom.curvature_inv_m += 0.5;
        if props.brittleness_0_1 < 0.35 {
            // Ductile metal hardens as it is worked.
            p.work_hardening = (p.work_hardening + 0.08).min(1.0);
            p.fatigue_damage = (p.fatigue_damage + 0.02).min(1.0);
        } else {
            p.fatigue_damage = (p.fatigue_damage + 0.01).min(1.0);
        }
    }
}
