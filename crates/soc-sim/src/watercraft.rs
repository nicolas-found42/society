//! Locomotion on a buoyant assembly moves its actual passengers and cargo to the next shore.
use crate::{Simulation, operators};
use soc_core::WorldPos;
use soc_matter::MaterialTable;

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
    let mut landed = false;
    for k in 0..=intervals {
        let f = k as f64 / intervals as f64;
        let p = sim.region.patch_at_pos(
            origin.x_m + (dest.x_m - origin.x_m) * f,
            origin.y_m + (dest.y_m - origin.y_m) * f,
        );
        if p.ground.water_depth_m(p.area_m2) < draft
            || p.ground.is_frozen_passable(p.area_m2)
            || p.ground.lava_kg > 1.0
        {
            landed = k > 0;
            break;
        }
        distance = f * length;
    }
    if distance <= 0.0 {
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
    for i in cargo {
        sim.move_assembly(i, shift(sim.assemblies[i].pos));
    }
    for &i in &passengers {
        sim.humans[i].pos = shift(sim.humans[i].pos);
        sim.sync_held_positions(sim.humans[i].id);
    }
    if landed && moved >= distance - 0.001 {
        let pi = sim
            .region
            .patch_index_at_pos(origin.x_m + dx, origin.y_m + dy);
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
        let before = s.total_world_mass_kg();
        assert!(travel(&mut s, 0, destination, table).unwrap() > side);
        assert_eq!(s.humans[0].pos, s.assemblies[boat].pos);
        assert_eq!(s.humans[1].pos, s.humans[0].pos);
        assert!(s.humans[0].pos.x_m < 7.0 * side);
        assert_eq!(
            s.region
                .patch_at_pos(s.humans[0].pos.x_m, pos.y_m)
                .ground
                .landings,
            1
        );
        assert!((s.total_world_mass_kg() - before).abs() < 1e-4);
        s.assemblies[boat].parts[0].geom.aperture_dir[2] = -1.0;
        assert!(travel(&mut s, 0, destination, table).is_none());
    }
}
