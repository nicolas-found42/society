//! Local steering from a snapshot taken before any animal moves this step.
use crate::AnimalIndividual;
use soc_core::WorldPos;
use soc_world::FineRegion;

#[derive(Clone, Copy)]
struct Neighbor {
    id: u64,
    pos: WorldPos,
    alive: bool,
    predator: bool,
    swimming: bool,
    mass_gene: f32,
    heading: (f64, f64),
}

pub(crate) struct Neighbors(Vec<Neighbor>);

impl Neighbors {
    pub fn observe(animals: &[AnimalIndividual], region: &FineRegion) -> Self {
        let mut neighbors: Vec<_> = animals
            .iter()
            .map(|a| {
                let p = &region.patches[region.patch_index_at_pos(a.pos.x_m, a.pos.y_m)];
                Neighbor {
                    id: a.id,
                    pos: a.pos,
                    alive: !a.dead,
                    predator: a.is_predator,
                    swimming: a.genome.aquatic_tolerance_0_1() > 0.65
                        && p.ground.water_depth_m(p.area_m2) > 0.25,
                    mass_gene: a.genome.genes[0],
                    heading: (
                        f64::from(a.heading_rad).cos(),
                        f64::from(a.heading_rad).sin(),
                    ),
                }
            })
            .collect();
        neighbors.sort_unstable_by_key(|a| a.id);
        Self(neighbors)
    }

    /// Preferred displacement. Limited to the animal's travel budget by the caller.
    #[cfg(test)]
    pub fn steer(&self, a: &AnimalIndividual) -> Option<(f64, f64)> {
        self.steer_in_season(a, 0.0)
    }

    pub fn steer_in_season(&self, a: &AnimalIndividual, migration_y_m: f64) -> Option<(f64, f64)> {
        let affinity = f64::from(a.genome.herding_affinity());
        if affinity < 0.25 {
            return None;
        }
        let me = &self.0[self.0.binary_search_by_key(&a.id, |n| n.id).ok()?];
        let mut leader = me;
        let mut count = 0;
        let mut center = (0.0, 0.0);
        let mut alignment = (0.0, 0.0);
        for n in &self.0 {
            if n.id == me.id
                || !n.alive
                || n.predator != me.predator
                || n.swimming != me.swimming
                || (n.mass_gene - me.mass_gene).abs() > 0.22
                || me.pos.distance_2d_m(n.pos) > 60.0 * affinity
            {
                continue;
            }
            count += 1;
            center.0 += n.pos.x_m - me.pos.x_m;
            center.1 += n.pos.y_m - me.pos.y_m;
            alignment.0 += n.heading.0;
            alignment.1 += n.heading.1;
            if n.id < leader.id {
                leader = n;
            }
        }
        if count == 0 {
            return None;
        }
        if me.predator && a.energy_0_1 < 0.90 {
            // Pack mates select quarry relative to their common leader.
            if let Some(prey) = self
                .0
                .iter()
                .filter(|n| n.alive && !n.predator && n.swimming == me.swimming)
                .filter_map(|n| {
                    let d = leader.pos.distance_2d_m(n.pos);
                    (d < 90.0).then_some((d, n))
                })
                .min_by(|(da, na), (db, nb)| da.total_cmp(db).then(na.id.cmp(&nb.id)))
            {
                return Some((prey.1.pos.x_m - me.pos.x_m, prey.1.pos.y_m - me.pos.y_m));
            }
        }
        let count = f64::from(count);
        if me.swimming {
            return Some((center.0 / count, center.1 / count));
        }
        if me.mass_gene < 0.35 {
            return Some((
                (0.35 * center.0 + 8.0 * alignment.0) / count,
                (0.35 * center.1 + 8.0 * alignment.1) / count,
            ));
        }
        if leader.id == me.id && !me.predator && migration_y_m.abs() > 1.0 {
            return Some((0.0, migration_y_m));
        }
        (leader.id != me.id).then_some({
            (
                leader.pos.x_m - me.pos.x_m + 4.0 * leader.heading.0,
                leader.pos.y_m - me.pos.y_m + 4.0 * leader.heading.1,
            )
        })
    }
}
