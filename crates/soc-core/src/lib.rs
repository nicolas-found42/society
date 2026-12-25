pub mod compute;
pub mod hash;
pub mod id;
pub mod ledger;
pub mod math;
pub mod observability;
pub mod rng;
pub mod scenario;
pub mod scheduler;
pub mod soa;
pub mod time;

pub use compute::{
    ComputeBackend, ComputeBackendKind, CpuSimdBackend, GPU_ENTITY_CROSSOVER, GPU_GRID_CROSSOVER, PARALLEL_GRID_CROSSOVER,
    HybridComputeDispatcher, STANDALONE_ANE_EXCLUDED_POLICY, WgpuBackend,
};
pub use hash::{DirtyChunkHasher, merkle_root_from_leaves};
pub use id::{AgentId, AssemblyId, PartId, PatchId, SettlementId, SkinZone};
pub use ledger::{
    DeltaAccumulator, EnergyLedger, Inventory, MATERIAL_SLOTS, MassDrift, MassLedger, NUM_ELEMENTS, ReactionTerm,
    UG_PER_KG, UJ_PER_J, j_to_uj, kg_to_ug, ug_to_kg, uj_to_j,
};
pub use math::{CanonicalHasher, WorldPos, cmp_f32, cmp_f64, is_valid_f32, is_valid_f64};
pub use observability::{EventLevel, EventRecord, EventSink, OpContext, QueryFilter, QueryResult, SinkConfig};
pub use rng::{SeedStreams, SplitMix64, StreamDomain};
pub use scenario::{
    AgeProfile, CURRENT_SCENARIO_SCHEMA_VERSION, ClimatePreset, DropZoneSpec, EcologyDialConfig,
    FoundingBandConfig, HazardConfig, PlanetPhysicsConfig, RunMode, SandboxKitItem, ScenarioConfig,
    ScenarioError, ScenarioPreset, SeedSpec, SexDistribution, SimulationConstants, StartKit,
};
pub use scheduler::{CalendarQueue, EntityKind, LiqssVar, SleepRegistry, WakeKey, WakeReason};
pub use soa::{
    AlignedF32Column, AlignedF64Column, CACHE_LINE_F32_LANES, CACHE_LINE_F64_LANES, CacheLineF32, CacheLineF64,
    FlatSpatialGrid, IslandPartition, SlotArena, SlotHandle, morton_encode_2d,
};
pub use time::{CadenceTier, SECONDS_PER_DAY, SECONDS_PER_HOUR, SECONDS_PER_YEAR, SimTime};
