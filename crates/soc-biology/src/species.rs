use serde::{Deserialize, Serialize};
use soc_core::{CanonicalHasher, SpeciesId, SplitMix64};

/// Heritable plant traits (enables emergent farming & selective cultivation in M2).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PlantTraits {
    pub growth_rate: f32,
    pub yield_kg: f32,
    pub frost_tolerance_k: f32,
    pub seed_retention_0_1: f32,
}

impl PlantTraits {
    pub fn inherit(&self, other: &Self, rng: &mut SplitMix64) -> Self {
        let mut mutate = |a: f32, b: f32, scale: f32| -> f32 {
            let mid = 0.5 * (a + b);
            mid + rng.next_normal_f32() * scale
        };
        Self {
            growth_rate: mutate(self.growth_rate, other.growth_rate, 0.04).clamp(0.1, 3.0),
            yield_kg: mutate(self.yield_kg, other.yield_kg, 0.08).clamp(0.05, 8.0),
            frost_tolerance_k: mutate(self.frost_tolerance_k, other.frost_tolerance_k, 1.5)
                .clamp(245.0, 290.0),
            seed_retention_0_1: mutate(self.seed_retention_0_1, other.seed_retention_0_1, 0.04)
                .clamp(0.05, 0.99),
        }
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_f32(self.growth_rate);
        hasher.write_f32(self.yield_kg);
        hasher.write_f32(self.frost_tolerance_k);
        hasher.write_f32(self.seed_retention_0_1);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlantSpecies {
    pub id: SpeciesId,
    /// Developer-only name; never exposed to villager minds.
    pub dev_name: String,
    /// Raw material ID produced when harvested (e.g. 34 fruit, 33 grain, 26 hardwood, 41 bast fiber, 36 toxic).
    pub harvest_mat_id: u16,
    /// Secondary material ID (e.g. 29 dry tinder / bark).
    pub secondary_mat_id: u16,
    pub base_traits: PlantTraits,
    pub water_need: f32,
}

/// Heritable animal traits (enables emergent taming & pastoralism across generations in M2).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AnimalTraits {
    pub body_mass_kg: f32,
    pub speed_m_s: f32,
    pub aggression_0_1: f32,
    /// High docility allows animals kept near humans to remain calm and breed across generations.
    pub docility_0_1: f32,
    pub fertility_rate: f32,
}

impl AnimalTraits {
    pub fn inherit(&self, other: &Self, rng: &mut SplitMix64) -> Self {
        let mut mutate = |a: f32, b: f32, scale: f32| -> f32 {
            0.5 * (a + b) + rng.next_normal_f32() * scale
        };
        Self {
            body_mass_kg: mutate(self.body_mass_kg, other.body_mass_kg, 0.5).clamp(0.5, 450.0),
            speed_m_s: mutate(self.speed_m_s, other.speed_m_s, 0.25).clamp(0.5, 18.0),
            aggression_0_1: mutate(self.aggression_0_1, other.aggression_0_1, 0.04).clamp(0.0, 1.0),
            docility_0_1: mutate(self.docility_0_1, other.docility_0_1, 0.05).clamp(0.0, 1.0),
            fertility_rate: mutate(self.fertility_rate, other.fertility_rate, 0.03).clamp(0.1, 2.5),
        }
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_f32(self.body_mass_kg);
        hasher.write_f32(self.speed_m_s);
        hasher.write_f32(self.aggression_0_1);
        hasher.write_f32(self.docility_0_1);
        hasher.write_f32(self.fertility_rate);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnimalSpecies {
    pub id: SpeciesId,
    pub dev_name: String,
    pub is_predator: bool,
    pub meat_mat_id: u16,
    pub hide_or_fiber_mat_id: u16,
    pub base_traits: AnimalTraits,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GermSpecies {
    pub id: SpeciesId,
    pub dev_name: String,
    pub transmission: GermTransmission,
    pub virulence_0_1: f32,
    pub thermal_kill_k: f32,
    pub recovery_days: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GermTransmission {
    Waterborne,
    SpoiledFood,
    OpenWound,
    AirborneCrowded,
    RawMeat,
}

/// Complete starting species table (OQ-09): 8 plants, 7 animals, 5 germs.
pub struct SpeciesCatalog {
    pub plants: Vec<PlantSpecies>,
    pub animals: Vec<AnimalSpecies>,
    pub germs: Vec<GermSpecies>,
}

impl SpeciesCatalog {
    /// Cached static reference to the built-in species catalog (zero heap allocation per tick).
    pub fn builtin_ref() -> &'static Self {
        use std::sync::OnceLock;
        static CACHED: OnceLock<SpeciesCatalog> = OnceLock::new();
        CACHED.get_or_init(Self::builtin)
    }

    pub fn builtin() -> Self {
        let plants = vec![
            PlantSpecies {
                id: SpeciesId(1),
                dev_name: "Wild Berry Bush".into(),
                harvest_mat_id: 34, // Edible Fruit
                secondary_mat_id: 29,
                base_traits: PlantTraits { growth_rate: 1.0, yield_kg: 1.4, frost_tolerance_k: 270.0, seed_retention_0_1: 0.35 },
                water_need: 0.35,
            },
            PlantSpecies {
                id: SpeciesId(2),
                dev_name: "Wild Starch Grass".into(),
                harvest_mat_id: 33, // Wild Grain / Starch Seed
                secondary_mat_id: 29,
                base_traits: PlantTraits { growth_rate: 1.15, yield_kg: 1.8, frost_tolerance_k: 266.0, seed_retention_0_1: 0.45 },
                water_need: 0.25,
            },
            PlantSpecies {
                id: SpeciesId(3),
                dev_name: "Oak / Ash Hardwood".into(),
                harvest_mat_id: 26, // Hardwood
                secondary_mat_id: 29, // Dry Tinder
                base_traits: PlantTraits { growth_rate: 0.45, yield_kg: 6.0, frost_tolerance_k: 255.0, seed_retention_0_1: 0.6 },
                water_need: 0.3,
            },
            PlantSpecies {
                id: SpeciesId(4),
                dev_name: "Pine / Cedar Conifer".into(),
                harvest_mat_id: 27, // Softwood
                secondary_mat_id: 46, // Pine Pitch / Rosin
                base_traits: PlantTraits { growth_rate: 0.55, yield_kg: 5.0, frost_tolerance_k: 248.0, seed_retention_0_1: 0.6 },
                water_need: 0.22,
            },
            PlantSpecies {
                id: SpeciesId(5),
                dev_name: "Wild Flax / Bast Reed".into(),
                harvest_mat_id: 41, // Plant Bast Fiber
                secondary_mat_id: 29,
                base_traits: PlantTraits { growth_rate: 1.2, yield_kg: 1.1, frost_tolerance_k: 269.0, seed_retention_0_1: 0.5 },
                water_need: 0.45,
            },
            PlantSpecies {
                id: SpeciesId(6),
                dev_name: "Tannin Medicinal Herb".into(),
                harvest_mat_id: 35, // Medicinal / Tannin Herb
                secondary_mat_id: 29,
                base_traits: PlantTraits { growth_rate: 0.9, yield_kg: 0.6, frost_tolerance_k: 271.0, seed_retention_0_1: 0.4 },
                water_need: 0.35,
            },
            PlantSpecies {
                id: SpeciesId(7),
                dev_name: "Toxic Alkaloid Nightshade".into(),
                harvest_mat_id: 36, // Toxic Alkaloid Plant
                secondary_mat_id: 29,
                base_traits: PlantTraits { growth_rate: 0.95, yield_kg: 0.9, frost_tolerance_k: 270.0, seed_retention_0_1: 0.4 },
                water_need: 0.3,
            },
            PlantSpecies {
                id: SpeciesId(8),
                dev_name: "Wild Bamboo Grove".into(),
                harvest_mat_id: 28, // Bamboo
                secondary_mat_id: 29,
                base_traits: PlantTraits { growth_rate: 1.4, yield_kg: 3.5, frost_tolerance_k: 272.0, seed_retention_0_1: 0.5 },
                water_need: 0.5,
            },
        ];

        let animals = vec![
            AnimalSpecies {
                id: SpeciesId(101),
                dev_name: "Small Burrowing Herbivore".into(),
                is_predator: false,
                meat_mat_id: 31,
                hide_or_fiber_mat_id: 38,
                base_traits: AnimalTraits { body_mass_kg: 3.5, speed_m_s: 6.5, aggression_0_1: 0.05, docility_0_1: 0.35, fertility_rate: 1.5 },
            },
            AnimalSpecies {
                id: SpeciesId(102),
                dev_name: "Medium Woolly Grazer".into(),
                is_predator: false,
                meat_mat_id: 31,
                hide_or_fiber_mat_id: 43, // Wool fleece
                base_traits: AnimalTraits { body_mass_kg: 48.0, speed_m_s: 8.5, aggression_0_1: 0.12, docility_0_1: 0.52, fertility_rate: 0.8 },
            },
            AnimalSpecies {
                id: SpeciesId(103),
                dev_name: "Forest Deer".into(),
                is_predator: false,
                meat_mat_id: 31,
                hide_or_fiber_mat_id: 38, // Raw hide
                base_traits: AnimalTraits { body_mass_kg: 72.0, speed_m_s: 11.0, aggression_0_1: 0.15, docility_0_1: 0.25, fertility_rate: 0.7 },
            },
            AnimalSpecies {
                id: SpeciesId(104),
                dev_name: "Wild Boar".into(),
                is_predator: false,
                meat_mat_id: 31,
                hide_or_fiber_mat_id: 37, // Animal fat / tallow
                base_traits: AnimalTraits { body_mass_kg: 65.0, speed_m_s: 9.0, aggression_0_1: 0.45, docility_0_1: 0.28, fertility_rate: 1.1 },
            },
            AnimalSpecies {
                id: SpeciesId(105),
                dev_name: "Pack Canid Predator".into(),
                is_predator: true,
                meat_mat_id: 31,
                hide_or_fiber_mat_id: 38,
                base_traits: AnimalTraits { body_mass_kg: 38.0, speed_m_s: 12.0, aggression_0_1: 0.68, docility_0_1: 0.30, fertility_rate: 0.75 },
            },
            AnimalSpecies {
                id: SpeciesId(106),
                dev_name: "Apex Bear Predator".into(),
                is_predator: true,
                meat_mat_id: 31,
                hide_or_fiber_mat_id: 38,
                base_traits: AnimalTraits { body_mass_kg: 195.0, speed_m_s: 10.5, aggression_0_1: 0.80, docility_0_1: 0.05, fertility_rate: 0.35 },
            },
            AnimalSpecies {
                id: SpeciesId(107),
                dev_name: "River Fish".into(),
                is_predator: false,
                meat_mat_id: 31,
                hide_or_fiber_mat_id: 37,
                base_traits: AnimalTraits { body_mass_kg: 1.8, speed_m_s: 4.0, aggression_0_1: 0.0, docility_0_1: 0.1, fertility_rate: 2.0 },
            },
        ];

        let germs = vec![
            GermSpecies {
                id: SpeciesId(201),
                dev_name: "Waterborne Enteric".into(),
                transmission: GermTransmission::Waterborne,
                virulence_0_1: 0.42,
                thermal_kill_k: 373.0,
                recovery_days: 6.0,
            },
            GermSpecies {
                id: SpeciesId(202),
                dev_name: "Spoilage Saprophyte".into(),
                transmission: GermTransmission::SpoiledFood,
                virulence_0_1: 0.48,
                thermal_kill_k: 355.0,
                recovery_days: 5.0,
            },
            GermSpecies {
                id: SpeciesId(203),
                dev_name: "Wound Sepsis".into(),
                transmission: GermTransmission::OpenWound,
                virulence_0_1: 0.58,
                thermal_kill_k: 365.0,
                recovery_days: 10.0,
            },
            GermSpecies {
                id: SpeciesId(204),
                dev_name: "Respiratory Pathogen".into(),
                transmission: GermTransmission::AirborneCrowded,
                virulence_0_1: 0.32,
                thermal_kill_k: 340.0,
                recovery_days: 8.0,
            },
            GermSpecies {
                id: SpeciesId(205),
                dev_name: "Raw-Meat Parasite".into(),
                transmission: GermTransmission::RawMeat,
                virulence_0_1: 0.38,
                thermal_kill_k: 345.0,
                recovery_days: 12.0,
            },
        ];

        Self {
            plants,
            animals,
            germs,
        }
    }

    pub fn plant(&self, id: SpeciesId) -> &PlantSpecies {
        self.plants
            .iter()
            .find(|p| p.id == id)
            .unwrap_or(&self.plants[0])
    }

    pub fn animal(&self, id: SpeciesId) -> &AnimalSpecies {
        self.animals
            .iter()
            .find(|a| a.id == id)
            .unwrap_or(&self.animals[0])
    }
}
