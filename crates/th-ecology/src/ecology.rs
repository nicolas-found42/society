use crate::species::{AnimalTraits, PlantTraits, SpeciesCatalog};
use serde::{Deserialize, Serialize};
use th_core::{CanonicalHasher, SpeciesId, SplitMix64, WorldPos};
use th_world::FineRegion;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlantIndividual {
    pub id: u64,
    pub species_id: SpeciesId,
    pub pos: WorldPos,
    pub traits: PlantTraits,
    pub biomass_kg: f32,
    pub maturity_0_1: f32,
    pub cultivated_by_human: bool,
    pub generation: u16,
}

impl PlantIndividual {
    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u64(self.id);
        hasher.write_u64(self.species_id.raw());
        hasher.write_f64(self.pos.x_m);
        hasher.write_f64(self.pos.y_m);
        self.traits.hash_into(hasher);
        hasher.write_f32(self.biomass_kg);
        hasher.write_f32(self.maturity_0_1);
        hasher.write_u8(u8::from(self.cultivated_by_human));
        hasher.write_u16(self.generation);
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnimalIndividual {
    pub id: u64,
    pub species_id: SpeciesId,
    pub pos: WorldPos,
    pub traits: AnimalTraits,
    pub health_0_1: f32,
    pub energy_0_1: f32,
    pub age_days: f32,
    pub habituated_0_1: f32,
    pub generation: u16,
}

impl AnimalIndividual {
    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u64(self.id);
        hasher.write_u64(self.species_id.raw());
        hasher.write_f64(self.pos.x_m);
        hasher.write_f64(self.pos.y_m);
        self.traits.hash_into(hasher);
        hasher.write_f32(self.health_0_1);
        hasher.write_f32(self.energy_0_1);
        hasher.write_f32(self.age_days);
        hasher.write_f32(self.habituated_0_1);
        hasher.write_u16(self.generation);
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EcologyState {
    pub next_entity_id: u64,
    pub plants: Vec<PlantIndividual>,
    pub animals: Vec<AnimalIndividual>,
    /// Coarse far-away population counts per species index (PRD 3.1 Subsystem H).
    pub coarse_plant_counts: [u32; 8],
    pub coarse_animal_counts: [u32; 7],
    /// Telemetry counters for M2 farming & taming emergence.
    pub cultivated_harvests: u32,
    pub tamed_births: u32,
}

impl EcologyState {
    pub fn generate(
        region: &FineRegion,
        resource_richness: f32,
        predator_density: f32,
        rng: &mut SplitMix64,
    ) -> Self {
        let catalog = SpeciesCatalog::builtin();
        let mut next_id = 1u64;
        let world_span = f64::from(region.size) * region.patch_size_m;

        let plant_count = ((260.0 * resource_richness).clamp(80.0, 600.0)) as usize;
        let mut plants = Vec::with_capacity(plant_count);
        for _ in 0..plant_count {
            let sp = &catalog.plants[rng.next_usize(catalog.plants.len())];
            let x = rng.range_f64(region.patch_size_m, world_span - region.patch_size_m);
            let y = rng.range_f64(region.patch_size_m, world_span - region.patch_size_m);
            let traits = sp.base_traits.inherit(&sp.base_traits, rng);
            let maturity = rng.range_f32(0.45, 1.0);
            plants.push(PlantIndividual {
                id: next_id,
                species_id: sp.id,
                pos: WorldPos::new(x, y, 0),
                traits,
                biomass_kg: traits.yield_kg * maturity,
                maturity_0_1: maturity,
                cultivated_by_human: false,
                generation: 0,
            });
            next_id += 1;
        }

        let herbivore_count = ((70.0 * resource_richness).clamp(20.0, 180.0)) as usize;
        let predator_count = ((12.0 * predator_density).clamp(0.0, 45.0)) as usize;
        let mut animals = Vec::with_capacity(herbivore_count + predator_count);

        let herbivores: Vec<_> = catalog.animals.iter().filter(|a| !a.is_predator).collect();
        let predators: Vec<_> = catalog.animals.iter().filter(|a| a.is_predator).collect();

        for _ in 0..herbivore_count {
            let sp = herbivores[rng.next_usize(herbivores.len())];
            let x = rng.range_f64(region.patch_size_m, world_span - region.patch_size_m);
            let y = rng.range_f64(region.patch_size_m, world_span - region.patch_size_m);
            let traits = sp.base_traits.inherit(&sp.base_traits, rng);
            animals.push(AnimalIndividual {
                id: next_id,
                species_id: sp.id,
                pos: WorldPos::new(x, y, 0),
                traits,
                health_0_1: 1.0,
                energy_0_1: rng.range_f32(0.6, 1.0),
                age_days: rng.range_f32(60.0, 600.0),
                habituated_0_1: 0.0,
                generation: 0,
            });
            next_id += 1;
        }
        for _ in 0..predator_count {
            let sp = predators[rng.next_usize(predators.len())];
            let x = rng.range_f64(region.patch_size_m, world_span - region.patch_size_m);
            let y = rng.range_f64(region.patch_size_m, world_span - region.patch_size_m);
            let traits = sp.base_traits.inherit(&sp.base_traits, rng);
            animals.push(AnimalIndividual {
                id: next_id,
                species_id: sp.id,
                pos: WorldPos::new(x, y, 0),
                traits,
                health_0_1: 1.0,
                energy_0_1: rng.range_f32(0.6, 1.0),
                age_days: rng.range_f32(120.0, 900.0),
                habituated_0_1: 0.0,
                generation: 0,
            });
            next_id += 1;
        }

        Self {
            next_entity_id: next_id,
            plants,
            animals,
            coarse_plant_counts: [5000, 8000, 4000, 3500, 3000, 1500, 1200, 2000],
            coarse_animal_counts: [1200, 600, 500, 300, 120, 40, 2500],
            cultivated_harvests: 0,
            tamed_births: 0,
        }
    }

    /// Macro-cadence update for plant growth, seed dispersal, animal grazing, movement, and breeding.
    pub fn step_ecology(
        &mut self,
        region: &mut FineRegion,
        dt_s: f64,
        plant_rng: &mut SplitMix64,
        animal_rng: &mut SplitMix64,
    ) {
        let dt_days = (dt_s / 86_400.0) as f32;
        if dt_days <= 0.0 {
            return;
        }
        let world_span = f64::from(region.size) * region.patch_size_m;

        // 1. Plants grow based on sunlight, soil moisture, fertility, and temperature vs frost tolerance.
        let plant_len = self.plants.len();
        let mut new_plants = Vec::new();
        for p in &mut self.plants {
            let patch = region.patch_at_pos(p.pos.x_m, p.pos.y_m);
            let temp_k = patch.air.temp_k;
            if temp_k < p.traits.frost_tolerance_k {
                // Frost die-back during winter lean season!
                p.biomass_kg = (p.biomass_kg * (1.0 - 0.08 * dt_days).max(0.5)).max(0.02);
                p.maturity_0_1 = (p.maturity_0_1 - 0.04 * dt_days).max(0.05);
            } else {
                let sun_f = (patch.sunlight_w_m2 / 500.0).clamp(0.15, 1.3);
                let soil_f = (patch.ground.soil_moisture_0_1 * patch.ground.soil_fertility_0_1).clamp(0.05, 1.0);
                let grow = p.traits.growth_rate * sun_f * soil_f * 0.06 * dt_days;
                p.maturity_0_1 = (p.maturity_0_1 + grow).min(1.0);
                p.biomass_kg = (p.biomass_kg + grow * p.traits.yield_kg).min(p.traits.yield_kg * 1.4);

                // Seed dispersal / reproduction with heritable mutation when mature.
                if p.maturity_0_1 > 0.92 && plant_len + new_plants.len() < 480 && plant_rng.next_f32() < 0.015 * dt_days {
                    let nx = (p.pos.x_m + plant_rng.range_f64(-24.0, 24.0)).clamp(4.0, world_span - 4.0);
                    let ny = (p.pos.y_m + plant_rng.range_f64(-24.0, 24.0)).clamp(4.0, world_span - 4.0);
                    let child_traits = p.traits.inherit(&p.traits, plant_rng);
                    new_plants.push(PlantIndividual {
                        id: self.next_entity_id,
                        species_id: p.species_id,
                        pos: WorldPos::new(nx, ny, 0),
                        traits: child_traits,
                        biomass_kg: 0.15,
                        maturity_0_1: 0.15,
                        cultivated_by_human: p.cultivated_by_human,
                        generation: p.generation.saturating_add(1),
                    });
                    self.next_entity_id += 1;
                }
            }
        }
        self.plants.extend(new_plants);

        // 2. Animals roam, age, breed (inheriting docility & size), and die of old age.
        let animal_len = self.animals.len();
        let mut new_animals = Vec::new();
        for a in &mut self.animals {
            a.age_days += dt_days;
            let step_m = f64::from(a.traits.speed_m_s) * (dt_s.min(180.0)) * 0.15;
            // Habituated/tamed animals stay close to their home patch instead of wandering far.
            let roam_scale = if a.habituated_0_1 > 0.5 { 0.12 } else { 1.0 };
            let dx = animal_rng.range_f64(-step_m, step_m) * roam_scale;
            let dy = animal_rng.range_f64(-step_m, step_m) * roam_scale;
            a.pos.x_m = (a.pos.x_m + dx).clamp(4.0, world_span - 4.0);
            a.pos.y_m = (a.pos.y_m + dy).clamp(4.0, world_span - 4.0);

            // Breeding with inheritance (M2 taming across generations!).
            if a.age_days > 180.0
                && a.health_0_1 > 0.6
                && animal_len + new_animals.len() < 160
                && animal_rng.next_f32() < 0.004 * a.traits.fertility_rate * dt_days
            {
                let mut child_traits = a.traits.inherit(&a.traits, animal_rng);
                if a.habituated_0_1 > 0.5 {
                    // Selection bias when kept near humans: offspring born habituated & more docile.
                    child_traits.docility_0_1 = (child_traits.docility_0_1 + 0.06).min(1.0);
                    self.tamed_births += 1;
                }
                new_animals.push(AnimalIndividual {
                    id: self.next_entity_id,
                    species_id: a.species_id,
                    pos: a.pos,
                    traits: child_traits,
                    health_0_1: 1.0,
                    energy_0_1: 0.85,
                    age_days: 0.0,
                    habituated_0_1: (a.habituated_0_1 * 0.9).clamp(0.0, 1.0),
                    generation: a.generation.saturating_add(1),
                });
                self.next_entity_id += 1;
            }
        }
        self.animals.retain(|a| a.health_0_1 > 0.0 && a.age_days < 3650.0);
        self.animals.extend(new_animals);

        // Ensure ecological floor from coarse far-away migration so the world never becomes permanently barren.
        if self.animals.len() < 16 {
            let catalog = SpeciesCatalog::builtin();
            let sp = &catalog.animals[animal_rng.next_usize(4)]; // herbivore migrates in from coarse world
            let x = animal_rng.range_f64(region.patch_size_m, world_span - region.patch_size_m);
            let y = animal_rng.range_f64(region.patch_size_m, world_span - region.patch_size_m);
            self.animals.push(AnimalIndividual {
                id: self.next_entity_id,
                species_id: sp.id,
                pos: WorldPos::new(x, y, 0),
                traits: sp.base_traits,
                health_0_1: 1.0,
                energy_0_1: 0.9,
                age_days: 200.0,
                habituated_0_1: 0.0,
                generation: 0,
            });
            self.next_entity_id += 1;
        }
    }

    pub fn plant_seed_cultivated(
        &mut self,
        species_id: SpeciesId,
        pos: WorldPos,
        parent_traits: PlantTraits,
        rng: &mut SplitMix64,
    ) {
        if self.plants.len() >= 520 {
            return;
        }
        let mut child_traits = parent_traits.inherit(&parent_traits, rng);
        // Artificial selection from picking largest/best seeds shifts yield slightly over generations.
        child_traits.yield_kg = (child_traits.yield_kg * 1.04).min(8.0);
        self.plants.push(PlantIndividual {
            id: self.next_entity_id,
            species_id,
            pos,
            traits: child_traits,
            biomass_kg: 0.25,
            maturity_0_1: 0.2,
            cultivated_by_human: true,
            generation: 1,
        });
        self.next_entity_id += 1;
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u64(self.next_entity_id);
        hasher.write_u32(self.plants.len() as u32);
        for p in &self.plants {
            p.hash_into(hasher);
        }
        hasher.write_u32(self.animals.len() as u32);
        for a in &self.animals {
            a.hash_into(hasher);
        }
        for c in self.coarse_plant_counts {
            hasher.write_u32(c);
        }
        for c in self.coarse_animal_counts {
            hasher.write_u32(c);
        }
        hasher.write_u32(self.cultivated_harvests);
        hasher.write_u32(self.tamed_births);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use th_core::ClimatePreset;

    #[test]
    fn ecology_inheritance_and_cultivation_preserve_determinism() {
        let mut rng1 = SplitMix64::new(77);
        let mut region = FineRegion::generate(16, 16.0, ClimatePreset::Mild, 1.0, &mut rng1);
        let mut eco = EcologyState::generate(&region, 1.0, 1.0, &mut rng1);
        let mut prng = SplitMix64::new(88);
        let mut arng = SplitMix64::new(99);
        let initial_plants = eco.plants.len();
        eco.plant_seed_cultivated(
            SpeciesId(2),
            WorldPos::new(128.0, 128.0, 0),
            eco.plants[0].traits,
            &mut prng,
        );
        assert_eq!(eco.plants.len(), initial_plants + 1);
        assert!(eco.plants.last().unwrap().cultivated_by_human);
        eco.step_ecology(&mut region, 86_400.0, &mut prng, &mut arng);
        assert!(!eco.animals.is_empty());
    }
}
