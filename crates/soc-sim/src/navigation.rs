//! Bounded local walking routes. A clear ray allocates no search frontier.
use smallvec::{SmallVec, smallvec};
use soc_core::WorldPos;
use soc_world::FineRegion;
use std::collections::VecDeque;

pub(crate) type Route = SmallVec<[WorldPos; 8]>;

fn ground_open(region: &FineRegion, i: usize, supported: &impl Fn(usize) -> bool) -> bool {
    let p = &region.patches[i];
    p.ground.lava_kg <= 1.0
        && (p.ground.water_depth_m(p.area_m2) < 1.5
            || p.ground.is_frozen_passable(p.area_m2)
            || supported(i))
}

/// Visit every crossed cell. A diagonal crossing cannot squeeze between blocked corners.
fn clear(
    region: &FineRegion,
    from: WorldPos,
    to: WorldPos,
    supported: &impl Fn(usize) -> bool,
) -> bool {
    let n = i32::from(region.size);
    let side = region.patch_size_m;
    let dx = to.x_m - from.x_m;
    let dy = to.y_m - from.y_m;
    let step = |d: f64| {
        if d > 0.0 {
            1
        } else if d < 0.0 {
            -1
        } else {
            0
        }
    };
    let (sx, sy) = (step(dx), step(dy));
    let (mut x, mut y) = ((from.x_m / side) as i32, (from.y_m / side) as i32);
    let (tx, ty) = ((to.x_m / side) as i32, (to.y_m / side) as i32);
    let open = |x: i32, y: i32| {
        (0..n).contains(&x)
            && (0..n).contains(&y)
            && ground_open(region, (y * n + x) as usize, supported)
    };
    while x != tx || y != ty {
        let cross_x = if x == tx {
            f64::INFINITY
        } else {
            (f64::from(x + i32::from(sx > 0)) * side - from.x_m) / dx
        };
        let cross_y = if y == ty {
            f64::INFINITY
        } else {
            (f64::from(y + i32::from(sy > 0)) * side - from.y_m) / dy
        };
        if cross_x == cross_y && (!open(x + sx, y) || !open(x, y + sy)) {
            return false;
        }
        if cross_x <= cross_y {
            x += sx;
        }
        if cross_y <= cross_x {
            y += sy;
        }
        if !open(x, y) {
            return false;
        }
    }
    true
}

pub(crate) fn route(
    region: &FineRegion,
    from: WorldPos,
    to: WorldPos,
    supported: &impl Fn(usize) -> bool,
) -> Route {
    if clear(region, from, to, supported) {
        return smallvec![to];
    }
    const RADIUS: i32 = 4;
    const SIDE: usize = (2 * RADIUS + 1) as usize;
    let cell = |x: i32, y: i32| ((y + RADIUS) as usize) * SIDE + (x + RADIUS) as usize;
    let mut parents = [usize::MAX; SIDE * SIDE];
    let root = cell(0, 0);
    parents[root] = root;
    let mut best = root;
    let mut nearest = from.distance_2d_m(to);
    let mut frontier = VecDeque::from([root]);
    let mut reached = false;
    let center = |i: usize| {
        let x = (from.x_m / region.patch_size_m).floor() + (i % SIDE) as f64 - f64::from(RADIUS);
        let y = (from.y_m / region.patch_size_m).floor() + (i / SIDE) as f64 - f64::from(RADIUS);
        WorldPos::new(
            (x + 0.5) * region.patch_size_m,
            (y + 0.5) * region.patch_size_m,
            from.layer,
        )
    };
    let edge = region.patch_size_m * f64::from(region.size);
    while let Some(i) = frontier.pop_front() {
        let at = if i == root { from } else { center(i) };
        if i != root && clear(region, at, to, supported) {
            best = i;
            reached = true;
            break;
        }
        for (dx, dy) in [(0, -1), (-1, 0), (1, 0), (0, 1)] {
            let x = (i % SIDE) as i32 - RADIUS + dx;
            let y = (i / SIDE) as i32 - RADIUS + dy;
            if x.abs() > RADIUS || y.abs() > RADIUS {
                continue;
            }
            let j = cell(x, y);
            if parents[j] != usize::MAX {
                continue;
            }
            let next = center(j);
            if !(1.0..=edge - 1.0).contains(&next.x_m)
                || !(1.0..=edge - 1.0).contains(&next.y_m)
                || !clear(region, at, next, supported)
            {
                continue;
            }
            parents[j] = i;
            frontier.push_back(j);
            let d = next.distance_2d_m(to);
            if d < nearest {
                nearest = d;
                best = j;
            }
        }
    }
    let mut path = Route::new();
    if reached {
        path.push(to);
    }
    while best != root {
        path.push(center(best));
        best = parents[best];
    }
    path.reverse();
    path
}

pub(crate) fn advance(mut from: WorldPos, path: &[WorldPos], mut budget: f64) -> (WorldPos, f64) {
    let mut walked = 0.0;
    for &to in path {
        let distance = from.distance_2d_m(to);
        if distance > budget {
            let f = budget / distance;
            from.x_m += f * (to.x_m - from.x_m);
            from.y_m += f * (to.y_m - from.y_m);
            return (from, walked + budget);
        }
        from = to;
        walked += distance;
        budget -= distance;
    }
    (from, walked)
}

/// Resolve close contacts from a single snapshot so the order of people cannot amplify a push.
pub(crate) fn separate(sim: &mut crate::Simulation) -> bool {
    const SPACE: f64 = 0.7;
    let edge = sim.region.patch_size_m * f64::from(sim.region.size) - 1.0;
    let mut moves = Vec::new();
    for (i, a) in sim.humans.iter().enumerate().filter(|(_, h)| h.alive) {
        let mut dx = 0.0;
        let mut dy = 0.0;
        let neighbors = sim
            .nearby_human_indices(a.pos, SPACE)
            .unwrap_or_else(|| (0..sim.humans.len()).collect());
        for j in neighbors {
            let b = &sim.humans[j];
            if i == j || !b.alive || a.pos.layer != b.pos.layer {
                continue;
            }
            let distance = a.pos.distance_2d_m(b.pos);
            if distance >= SPACE {
                continue;
            }
            let (ux, uy) = if distance > 1e-8 {
                (
                    (a.pos.x_m - b.pos.x_m) / distance,
                    (a.pos.y_m - b.pos.y_m) / distance,
                )
            } else {
                let angle = (a.id.raw() ^ b.id.raw()) as f64 * 2.399963229728653;
                let sign = if a.id < b.id { -1.0 } else { 1.0 };
                (angle.cos() * sign, angle.sin() * sign)
            };
            dx += ux * (SPACE - distance) * 0.5;
            dy += uy * (SPACE - distance) * 0.5;
        }
        let length = dx.hypot(dy);
        if length <= 1e-8 {
            continue;
        }
        let f = (SPACE / length).min(1.0);
        let to = WorldPos::new(
            (a.pos.x_m + dx * f).clamp(1.0, edge),
            (a.pos.y_m + dy * f).clamp(1.0, edge),
            a.pos.layer,
        );
        if clear(&sim.region, a.pos, to, &|_| false) {
            moves.push((i, to));
        }
    }
    let changed = !moves.is_empty();
    for (i, pos) in moves {
        sim.humans[i].pos = pos;
        sim.sync_held_positions(sim.humans[i].id);
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use soc_core::{ClimatePreset, SplitMix64};

    #[test]
    fn a_sound_deck_opens_a_crossing_and_feet_wear_the_traveled_route() {
        use crate::{Simulation, operators};
        use soc_core::{PartId, ScenarioConfig, SeedSpec};
        use soc_matter::{MaterialTable, archetype_sample};
        use soc_objects::{PartGeometry, PhysicalPart};
        let mut s = Simulation::new(ScenarioConfig {
            seed: SeedSpec::Fixed(4),
            fine_grid_size: 16,
            ..Default::default()
        })
        .unwrap();
        let side = s.region.patch_size_m;
        let span = 16.0 * side;
        let pos = WorldPos::new(4.5 * side, 4.5 * side, 0);
        s.humans.truncate(2);
        for h in &mut s.humans {
            h.pos = pos;
        }
        for (i, p) in s.region.patches.iter_mut().enumerate() {
            p.ground.surface_ice_kg = 0.0;
            p.ground.lava_kg = 0.0;
            p.ground.flowing_water_kg = 0.0;
            p.ground.standing_water_kg = if i % 16 == 5 { 2400.0 * p.area_m2 } else { 0.0 };
        }
        assert!(separate(&mut s));
        assert!(s.humans[0].pos.distance_2d_m(s.humans[1].pos) > 0.6);
        s.humans[0].pos = pos;
        let table = MaterialTable::builtin().unwrap();
        let walk = |s: &mut Simulation| {
            operators::walk_heading(s, 0, 0.0, 1.0, 600.0, Some(2.0 * side), span, table)
        };
        walk(&mut s);
        assert!(s.humans[0].pos.x_m < 5.0 * side);
        s.humans[0].pos = pos;
        let beam =
            PartGeometry::from_box_and_edge((side + 1.0) as f32, 1.5, 0.8, 400.0, 200.0, 0.7);
        let deck =
            PhysicalPart::from_matter(PartId(990), archetype_sample(4, 400.0, 293.0), 0.0, beam);
        s.spawn_assembly(deck, WorldPos::new(5.5 * side, pos.y_m, 0), None, None);
        assert!(walk(&mut s) > 1.9 * side);
        assert!(s.humans[0].pos.x_m > 6.0 * side);
        assert!(s.region.patch_at_pos(5.5 * side, pos.y_m).ground.path_wear > 0.0);
    }

    #[test]
    fn detours_respect_energy_distance_and_enclosed_targets() {
        let mut region =
            FineRegion::generate(12, 10.0, ClimatePreset::Mild, 1.0, &mut SplitMix64::new(12));
        for patch in &mut region.patches {
            patch.ground.standing_water_kg = 0.0;
            patch.ground.flowing_water_kg = 0.0;
        }
        let from = WorldPos::new(45.0, 45.0, 0);
        let to = WorldPos::new(75.0, 45.0, 0);
        assert_eq!(route(&region, from, to, &|_| false).as_slice(), &[to]);
        region.patches[4 * 12 + 5].ground.lava_kg = 50.0;
        let path = route(&region, from, to, &|_| false);
        assert!(path.len() > 1);
        let (end, walked) = advance(from, &path, 200.0);
        assert_eq!(end, to);
        assert!(walked > 30.0);
        assert_eq!(advance(from, &path, 7.0).1, 7.0);
        for patch in &mut region.patches {
            patch.ground.lava_kg = 10.0;
        }
        assert!(route(&region, from, to, &|_| false).is_empty());
    }
}
