//! Locomotion on a buoyant assembly moves its actual passengers and cargo to the next shore.
use crate::{Simulation, operators};
use soc_core::WorldPos;
use soc_matter::MaterialTable;

/// A port is a used landing with a sound load-bearing quay on the same bank.
pub fn ports(sim: &Simulation) -> usize {
    let mut sites = std::collections::BTreeSet::new();
    for a in &sim.assemblies {
        let pi = sim.region.patch_index_at_pos(a.pos.x_m, a.pos.y_m);
        if !a.is_carried_or_worn()
            && sim.region.patches[pi].ground.landings > 0
            && a.deck_load_kg(1.5) >= 75.0
        {
            sites.insert(pi);
        }
    }
    sites.len()
}

pub(crate) fn travel(
    sim: &mut Simulation,
    idx: usize,
    dest: WorldPos,
    table: &MaterialTable,
) -> Option<f64> {
    let start = sim.humans[idx].pos;
    let hull_i = sim.nearest_loose(start, crate::engine::REACH_M, |a| {
        a.buoyant_payload_kg() >= sim.humans[idx].total_kg()
            && a.parts
                .iter()
                .any(|p| p.geom.length_m >= 1.5 && p.geom.width_m >= 0.45)
    })?;
    let hull = &sim.assemblies[hull_i];
    let origin = hull.pos;
    let radius = hull
        .parts
        .iter()
        .map(|p| f64::from(p.geom.width_m) * 0.5)
        .fold(0.5, f64::max);
    let passengers: Vec<_> = sim
        .humans
        .iter()
        .enumerate()
        .filter(|(i, h)| {
            *i == idx
                || (h.alive && h.pos.layer == origin.layer && h.pos.distance_2d_m(origin) < radius)
        })
        .map(|(i, _)| i)
        .collect();
    let cargo: Vec<_> = sim
        .nearby_loose_assemblies(origin, radius)
        .into_iter()
        .filter(|&i| {
            i != hull_i
                && !sim.assemblies[i].is_carried_or_worn()
                && sim.assemblies[i].total_mass_kg() < 30.0
                && sim.assemblies[i].pos.distance_2d_m(origin) < radius
        })
        .collect();
    let load = passengers
        .iter()
        .map(|&i| {
            let h = &sim.humans[i];
            h.total_kg() + operators::carried_kg(sim, h.id)
        })
        .sum::<f64>()
        + cargo
            .iter()
            .map(|&i| sim.assemblies[i].total_mass_kg())
            .sum::<f64>();
    if load > hull.buoyant_payload_kg() {
        return None;
    }

    let area = hull
        .parts
        .iter()
        .map(|p| f64::from(p.geom.width_m * p.geom.length_m))
        .fold(0.1, f64::max);
    let draft = (hull.total_mass_kg() + load) / (area * 1000.0);
    let length = origin.distance_2d_m(dest);
    if length < 0.01 {
        return None;
    }
    let intervals = (length / (0.25 * sim.region.patch_size_m)).ceil().max(1.0) as usize;
    let mut distance = 0.0;
    let point = |d: f64| {
        WorldPos::new(
            origin.x_m + (dest.x_m - origin.x_m) * d / length,
            origin.y_m + (dest.y_m - origin.y_m) * d / length,
            origin.layer,
        )
    };
    let navigable = |pos: WorldPos| {
        let p = sim.region.patch_at_pos(pos.x_m, pos.y_m);
        p.ground.water_depth_m(p.area_m2) >= draft
            && !p.ground.is_frozen_passable(p.area_m2)
            && p.ground.lava_kg <= 1.0
    };
    if !navigable(origin) {
        return None;
    }
    let mut landing = None;
    for k in 1..=intervals {
        let mut next = length * k as f64 / intervals as f64;
        if !navigable(point(next)) {
            while next - distance > 0.01 {
                let mid = 0.5 * (distance + next);
                if navigable(point(mid)) {
                    distance = mid;
                } else {
                    next = mid;
                }
            }
            let bank = point(next);
            let p = sim.region.patch_at_pos(bank.x_m, bank.y_m);
            if p.ground.lava_kg <= 1.0 && p.ground.water_depth_m(p.area_m2) < 0.35 {
                landing = Some(bank);
            }
            break;
        }
        distance = next;
    }
    if distance <= 0.01 {
        return None;
    }
    let cost = 0.2 * (load + hull.total_mass_kg());
    let paid = operators::exert_into_patch(sim, idx, cost * distance, table);
    let moved = (paid / cost).clamp(0.0, distance);
    if moved == 0.0 {
        return Some(0.0);
    }
    let dx = (dest.x_m - origin.x_m) * moved / length;
    let dy = (dest.y_m - origin.y_m) * moved / length;
    let edge = sim.region.patch_size_m * f64::from(sim.region.size) - 1.0;
    let shift = |p: WorldPos| {
        WorldPos::new(
            (p.x_m + dx).clamp(1.0, edge),
            (p.y_m + dy).clamp(1.0, edge),
            p.layer,
        )
    };
    sim.move_assembly(hull_i, shift(origin));
    let landing = landing.filter(|_| moved >= distance - 0.001);
    for i in cargo {
        sim.move_assembly(i, landing.unwrap_or_else(|| shift(sim.assemblies[i].pos)));
    }
    for &i in &passengers {
        sim.humans[i].pos = landing.unwrap_or_else(|| shift(sim.humans[i].pos));
        sim.sync_held_positions(sim.humans[i].id);
    }
    if let Some(bank) = landing {
        let pi = sim.region.patch_index_at_pos(bank.x_m, bank.y_m);
        let p = &mut sim.region.patches[pi];
        p.ground.landings = p.ground.landings.saturating_add(1);
        sim.mark_patch_changed(pi);
        sim.push_causal_event(
            None,
            Some(sim.humans[idx].id),
            Some(sim.assemblies[hull_i].instance_id),
            format!("Landed with {} aboard at patch {}", passengers.len(), pi),
        );
    }
    Some(moved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use soc_core::{PartId, ScenarioConfig, SeedSpec};
    use soc_objects::{PartGeometry, PhysicalPart};

    #[test]
    fn a_forceful_grasp_on_water_transfers_only_a_reachable_aquatic_animal() {
        use soc_mind::{HandSide, MotorAction, MotorPrimitive, PerceptualField};
        let mut s = Simulation::new(ScenarioConfig {
            seed: SeedSpec::Fixed(5),
            fine_grid_size: 16,
            ..Default::default()
        })
        .unwrap();
        let pos = s.humans[0].pos;
        let pi = s.region.patch_index_at_pos(pos.x_m, pos.y_m);
        s.region.patches[pi].ground.standing_water_kg = 1500.0 * s.region.patches[pi].area_m2;
        s.humans[0].intero.energy_deficit = 0.8;
        s.ecology.animals.truncate(1);
        let animal = &mut s.ecology.animals[0];
        animal.is_predator = false;
        animal.dead = false;
        animal.pos = pos;
        animal.body_kg = 0.45;
        animal.genome.genes[27] = 0.15;
        let who = s.humans[0].id;
        let ctx = operators::MotorContext {
            idx: 0,
            agent_id: who,
            agent_pos: pos,
            focus_asm_idx: None,
            dt_s: 60.0,
            world_span: s.region.patch_size_m * 16.0,
            action: MotorAction {
                primitive: MotorPrimitive::GraspRelease {
                    hand: HandSide::Left,
                    target_slot: 2,
                    grip_force_frac: 0.9,
                },
                ..Default::default()
            },
        };
        let table = MaterialTable::builtin().unwrap();
        let fish = |s: &mut Simulation| {
            operators::execute_motor_primitive(s, ctx, &PerceptualField::default(), table)
        };
        fish(&mut s);
        assert!(!s.ecology.animals[0].dead);
        s.ecology.animals[0].genome.genes[27] = 0.9;
        let before = s.total_world_mass_kg();
        fish(&mut s);
        assert!(s.ecology.animals[0].dead);
        assert_eq!(s.ecology.animals[0].body_kg, 0.0);
        assert!(
            s.held_indices(who)
                .iter()
                .any(|&i| (s.assemblies[i].total_mass_kg() - 0.45).abs() < 1e-6)
        );
        assert!((s.total_world_mass_kg() - before).abs() < 1e-4);
    }

    #[test]
    fn a_loaded_hull_ferries_people_to_the_shore_and_cannot_sail_overland() {
        let mut s = Simulation::new(ScenarioConfig {
            seed: SeedSpec::Fixed(5),
            fine_grid_size: 16,
            ..Default::default()
        })
        .unwrap();
        let side = s.region.patch_size_m;
        let pos = WorldPos::new(4.5 * side, 4.5 * side, 0);
        for h in &mut s.humans {
            h.pos = WorldPos::new(8.0 * side, 8.0 * side, 0);
        }
        s.humans[0].pos = pos;
        s.humans[1].pos = pos;
        for (i, p) in s.region.patches.iter_mut().enumerate() {
            p.ground.surface_ice_kg = 0.0;
            p.ground.flowing_water_kg = 0.0;
            p.ground.standing_water_kg = if i % 16 < 7 { 2000.0 * p.area_m2 } else { 0.0 };
        }
        let geom = PartGeometry::shell(3.0, 1.1, 0.7, 0.04, 1.0, [0.0, 0.0, 1.0], 0.02, 24.0);
        let part = PhysicalPart::from_matter(
            PartId(9000),
            soc_matter::archetype_sample(9, 24.0, 293.0),
            0.0,
            geom,
        );
        let boat = s.spawn_assembly(part, pos, None, None);
        let table = MaterialTable::builtin().unwrap();
        let destination = WorldPos::new(8.5 * side, pos.y_m, 0);
        let cargo = s.spawn_assembly(
            PhysicalPart::from_matter(
                PartId(9090),
                soc_matter::archetype_sample(4, 1.0, 293.0),
                0.0,
                PartGeometry::from_box_and_edge(0.12, 0.12, 0.12, 1.0, 300.0, 0.9),
            ),
            pos,
            None,
            None,
        );
        let before = s.total_world_mass_kg();
        assert!(travel(&mut s, 0, destination, table).unwrap() > side);
        assert!(s.humans[0].pos.distance_2d_m(s.assemblies[boat].pos) < 0.02);
        assert_eq!(s.humans[1].pos, s.humans[0].pos);
        assert!(s.humans[0].pos.x_m >= 7.0 * side);
        assert!(s.assemblies[boat].pos.x_m < 7.0 * side);
        assert_eq!(
            s.region
                .patch_at_pos(s.humans[0].pos.x_m, pos.y_m)
                .ground
                .landings,
            1
        );
        assert!((s.total_world_mass_kg() - before).abs() < 1e-4);
        assert_eq!(s.assemblies[cargo].pos, s.humans[0].pos);
        assert_eq!(ports(&s), 0);
        let deck = PartGeometry::from_box_and_edge(3.0, 0.8, 0.25, 100.0, 100.0, 0.5);
        s.spawn_assembly(
            PhysicalPart::from_matter(
                PartId(9001),
                soc_matter::archetype_sample(4, 100.0, 293.0),
                0.0,
                deck,
            ),
            s.humans[0].pos,
            None,
            None,
        );
        assert_eq!(ports(&s), 1);
        assert!(travel(&mut s, 0, pos, table).unwrap() > side);
        assert!(s.humans[1].pos.distance_2d_m(pos) < 0.02);
        s.assemblies[boat].parts[0].geom.aperture_dir[2] = -1.0;
        assert!(travel(&mut s, 0, destination, table).is_none());
    }
}
