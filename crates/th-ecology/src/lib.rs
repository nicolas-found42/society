pub mod ecology;
pub mod species;

pub use ecology::{AnimalIndividual, EcologyState, PlantIndividual};
pub use species::{
    AnimalSpecies, AnimalTraits, GermSpecies, PlantSpecies, PlantTraits, SpeciesCatalog,
};
