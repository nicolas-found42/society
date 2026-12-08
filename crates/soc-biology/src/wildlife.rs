//! Local hunting disturbance and observer counts of the living wild stock.
use crate::AnimalIndividual;
use serde::{Deserialize, Serialize};
use soc_core::{CanonicalHasher, WorldPos};
use soc_world::FineRegion;
use std::collections::BTreeMap;

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct HuntingPressure(BTreeMap<(u16, u16), f32>);

impl HuntingPressure {
    fn cell(pos: WorldPos, region: &FineRegion) -> (u16, u16) {
        let side = region.patch_size_m * 4.0;
        ((pos.x_m / side) as u16, (pos.y_m / side) as u16)
    }

    pub fn disturb(&mut self, pos: WorldPos, region: &FineRegion, amount: f32) {
        let entry = self.0.entry(Self::cell(pos, region)).or_default();
        *entry = (*entry + amount).clamp(0.0, 1.0);
    }

    pub fn respond(
        &mut self,
        animals: &mut [AnimalIndividual],
        region: &FineRegion,
        people: impl Iterator<Item = WorldPos>,
        days: f64,
        habitat: &crate::habitat::FaunaHabitat,
    ) {
        if self.0.is_empty() {
            return;
        }
        let people: Vec<_> = people.collect();
        let edge = f64::from(region.size) * region.patch_size_m - 4.0;
        for a in animals.iter_mut().filter(|a| !a.dead && !a.is_predator) {
            let Some(pressure) = self.0.get(&Self::cell(a.pos, region)) else {
                continue;
            };
            let range =
                (8.0 + 42.0 * f64::from(*pressure)) * f64::from(a.reflex.human_fear_drive());
            let threat = people
                .iter()
                .map(|p| (p, p.distance_2d_m(a.pos)))
                .filter(|(_, d)| *d < range)
                .min_by(|(_, a), (_, b)| a.total_cmp(b));
            if let Some((p, distance)) = threat {
                let heading = if distance < 1e-6 {
                    f64::from(a.heading_rad)
                } else {
                    (a.pos.y_m - p.y_m).atan2(a.pos.x_m - p.x_m)
                };
                let travel =
                    (range - distance).min(f64::from(a.genome.speed_m_s()) * days * 86_400.0);
                let previous = a.pos;
                a.pos.x_m = (a.pos.x_m + travel * heading.cos()).clamp(4.0, edge);
                a.pos.y_m = (a.pos.y_m + travel * heading.sin()).clamp(4.0, edge);
                habitat.constrain(previous, &mut a.pos);
                a.heading_rad = heading as f32;
            }
        }
        self.0.retain(|_, pressure| {
            *pressure -= (days / 24.0) as f32;
            *pressure > 0.0
        });
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        h.write_u32(self.0.len() as u32);
        for (&(x, y), &pressure) in &self.0 {
            h.write_u16(x);
            h.write_u16(y);
            h.write_f32(pressure);
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WildlifeCensus {
    pub large_grazers: u32,
    pub small_game: u32,
    pub predators: u32,
    pub carcasses: u32,
}

impl WildlifeCensus {
    pub fn count(animals: &[AnimalIndividual]) -> Self {
        let mut census = Self::default();
        for a in animals {
            if a.dead {
                census.carcasses += 1;
            } else if a.is_predator {
                census.predators += 1;
            } else if a.genome.adult_mass_kg() < 25.0 {
                census.small_game += 1;
            } else {
                census.large_grazers += 1;
            }
        }
        census
    }
}
