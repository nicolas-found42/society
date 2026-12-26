pub mod anatomy;
mod bands;
mod collective;
pub mod ecology;
pub mod genome;
pub mod habitat;
pub mod wildlife;

pub use anatomy::{
    ADIPOSE_LIPID_FRAC, ActiveInfection, BONE_MINERAL_FRAC, CirculatoryImmune, EpitopeAntibody,
    GLYCOGEN_FRAC, GarmentMetrics, GutCompartment, HeadSenses, HumanAnatomy, LEAN_PROTEIN_FRAC,
    LimbCompartment, SkinZoneState, TorsoOrgans, evaluate_garment_protection,
};
pub use ecology::{
    AnimalIndividual, EcoFlux, EcologyState, PLANTS_PER_HECTARE, PlantIndividual, plant_capacity,
};
pub use genome::{
    FAUNA_GENES, FAUNA_REFLEX_WEIGHTS, FLORA_GENES, FaunaGenome, FaunaNeuralReflex, FloraGenome,
};
pub use soc_matter::{MicrobeGenome, MicrobePopulation, TransmissionVector};
