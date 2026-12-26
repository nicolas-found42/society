pub mod body;
pub mod civic;
pub mod engine;
mod households;
pub mod human;
pub mod invariants;
mod navigation;
pub mod operators;
pub mod physics_lab;
pub mod save;
pub mod settlement;
pub mod telemetry;
pub mod touch;
pub mod watercraft;

pub use engine::{CapabilityRecords, MAX_THREADS, RunOutcome, Simulation, StepResult, default_threads};
pub use human::{DeathCause, HumanAgent, HumanSex, InheritedTraits};
pub use invariants::{InvariantKind, InvariantViolation};
pub use save::{SAVE_SCHEMA_VERSION, SaveFile, SaveHeader};
pub use settlement::SummarizedSettlement;
pub use telemetry::{
    CausalEvent, FlightEvent, FlightRecorder, StallDetector, StallSignature, WorldEnvelopeSample,
};
