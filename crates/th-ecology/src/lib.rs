pub mod ecology;
pub mod species;

pub use ecology::{AnimalIndividual, EcoFlux, EcologyState, PLANTS_PER_HECTARE, PlantIndividual, plant_capacity};
pub use species::{
    AnimalSpecies, AnimalTraits, GermSpecies, PlantSpecies, PlantTraits, SpeciesCatalog,
};
