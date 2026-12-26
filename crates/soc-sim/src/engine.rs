//! The master tick (PRD 5.1) on conserving physics.
//!
//! Every kilogram lives in exactly one store (patch pools, plants, animals, object parts, human
//! bodies) and every joule in a heat, latent or chemical store. Stages move matter and energy
//! between stores; reactions and boundary fluxes are booked in the [`MassLedger`] and
//! [`EnergyLedger`], and INV-01/INV-02 compare a fresh inventory against them.

use crate::body;
use crate::human::{DeathCause, HumanAgent, HumanSex, InheritedTraits, TISSUE};
use crate::invariants::{InvariantKind, InvariantViolation};
use crate::operators::{MotorContext, execute_motor_primitive};
use crate::settlement::SummarizedSettlement;
use crate::telemetry::{CausalEvent, FlightEvent, FlightRecorder, StallDetector, StallSignature, WorldEnvelopeSample};
use crate::touch;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::json;
use smallvec::SmallVec;
use soc_core::observability::{EventLevel, OpContext, events, record_event, record_state_transition};
use soc_core::{
    AgeProfile, AgentId, AssemblyId, CadenceTier, CanonicalHasher, ComputeBackendKind, DirtyChunkHasher,
    DropZoneSpec, EnergyLedger, FlatSpatialGrid, HybridComputeDispatcher, Inventory, IslandPartition, MassLedger,
    PartId, SandboxKitItem, ScenarioConfig, SeedStreams, SexDistribution, SimTime, SkinZone, SleepRegistry,
    SplitMix64, StartKit, StreamDomain, WorldPos, merkle_root_from_leaves,
};
use soc_biology::{EcologyState, evaluate_garment_protection};
use soc_matter::{MaterialMix, MaterialTable, MicrobeGenome, MicrobePopulation, TransmissionVector, chem};
use soc_mind::{
    Bearing, Interoception, MotorAction, ObsVec, PerceptualField, cpc_mutual_intelligibility,
};
use soc_objects::{
    AssemblyInstance, PartGeometry, PhysicalPart, evaluate_cavity, has_electrical_activity,
    solve_mna_island, step_assembly_ports,
};
use soc_world::{
    CoarsePlanet, FineRegion, ReactionTerms, SkyState, compute_sky_with_planet, pair_exchange_j, step_part_fire,
    step_reduction, update_part_condition,
};

/// Mass tolerance for INV-01 (kg, PRD 4.2).
pub const MASS_TOLERANCE_KG: f64 = 1e-4;
/// Environment (air, weather, water) runs on 12-hour diurnal synoptic cadence (day/night thermal
/// & weather cycle, exact `MaCE` hydrology and atmospheric conservation).
const ENV_INTERVAL_S: f64 = 43_200.0;
/// Longest single fire/condition sub-step for hot or burning objects (s); pair_exchange_j is closed-form stable.
const HOT_SUBSTEP_S: f64 = 600.0;
/// How stale a cold quiescent object's condition may get before it catches up analytically (s).
const WEATHER_INTERVAL_S: f64 = 4.0 * 86_400.0;
/// Macro ecology cadence (plants & animals evolve on daily timescales with exact conservation).
const MACRO_ECOLOGY_INTERVAL_S: f64 = 86_400.0;
/// Full-world inventory cross-check interval (s). Exact `i128` delta conservation runs EVERY step.
const FULL_CONSERVATION_INTERVAL_S: f64 = 3.0 * 86_400.0;
/// Number of logical patch stripes in the incremental dirty-chunk Merkle BLAKE3 state hash.
const HASH_PATCH_CHUNKS: usize = 16;
/// Total logical chunks in `DirtyChunkHasher`:
/// 0=globals/ledgers, 1..=16=patch stripes, 17=ecology, 18=assemblies, 19=humans+settlements.
const HASH_TOTAL_CHUNKS: usize = 20;
/// Entries per task when a whole-world check is split across threads. Subtotals are added in task
/// order, so the check gives the same answer for any thread count.
const CHECK_CHUNK: usize = 256;
/// Most workers one world uses. The parallel passes inside a step are short: on worlds from 32x32 to
/// 256x256 more than four gained at most 4%, and twelve ran a five-year colony slower than one.
pub const MAX_THREADS: usize = 4;

/// Workers for one world when nobody chose: one per core, up to [`MAX_THREADS`].
pub fn default_threads() -> usize {
    std::thread::available_parallelism().map_or(1, usize::from).min(MAX_THREADS)
}

/// One shared rayon pool per thread count (building a pool per step would dominate the cost).
fn thread_pool(threads: usize) -> Option<std::sync::Arc<rayon::ThreadPool>> {
    use std::sync::{Arc, Mutex, OnceLock};
    static POOLS: OnceLock<Mutex<std::collections::BTreeMap<usize, Arc<rayon::ThreadPool>>>> = OnceLock::new();
    let pools = POOLS.get_or_init(|| Mutex::new(std::collections::BTreeMap::new()));
    let mut guard = pools.lock().ok()?;
    if let Some(p) = guard.get(&threads) {
        return Some(Arc::clone(p));
    }
    let p = Arc::new(rayon::ThreadPoolBuilder::new().num_threads(threads).build().ok()?);
    guard.insert(threads, Arc::clone(&p));
    Some(p)
}

/// Longest single action (one plan step) before the person decides again (s).
pub const ACTION_SLOT_S: f64 = 600.0;
/// How far away a person can watch someone else's hands at work (m).
/// A part hotter than this is "hot" and forces finer steps.
pub const HOT_K: f32 = 400.0;
/// Reach of a person's hands (m).
pub const REACH_M: f64 = 2.0;
/// Distance at which objects touch and exchange heat (m).
const CONTACT_M: f64 = 0.8;
/// The low-productivity part of the seasonal cycle.
const LEAN_SEASON_THRESHOLD: f32 = -0.45;

/// Tracks emergent physical firsts and capability envelopes (measurements only, never unlocks).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CapabilityRecords {
    pub first_sustained_fire_day: Option<f64>,
    pub first_cutting_edge_day: Option<f64>,
    pub first_enclosed_shelter_day: Option<f64>,
    pub first_winter_stored_food_day: Option<f64>,
    pub first_second_gen_adult_day: Option<f64>,
    pub first_fired_vessel_day: Option<f64>,
    pub first_copper_melt_day: Option<f64>,
    pub first_iron_melt_day: Option<f64>,
    pub first_recorded_rule_outlived_author: bool,
    pub first_non_muscle_power_day: Option<f64>,
    pub first_voltage_day: Option<f64>,
    pub first_switching_day: Option<f64>,
    pub first_signal_link_day: Option<f64>,

    pub max_controlled_temp_k: f32,
    pub min_controlled_temp_k: f32,
    pub max_quench_rate_k_s: f32,
    pub min_controlled_cool_k_s: f32,
    pub max_delta_rx_harnessed: f32,
    pub min_edge_radius_um: f32,
    pub min_feature_tolerance_um: f32,
    pub max_mechanical_power_w: f32,
    pub max_controlled_voltage_v: f32,
    pub max_controlled_current_a: f32,
    pub max_switching_freq_hz: f64,
    pub max_signal_range_m: f32,
    pub max_channel_bitrate_bps: f64,
    pub max_controlled_photon_ev: f32,
    pub unique_mix_hashes: Vec<u64>,
    pub rules_lost_to_death_window: u32,
    pub handled_em_matter: bool,
    pub survived_lean_season_with_store: bool,
}

impl CapabilityRecords {
    pub fn initial() -> Self {
        Self {
            max_controlled_temp_k: 293.0,
            min_controlled_temp_k: 293.0,
            min_controlled_cool_k_s: 1.0,
            min_edge_radius_um: 5000.0,
            min_feature_tolerance_um: 5000.0,
            ..Default::default()
        }
    }

    pub fn record_mix_hash(&mut self, h: u64) {
        if !self.unique_mix_hashes.contains(&h) && self.unique_mix_hashes.len() < 4096 {
            self.unique_mix_hashes.push(h);
        }
    }

    pub fn record_edge(&mut self, edge_um: f32) {
        self.min_edge_radius_um = self.min_edge_radius_um.min(edge_um);
    }

    pub fn record_temp(&mut self, temp_k: f32) {
        self.max_controlled_temp_k = self.max_controlled_temp_k.max(temp_k);
        self.min_controlled_temp_k = self.min_controlled_temp_k.min(temp_k);
    }

    pub fn v1_all_five_reached(&self) -> bool {
        self.first_sustained_fire_day.is_some()
            && self.first_cutting_edge_day.is_some()
            && self.first_enclosed_shelter_day.is_some()
            && self.first_winter_stored_food_day.is_some()
            && self.first_second_gen_adult_day.is_some()
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        for d in [
            self.first_sustained_fire_day,
            self.first_cutting_edge_day,
            self.first_enclosed_shelter_day,
            self.first_winter_stored_food_day,
            self.first_second_gen_adult_day,
            self.first_fired_vessel_day,
            self.first_copper_melt_day,
            self.first_iron_melt_day,
            self.first_non_muscle_power_day,
            self.first_voltage_day,
            self.first_switching_day,
            self.first_signal_link_day,
        ] {
            hasher.write_f64(d.unwrap_or(-1.0));
        }
        hasher.write_f32(self.max_controlled_temp_k);
        hasher.write_f32(self.min_controlled_temp_k);
        hasher.write_f32(self.max_quench_rate_k_s);
        hasher.write_f32(self.min_controlled_cool_k_s);
        hasher.write_f32(self.max_delta_rx_harnessed);
        hasher.write_f32(self.min_edge_radius_um);
        hasher.write_f32(self.min_feature_tolerance_um);
        hasher.write_f32(self.max_mechanical_power_w);
        hasher.write_f32(self.max_controlled_voltage_v);
        hasher.write_f32(self.max_controlled_current_a);
        hasher.write_f64(self.max_switching_freq_hz);
        hasher.write_f32(self.max_signal_range_m);
        hasher.write_f64(self.max_channel_bitrate_bps);
        hasher.write_f32(self.max_controlled_photon_ev);
        hasher.write_u32(self.unique_mix_hashes.len() as u32);
        for &mix in &self.unique_mix_hashes {
            hasher.write_u64(mix);
        }
        hasher.write_u32(self.rules_lost_to_death_window);
        hasher.write_u8(u8::from(self.first_recorded_rule_outlived_author));
        hasher.write_u8(u8::from(self.handled_em_matter));
        hasher.write_u8(u8::from(self.survived_lean_season_with_store));
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunOutcome {
    Completed,
    Extinction,
    Stalled(StallSignature),
    InvariantFailed(InvariantKind),
}

#[derive(Debug, Clone)]
pub struct StepResult {
    pub dt_s: f64,
    pub tier: CadenceTier,
    pub sampled: bool,
    pub violation: Option<InvariantViolation>,
}

/// Zero-`BTreeSet`, dense flat object & spatial index used on hot ticks.
#[derive(Debug, Clone, Default)]
struct ActionObjects {
    /// Dense array indexed by `agent_id.raw()` storing sorted held `AssemblyId`s inline.
    held_by_agent: Vec<SmallVec<[AssemblyId; 8]>>,
    /// Per-patch sorted LOOSE (`holder.is_none()`) `AssemblyId` bins using inline `SmallVec`.
    loose_by_patch: Vec<SmallVec<[AssemblyId; 4]>>,
    /// Dense O(1) map `assembly_id.raw() -> index in Simulation::assemblies` (`u32::MAX` = absent).
    id_to_idx: Vec<u32>,
    /// Number of tombstoned empty assemblies awaiting single-pass batch compaction.
    tombstones: usize,
    /// Flat candidate list of assemblies modified and pending empty-part pruning (zero `BTreeSet`).
    prune: Vec<AssemblyId>,
    pruned_environment: bool,
    /// Morton Z-order flat uniform spatial grid of living humans (eliminates all `O(N^2)` human loops).
    human_grid: FlatSpatialGrid,
    /// Positions at the last human grid rebuild, in agent index order.
    indexed_humans: Vec<(u32, f64, f64)>,
    /// Reusable connected-component thermal/contact island partition.
    island_partition: IslandPartition,
}

impl ActionObjects {
    fn new(
        region: &FineRegion,
        assemblies: &[AssemblyInstance],
        humans: &[HumanAgent],
        max_agent_id: u64,
        next_assembly_id: u64,
    ) -> Self {
        let max_asm = assemblies
            .iter()
            .map(|a| a.instance_id.raw())
            .max()
            .unwrap_or(0)
            .max(next_assembly_id) as usize
            + 1;
        let mut objects = Self {
            held_by_agent: vec![SmallVec::new(); (max_agent_id as usize) + 1],
            loose_by_patch: vec![SmallVec::new(); region.patches.len()],
            id_to_idx: vec![u32::MAX; max_asm],
            tombstones: 0,
            prune: Vec::new(),
            pruned_environment: false,
            human_grid: FlatSpatialGrid::new(region.size, region.patch_size_m),
            indexed_humans: Vec::new(),
            island_partition: IslandPartition::default(),
        };
        for (i, a) in assemblies.iter().enumerate() {
            objects.set_id_index(a.instance_id, i as u32);
            if let Some(holder) = a.holder {
                objects.add_held(holder, a.instance_id);
            } else if a.worn_by.is_none() {
                let patch = region.patch_index_at_pos(a.pos.x_m, a.pos.y_m);
                objects.loose_by_patch[patch].push(a.instance_id);
            }
        }
        objects.rebuild_human_grid(region, humans);
        objects
    }

    #[inline]
    fn set_id_index(&mut self, id: AssemblyId, idx: u32) {
        let raw = id.raw() as usize;
        if raw >= self.id_to_idx.len() {
            self.id_to_idx.resize((raw + 64).max(self.id_to_idx.len() * 2), u32::MAX);
        }
        self.id_to_idx[raw] = idx;
    }

    #[inline]
    fn get_id_index(&self, id: AssemblyId) -> Option<usize> {
        let raw = id.raw() as usize;
        self.id_to_idx
            .get(raw)
            .copied()
            .filter(|&v| v != u32::MAX)
            .map(|v| v as usize)
    }

    #[inline]
    fn insert_loose(&mut self, patch: usize, id: AssemblyId) {
        let bin = &mut self.loose_by_patch[patch];
        let pos = bin.partition_point(|&x| x < id);
        if pos == bin.len() || bin[pos] != id {
            bin.insert(pos, id);
        }
    }

    #[inline]
    fn remove_loose(&mut self, patch: usize, id: AssemblyId) {
        let bin = &mut self.loose_by_patch[patch];
        if let Ok(pos) = bin.binary_search(&id) {
            bin.remove(pos);
        }
    }

    #[inline]
    fn ensure_agent_slot(&mut self, agent: AgentId) {
        let idx = agent.raw() as usize;
        if idx >= self.held_by_agent.len() {
            self.held_by_agent.resize(idx + 1, SmallVec::new());
        }
    }

    #[inline]
    fn add_held(&mut self, agent: AgentId, id: AssemblyId) {
        self.ensure_agent_slot(agent);
        let list = &mut self.held_by_agent[agent.raw() as usize];
        let pos = list.partition_point(|&x| x < id);
        if pos == list.len() || list[pos] != id {
            list.insert(pos, id);
        }
    }

    #[inline]
    fn remove_held(&mut self, agent: AgentId, id: AssemblyId) {
        let idx = agent.raw() as usize;
        if let Some(list) = self.held_by_agent.get_mut(idx)
            && let Ok(pos) = list.binary_search(&id)
        {
            list.remove(pos);
        }
    }

    // Infants can ride with their mothers and age into eligibility after the
    // grid was built. Narrow queries require current positions for all eligible peers.
    fn peer_positions_current(&self, peers: &[Peer]) -> bool {
        self.indexed_humans.iter().all(|&(i, x, y)| {
            let (_, pos, eligible, _) = peers[i as usize];
            !eligible || (pos.x_m == x && pos.y_m == y)
        })
    }

    fn rebuild_human_grid(&mut self, region: &FineRegion, humans: &[HumanAgent]) {
        self.indexed_humans.clear();
        for (i, h) in humans.iter().enumerate() {
            if h.alive {
                self.indexed_humans.push((i as u32, h.pos.x_m, h.pos.y_m));
            }
        }
        self.human_grid
            .rebuild(region.size, region.patch_size_m, &self.indexed_humans);
    }
}

/// Only Stage 3 consumes this cache. Plants cannot grow, move, or change material
/// until after the last waking human has eaten.
enum ForageSearch {
    Grid,
    WatchForDepletion,
    Remaining(Vec<usize>),
}

impl ForageSearch {
    fn nearest(&mut self, ecology: &EcologyState, table: &MaterialTable, pos: WorldPos, radius: f64) -> Option<usize> {
        const MIN_HARVEST_KG: f64 = 0.05;
        const MAX_REMAINING: usize = 128;
        if let Self::Remaining(items) = self {
            let mut best: Option<(usize, f64, u64)> = None;
            items.retain(|&i| {
                let plant = &ecology.plants[i];
                if plant.harvest_kg <= MIN_HARVEST_KG {
                    return false;
                }
                let dx = plant.pos.x_m - pos.x_m;
                let dy = plant.pos.y_m - pos.y_m;
                let d2 = dx * dx + dy * dy;
                if d2 <= radius * radius
                    && best.is_none_or(|(_, bd2, id)| d2 < bd2 || (d2 == bd2 && plant.id < id))
                {
                    best = Some((i, d2, plant.id));
                }
                true
            });
            return best.map(|(i, _, _)| i);
        }

        let edible = |p: &soc_biology::PlantIndividual| {
            if p.harvest_kg <= MIN_HARVEST_KG {
                return false;
            }
            let props = &table.get(p.harvest_mat_id).props;
            props.bio_utility > 0.1 && body::chewable(props)
        };
        let target = ecology.nearest_plant_matching(pos.x_m, pos.y_m, radius.min(64.0), edible)
            .or_else(|| ecology.nearest_plant_matching(pos.x_m, pos.y_m, radius, edible));
        // A local miss does not imply global exhaustion. Check once per mass wake
        // and keep the spatial grid on rich maps instead of scanning a large list.
        if target.is_none() && matches!(self, Self::WatchForDepletion) {
            let items: Vec<_> = ecology.plants.iter().enumerate()
                .filter_map(|(i, p)| edible(p).then_some(i))
                .take(MAX_REMAINING + 1)
                .collect();
            *self = if items.len() <= MAX_REMAINING { Self::Remaining(items) } else { Self::Grid };
        }
        target.map(|(i, _)| i)
    }
}

/// A person as others perceive them: `(id, position, living and past infancy, visible distress 0..1)`.
type Peer = (AgentId, WorldPos, bool, f32);

/// Distance within which another person's distress is felt (m).
const DISTRESS_RADIUS_M: f64 = 8.0;
/// How much nearer a household member seems than anyone else at the same distance.
const HOUSEHOLD_PEER_WEIGHT: f64 = 0.4;

/// The company `h` turns to within `sight_m`, and the strongest distress felt from people close by.
/// The nearest person is chosen, with household members counted as nearer than they are; ties go to
/// the first in grid order. `narrow` allows a short search first and needs current grid positions.
fn perceive_peers(
    grid: Option<&FlatSpatialGrid>,
    peers: &[Peer],
    h: &HumanAgent,
    sight_m: f64,
    narrow: bool,
) -> (Option<WorldPos>, f32) {
    let look = |nearby: &mut dyn Iterator<Item = Peer>| {
        let mut distress = 0.0_f32;
        let mut best: Option<(f64, WorldPos)> = None;
        for (id, pos, eligible, felt) in nearby {
            if !eligible || id == h.id {
                continue;
            }
            let dist = h.pos.distance_2d_m(pos);
            if dist < DISTRESS_RADIUS_M {
                distress = distress.max(felt * (1.0 - dist as f32 / DISTRESS_RADIUS_M as f32));
            }
            let weight = if crate::households::preferred_peer(h, id) { HOUSEHOLD_PEER_WEIGHT } else { 1.0 };
            let priority = dist * weight;
            if dist <= sight_m && best.is_none_or(|(b, _)| priority < b) {
                best = Some((priority, pos));
            }
        }
        (best, distress)
    };
    let Some(grid) = grid else {
        let (best, distress) = look(&mut peers.iter().copied());
        return (best.map(|(_, pos)| pos), distress);
    };

    // Cells are visited in row order at every radius, and nobody outside the short radius can score
    // below `radius * weight`. A strictly better hit inside it is therefore the full search's answer,
    // including its first-in-traversal tie break. The short radius also covers all felt distress.
    const SHORT_M: f64 = 12.0;
    let mut nearby = Vec::new();
    if narrow && SHORT_M < sight_m {
        grid.query_radius(h.pos.x_m, h.pos.y_m, SHORT_M, &mut nearby);
        let (best, distress) = look(&mut nearby.iter().map(|&i| peers[i as usize]));
        if let Some((priority, pos)) = best
            && priority < SHORT_M * HOUSEHOLD_PEER_WEIGHT
        {
            return (Some(pos), distress);
        }
    }
    grid.query_radius(h.pos.x_m, h.pos.y_m, sight_m, &mut nearby);
    let (best, distress) = look(&mut nearby.iter().map(|&i| peers[i as usize]));
    (best.map(|(_, pos)| pos), distress)
}

/// Complete deterministic world state.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Simulation {
    pub config: ScenarioConfig,
    pub time: SimTime,
    pub sky: SkyState,
    pub planet: CoarsePlanet,
    pub region: FineRegion,
    pub ecology: EcologyState,
    pub humans: Vec<HumanAgent>,
    pub assemblies: Vec<AssemblyInstance>,
    pub settlements: Vec<SummarizedSettlement>,
    pub civic: crate::civic::CivicState,
    pub next_agent_id: u64,
    pub next_part_id: u64,
    pub next_assembly_id: u64,
    pub next_causal_event_id: u64,

    // Isolated PRNG streams (PRD 6.1)
    pub weather_rng: SplitMix64,
    pub wildlife_rng: SplitMix64,
    pub plant_rng: SplitMix64,
    pub reaction_rng: SplitMix64,

    /// INV-01: per-material mass ledger.
    pub mass_ledger: MassLedger,
    /// INV-02: world energy ledger.
    pub energy_ledger: EnergyLedger,
    /// Continuous burning time per patch index (s), for the sustained-fire measurement.
    pub fire_age_s: Vec<(u32, f64)>,
    /// Observer-only list of edible assembly IDs physically inside a roofed cavity at lean-season entry
    /// (zero tags stored on `AssemblyInstance`).
    #[serde(default)]
    pub lean_stored_ids: Vec<AssemblyId>,

    // Cadence trackers
    pub last_env_s: f64,
    pub last_conservation_check_s: f64,
    pub last_audit_check_s: f64,
    pub last_sample_s: f64,
    pub last_macro_s: f64,
    pub births_cum: u32,
    pub deaths_by_cause: [u32; 7],
    pub capabilities: CapabilityRecords,
    pub flight_recorder: FlightRecorder,
    pub stall_detector: StallDetector,
    pub samples: Vec<WorldEnvelopeSample>,
    pub causal_log: std::collections::VecDeque<CausalEvent>,
    /// Runtime thread count (never affects state hash, INV-04).
    #[serde(skip)]
    pub threads: usize,
    /// Runtime compute backend policy (`CpuSimd`, `WgpuMetal4`, `Auto` — never affects state hash, INV-04).
    #[serde(skip)]
    pub compute_backend: Option<ComputeBackendKind>,
    /// Incremental dirty-chunk Merkle BLAKE3 hasher (derived cache, never serialized).
    #[serde(skip)]
    dirty_hasher: DirtyChunkHasher,
    /// LIQSS & Factorio-style analytical sleep/wake registry for humans (derived, never serialized).
    #[serde(skip)]
    pub sleep_registry: SleepRegistry,
    #[serde(skip)]
    action_objects: Option<ActionObjects>,
    /// Optional observability correlation context (never serialized, never affects state hash).
    #[serde(skip)]
    pub op_ctx: Option<OpContext>,
}

impl Simulation {
    pub fn new(mut config: ScenarioConfig) -> Result<Self, String> {
        config.validate().map_err(|e| e.to_string())?;
        let seed = config.resolve_seed();
        let table = MaterialTable::builtin().map_err(|e| e.to_string())?;
        let streams = SeedStreams::new(seed);

        let mut world_rng = streams.stream(StreamDomain::WorldGen, 0);
        let weather_rng = streams.stream(StreamDomain::Weather, 0);
        let mut wildlife_rng = streams.stream(StreamDomain::Wildlife, 0);
        let plant_rng = streams.stream(StreamDomain::Plants, 0);
        let reaction_rng = streams.stream(StreamDomain::Reactions, 0);

        let planet = CoarsePlanet::generate_with_planet(&config.planet, &mut world_rng);
        let region = FineRegion::generate_from_config(&config, &mut world_rng);
        let ecology = EcologyState::generate(
            &region,
            config.ecology.flora_biomass_richness,
            config.ecology.predator_density,
            &mut wildlife_rng,
        );

        let time = SimTime::new(config.start_day_of_year);
        let sky = compute_sky_with_planet(&time, region.latitude_deg, &config.planet);

        let world_span = f64::from(config.fine_grid_size) * config.patch_size_m;
        let margin = config.patch_size_m.min(world_span * 0.1);
        let auto_valley = region.auto_habitable_valley_norm();

        let total_founders = config.total_founders() as usize;
        let mut humans = Vec::with_capacity(total_founders);
        let mut assemblies = Vec::new();
        let mut next_agent_id = 1u64;
        let mut next_part_id = 1u64;
        let mut next_assembly_id = 1u64;
        let raw_ground_mats = [1u16, 2, 3, 5, 8, 16, 26, 29, 41, 61, 63, 64, 57, 73];

        for (band_idx, band) in config.bands.iter().enumerate() {
            let (nx, ny) = match band.drop_zone {
                DropZoneSpec::AutoHabitableValley => auto_valley,
                DropZoneSpec::NormalizedCoord { x, y } => (x.clamp(0.02, 0.98), y.clamp(0.02, 0.98)),
            };
            let drop_x = (f64::from(nx) * world_span).clamp(margin, world_span - margin);
            let drop_y = (f64::from(ny) * world_span).clamp(margin, world_span - margin);
            let count = usize::from(band.count);
            let ring_radius = (8.0 + (count as f64).sqrt() * 2.4).min(world_span * 0.12);

            for i in 0..count {
                let id = AgentId::new(next_agent_id);
                next_agent_id += 1;
                let mut agent_rng = streams.stream(StreamDomain::Agent, id.raw());
                let sex = match band.sex_distribution {
                    SexDistribution::ExactFemales { females } => {
                        if i < usize::from(females) {
                            HumanSex::Female
                        } else {
                            HumanSex::Male
                        }
                    }
                    SexDistribution::Binomial { female_prob } => {
                        if agent_rng.next_f32() < female_prob {
                            HumanSex::Female
                        } else {
                            HumanSex::Male
                        }
                    }
                };
                let age_years = match band.age_profile {
                    AgeProfile::YoungAdults => agent_rng.range_f32(18.0, 26.0),
                    AgeProfile::MixedFamilies => {
                        let r = agent_rng.next_f32();
                        if r < 0.18 {
                            agent_rng.range_f32(4.0, 14.0)
                        } else if r < 0.82 {
                            agent_rng.range_f32(18.0, 42.0)
                        } else {
                            agent_rng.range_f32(42.0, 62.0)
                        }
                    }
                    AgeProfile::CustomRange { min_years, max_years } => {
                        if (max_years - min_years).abs() < 1e-4 {
                            min_years
                        } else {
                            agent_rng.range_f32(min_years, max_years)
                        }
                    }
                };
                let traits = InheritedTraits::random_founder_with_variance(band.trait_variance_scale, &mut agent_rng);
                let angle = if count <= 1 {
                    0.0
                } else {
                    (i as f64) * (std::f64::consts::TAU / (count as f64))
                };
                let r_frac = if count > 24 {
                    0.35 + 0.65 * (((i * 7) % count) as f64 / (count as f64))
                } else {
                    1.0
                };
                let px = (drop_x + angle.cos() * ring_radius * r_frac).clamp(1.0, world_span - 1.0);
                let py = (drop_y + angle.sin() * ring_radius * r_frac).clamp(1.0, world_span - 1.0);
                let pos = WorldPos::new(px, py, 0);
                humans.push(HumanAgent::new_founder_configured(
                    id,
                    pos,
                    sex,
                    f64::from(age_years) * 365.0,
                    traits,
                    band_idx as u16,
                    agent_rng,
                    table,
                ));
            }

            // Natural raw loose stones, clay lumps, fallen deadwood branches/slabs, and ore nodules.
            let loose_count = if config.bands.len() == 1 { 42usize } else { (42 / config.bands.len()).max(14) };
            for idx in 0..loose_count {
                let mat_id = raw_ground_mats[idx % raw_ground_mats.len()];
                let x = (drop_x + world_rng.range_f64(-90.0, 90.0)).clamp(1.0, world_span - 1.0);
                let y = (drop_y + world_rng.range_f64(-90.0, 90.0)).clamp(1.0, world_span - 1.0);
                let ground_t = region.patch_at_pos(x, y).air.temp_k;
                let (mass, geom) = if mat_id == 26 || mat_id == 29 {
                    // Fallen deadwood branches/boughs (realistic structural timber dimensions)
                    let m = world_rng.range_f32(1.4, 3.8);
                    (m, PartGeometry::from_box_and_edge(1.35, 0.24, 0.14, m, 3500.0, 1.3))
                } else {
                    let m = world_rng.range_f32(0.4, 2.5);
                    (m, PartGeometry::from_box_and_edge(0.22, 0.16, 0.08, m, 4500.0, 1.3))
                };
                let part = PhysicalPart::new(PartId(next_part_id), MaterialMix::pure(mat_id), geom, mass, ground_t);
                next_part_id += 1;
                assemblies.push(AssemblyInstance::single_part(
                    AssemblyId(next_assembly_id),
                    WorldPos::new(x, y, 0),
                    part,
                    None,
                    0,
                ));
                next_assembly_id += 1;
            }

            // Optional start kit per band: Nothing, SmallCache, or CustomSandbox (PhysicsSandbox only).
            match &band.start_kit {
                StartKit::Nothing => {}
                StartKit::SmallCache => {
                    let cache_specs: [(u16, f32, f32, f32); 5] = [
                        (1, 0.12, 0.4, 0.0),
                        (26, 0.85, 2500.0, 0.0),
                        (41, 0.15, 2000.0, 0.0),
                        (38, 1.10, 3000.0, 0.0),
                        (18, 1.50, 3000.0, 0.002),
                    ];
                    for (k, (mat_id, mass, edge_um, hollow)) in cache_specs.into_iter().enumerate() {
                        let mut geom = PartGeometry::from_box_and_edge(0.16, 0.08, 0.02, mass, edge_um, 0.35);
                        geom.hollow_vol_m3 = hollow;
                        let pos = WorldPos::new((drop_x + (k as f64) * 1.5).clamp(1.0, world_span - 1.0), drop_y, 0);
                        let t = region.patch_at_pos(pos.x_m, pos.y_m).air.temp_k;
                        let part = PhysicalPart::new(PartId(next_part_id), MaterialMix::pure(mat_id), geom, mass, t);
                        next_part_id += 1;
                        assemblies.push(AssemblyInstance::single_part(
                            AssemblyId(next_assembly_id),
                            pos,
                            part,
                            None,
                            0,
                        ));
                        next_assembly_id += 1;
                    }
                }
                StartKit::CustomSandbox { items } => {
                    for (k, item) in items.iter().enumerate() {
                        let mut geom = PartGeometry::from_box_and_edge(
                            0.16,
                            0.10,
                            0.04,
                            item.mass_kg,
                            item.edge_radius_um,
                            0.4,
                        );
                        geom.hollow_vol_m3 = item.cavity_vol_m3;
                        let pos = WorldPos::new((drop_x + (k as f64) * 1.2).clamp(1.0, world_span - 1.0), drop_y, 0);
                        let mat = item.material_id.clamp(1, table.all().len() as u16);
                        let part = PhysicalPart::new(
                            PartId(next_part_id),
                            MaterialMix::pure(mat),
                            geom,
                            item.mass_kg,
                            item.temp_k,
                        );
                        next_part_id += 1;
                        assemblies.push(AssemblyInstance::single_part(
                            AssemblyId(next_assembly_id),
                            pos,
                            part,
                            None,
                            0,
                        ));
                        next_assembly_id += 1;
                    }
                }
            }
        }

        let mut sim = Self {
            config,
            time,
            sky,
            planet,
            region,
            ecology,
            humans,
            assemblies,
            settlements: Vec::new(),
            civic: Default::default(),
            next_agent_id,
            next_part_id,
            next_assembly_id,
            next_causal_event_id: 1,
            weather_rng,
            wildlife_rng,
            plant_rng,
            reaction_rng,
            mass_ledger: MassLedger::default(),
            energy_ledger: EnergyLedger::default(),
            fire_age_s: Vec::new(),
            lean_stored_ids: Vec::new(),
            last_env_s: 0.0,
            last_conservation_check_s: 0.0,
            last_audit_check_s: 0.0,
            last_sample_s: -86_400.0,
            last_macro_s: 0.0,
            births_cum: 0,
            deaths_by_cause: [0; 7],
            capabilities: CapabilityRecords::initial(),
            flight_recorder: FlightRecorder::default(),
            stall_detector: StallDetector::default(),
            samples: Vec::new(),
            causal_log: Default::default(),
            threads: 1,
            compute_backend: Some(ComputeBackendKind::Auto),
            dirty_hasher: DirtyChunkHasher::new(HASH_TOTAL_CHUNKS),
            sleep_registry: SleepRegistry::default(),
            action_objects: None,
            op_ctx: None,
        };
        sim.mass_ledger = MassLedger::from_start(&sim.inventory());
        sim.energy_ledger = EnergyLedger::from_start_j(sim.stored_energy_j(table));
        Ok(sim)
    }

    /// Attach an observability operation context (never affects deterministic state hash).
    pub fn set_op_context(&mut self, ctx: OpContext) {
        let sim_ctx = ctx.for_component("soc-sim");
        if self.time.tick == 0 {
            let hash_hex: String = self.state_hash().iter().map(|b| format!("{b:02x}")).collect();
            record_event(
                &sim_ctx,
                events::SIM_INITIALIZED,
                EventLevel::Info,
                json!({
                    "seed": self.seed(),
                    "run_mode": format!("{:?}", self.config.run_mode),
                    "fine_grid_size": self.config.fine_grid_size,
                    "climate": format!("{:?}", self.config.climate),
                    "bands": self.config.bands.len(),
                    "total_founders": self.config.total_founders(),
                    "gravity_m_s2": self.config.planet.gravity_m_s2,
                    "living_agents": self.living_count(),
                    "assemblies": self.assemblies.len(),
                    "state_hash": hash_hex,
                }),
            );
        }
        self.op_ctx = Some(sim_ctx);
    }

    /// Non-canonical Physics Sandbox helper: spawn a single physical part at `pos` while booking
    /// exact boundary mass & energy so INV-01/INV-02 remain exact. Rejected in `CanonicalObserver`.
    pub fn sandbox_spawn_item(&mut self, item: &SandboxKitItem, pos: WorldPos) -> Result<AssemblyId, String> {
        if !self.config.run_mode.is_sandbox() {
            return Err("sandbox_spawn_item is forbidden in CanonicalObserver mode".into());
        }
        let table = MaterialTable::builtin().map_err(|e| e.to_string())?;
        let world_span = f64::from(self.region.size) * self.region.patch_size_m;
        let clamped = WorldPos::new(pos.x_m.clamp(0.5, world_span - 0.5), pos.y_m.clamp(0.5, world_span - 0.5), pos.layer);
        let mut geom = PartGeometry::from_box_and_edge(0.16, 0.10, 0.04, item.mass_kg, item.edge_radius_um, 0.4);
        geom.hollow_vol_m3 = item.cavity_vol_m3;
        let mat = item.material_id.clamp(1, table.all().len() as u16);
        let part = PhysicalPart::new(PartId(self.next_part_id), MaterialMix::pure(mat), geom, item.mass_kg, item.temp_k);
        self.next_part_id += 1;
        let aid = AssemblyId(self.next_assembly_id);
        self.next_assembly_id += 1;
        let asm = AssemblyInstance::single_part(aid, clamped, part, None, self.time.tick);
        let mut inv = Inventory::new();
        asm.add_to_inventory(&mut inv);
        for (e, kg) in inv.elem_kg.iter().enumerate() {
            if *kg > 0.0 {
                self.mass_ledger.boundary_element(e, *kg);
            }
        }
        for (id, kg) in inv.kg.iter().enumerate() {
            if *kg > 0.0 {
                self.mass_ledger.boundary(id as u16, *kg);
            }
        }
        self.energy_ledger
            .add_boundary_j(asm.total_thermal_energy_j(table) + asm.total_chemical_energy_j(table));
        self.assemblies.push(asm);
        self.action_objects = None;
        self.dirty_hasher.mark_dirty(0);
        self.dirty_hasher.mark_dirty(18);
        Ok(aid)
    }

    /// Non-canonical Physics Sandbox helper: inject thermal energy into an assembly while booking
    /// boundary energy so INV-02 holds. Rejected in `CanonicalObserver`.
    pub fn sandbox_heat_assembly(&mut self, id: AssemblyId, delta_j: f64) -> Result<(), String> {
        if !self.config.run_mode.is_sandbox() {
            return Err("sandbox_heat_assembly is forbidden in CanonicalObserver mode".into());
        }
        let asm = self
            .assemblies
            .iter_mut()
            .find(|a| a.instance_id == id)
            .ok_or_else(|| format!("assembly {} not found", id.raw()))?;
        for part in &mut asm.parts {
            let before = part.heat_j;
            part.heat_j = (part.heat_j + delta_j).max(0.0);
            self.energy_ledger.add_boundary_j(part.heat_j - before);
            part.sync();
        }
        self.dirty_hasher.mark_dirty(0);
        self.dirty_hasher.mark_dirty(18);
        Ok(())
    }

    /// Select the runtime compute backend (`CpuSimd`, `WgpuMetal4`, or `Auto`).
    /// Never changes `state_hash()` (`INV-04` bit-exact parity).
    pub fn set_compute_backend(&mut self, kind: ComputeBackendKind) {
        self.compute_backend = Some(kind);
    }

    pub fn compute_backend_kind(&self) -> ComputeBackendKind {
        self.compute_backend.unwrap_or(ComputeBackendKind::Auto)
    }

    /// Resolve which compute backend executes on this host for the current setting.
    pub fn active_compute_backend(&self) -> ComputeBackendKind {
        let dispatcher = HybridComputeDispatcher::new(self.compute_backend_kind(), self.threads);
        dispatcher.select_for_grid(self.region.patches.len()).kind()
    }

    /// The resolved world seed.
    pub fn seed(&self) -> u64 {
        self.config.seed_value()
    }

    pub(crate) fn mark_patch_changed(&mut self, pi: usize) {
        let count = self.region.patches.len();
        self.dirty_hasher.mark_dirty(1 + ((pi + 1) * HASH_PATCH_CHUNKS - 1) / count);
    }

    pub(crate) fn mark_fauna_changed(&mut self) {
        self.dirty_hasher.mark_dirty(17);
    }

    pub fn set_threads(&mut self, threads: usize) {
        self.threads = threads.clamp(1, MAX_THREADS);
    }

    /// Living people, in full and in summarized settlements.
    pub fn living_count(&self) -> u32 {
        self.humans.iter().filter(|h| h.alive).count() as u32 + self.settlements.iter().map(SummarizedSettlement::population).sum::<u32>()
    }

    /// Move `members` and what they hold, with loose things within 10 m of them, into a
    /// summarized settlement (PRD 8.4). Returns its index.
    pub fn summarize_group(&mut self, id: soc_core::SettlementId, members: &[AgentId]) -> usize {
        let mut people = Vec::new();
        let mut k = 0;
        while k < self.humans.len() {
            if members.contains(&self.humans[k].id) {
                people.push(self.humans.remove(k));
            } else {
                k += 1;
            }
        }
        let n = people.len().max(1) as f64;
        let pos = WorldPos::new(
            people.iter().map(|h| h.pos.x_m).sum::<f64>() / n,
            people.iter().map(|h| h.pos.y_m).sum::<f64>() / n,
            0,
        );
        let mut goods = Vec::new();
        let mut i = 0;
        while i < self.assemblies.len() {
            let a = &self.assemblies[i];
            let theirs = a.owner_agent().is_some_and(|hid| members.contains(&hid));
            let at_home = !a.is_carried_or_worn() && people.iter().any(|h| h.pos.distance_2d_m(a.pos) <= 10.0);
            if theirs || at_home {
                goods.push(self.assemblies.remove(i));
            } else {
                i += 1;
            }
        }
        let people_count = people.len();
        let goods_count = goods.len();
        self.settlements.push(SummarizedSettlement::new(id, pos, people, goods));
        if let Some(ctx) = &self.op_ctx {
            record_state_transition(
                ctx,
                &format!("settlement:{}", id.raw()),
                "full",
                "summarized",
                "summarize_group",
                json!({
                    "tick": self.time.tick,
                    "seed": self.seed(),
                    "people_count": people_count,
                    "goods_count": goods_count,
                }),
            );
        }
        self.settlements.len() - 1
    }

    /// Return a summarized settlement's people and goods to full simulation.
    pub fn expand_settlement(&mut self, idx: usize) {
        let s = self.settlements.remove(idx);
        let settlement_id = s.id;
        let people_count = s.people.len();
        let goods_count = s.goods.len();
        let now = self.time.elapsed_s;
        // The settlement stepped their bodies while they were away.
        self.humans.extend(s.people.into_iter().map(|mut h| {
            h.paced_to_s = now;
            h
        }));
        self.humans.sort_by_key(|h| h.id.raw());
        self.assemblies.extend(s.goods);
        self.assemblies.sort_by_key(|a| a.instance_id.raw());
        if let Some(ctx) = &self.op_ctx {
            record_state_transition(
                ctx,
                &format!("settlement:{}", settlement_id.raw()),
                "summarized",
                "full",
                "expand_settlement",
                json!({
                    "tick": self.time.tick,
                    "seed": self.seed(),
                    "people_count": people_count,
                    "goods_count": goods_count,
                }),
            );
        }
    }

    /// Fresh per-material inventory of every store in the world.
    pub fn inventory(&self) -> Inventory {
        let mut inv = Inventory::new();
        self.region.add_to_inventory(&mut inv);
        self.ecology.add_to_inventory(&mut inv);
        for a in &self.assemblies {
            a.add_to_inventory(&mut inv);
        }
        for h in &self.humans {
            h.add_to_inventory(&mut inv);
        }
        for st in &self.settlements {
            st.add_to_inventory(&mut inv);
        }
        inv
    }

    pub fn total_world_mass_kg(&self) -> f64 {
        self.inventory().total_kg()
    }

    /// Every stored joule: patch heat, latent heat of vapor, chemical energy of soil, deposits,
    /// plants, animals, objects and bodies, and the sensible heat of objects and bodies.
    pub fn stored_energy_j(&self, table: &MaterialTable) -> f64 {
        let mut e = self.region.stored_energy_j(table) + self.ecology.chemical_energy_j(table);
        for a in &self.assemblies {
            e += a.total_thermal_energy_j(table) + a.total_chemical_energy_j(table);
        }
        for h in &self.humans {
            e += h.stored_energy_j(table);
        }
        for st in &self.settlements {
            e += st.stored_energy_j(table);
        }
        e
    }

    /// Alias kept for tools that report world energy.
    pub fn total_world_energy_j(&self, table: &MaterialTable) -> f64 {
        self.stored_energy_j(table)
    }

    /// Book one biological reaction (already applied to the stores) in both elemental and slot ledgers.
    pub(crate) fn book(&mut self, mut terms: ReactionTerms) {
        if !terms.is_empty() {
            chem::book_reaction(&mut self.mass_ledger, &mut terms);
        }
    }

    pub(crate) fn book_all(&mut self, reactions: Vec<ReactionTerms>) {
        for r in reactions {
            self.book(r);
        }
    }

    pub(crate) fn book_opt(&mut self, terms: Option<ReactionTerms>) {
        if let Some(t) = terms {
            self.book(t);
        }
    }

    /// Hash one logical state chunk `chunk_idx` (`0..HASH_TOTAL_CHUNKS`) into `h`.
    fn hash_state_chunk(&self, chunk_idx: usize, h: &mut CanonicalHasher) {
        match chunk_idx {
            0 => {
                self.config.hash_into(h);
                h.write_u64(self.time.tick);
                h.write_f64(self.time.elapsed_s);
                h.write_u16(self.time.start_day_of_year);
                self.sky.hash_into(h);
                self.planet.hash_into(h);
                // FineRegion global header (patches live in chunks 1..=16)
                h.write_u16(self.region.size);
                h.write_f64(self.region.patch_size_m);
                h.write_f64(self.region.latitude_deg);
                h.write_f32(self.region.custom_temp_offset_k);
                h.write_f32(self.region.custom_moisture_scale);
                self.region.planet.hash_into(h);
                h.write_f64(self.region.cumulative_solar_in_j);
                h.write_f64(self.region.cumulative_radiation_out_j);
                h.write_f64(self.region.cumulative_boundary_j);
                h.write_f64(self.region.solar_mean_w_m2);
                self.region.synoptic.hash_into(h);
                self.region.waves.hash_into(h);
                h.write_u32(self.lean_stored_ids.len() as u32);
                for &id in &self.lean_stored_ids {
                    h.write_u64(id.raw());
                }
                h.write_u64(self.next_agent_id);
                h.write_u64(self.next_part_id);
                h.write_u64(self.next_assembly_id);
                h.write_u64(self.next_causal_event_id);
                h.write_u64(self.weather_rng.state());
                h.write_u64(self.wildlife_rng.state());
                h.write_u64(self.plant_rng.state());
                h.write_u64(self.reaction_rng.state());
                h.write_u32(self.births_cum);
                for d in self.deaths_by_cause {
                    h.write_u32(d);
                }
                for clock in [
                    self.last_env_s,
                    self.last_conservation_check_s,
                    self.last_audit_check_s,
                    self.last_sample_s,
                    self.last_macro_s,
                ] {
                    h.write_f64(clock);
                }
                self.mass_ledger.hash_into(h);
                self.energy_ledger.hash_into(h);
                h.write_u64(self.fire_age_s.len() as u64);
                for &(p, s) in &self.fire_age_s {
                    h.write_u32(p);
                    h.write_f64(s);
                }
                self.capabilities.hash_into(h);
                self.civic.hash_into(h);
                self.stall_detector.hash_into(h);
            }
            1..=HASH_PATCH_CHUNKS => {
                let stripe = chunk_idx - 1;
                let total = self.region.patches.len();
                let start = (stripe * total) / HASH_PATCH_CHUNKS;
                let end = ((stripe + 1) * total) / HASH_PATCH_CHUNKS;
                h.write_u32((end - start) as u32);
                for p in &self.region.patches[start..end] {
                    p.hash_into(h);
                }
            }
            17 => {
                self.ecology.hash_into(h);
            }
            18 => {
                h.write_u32(self.assemblies.len() as u32);
                for asm in &self.assemblies {
                    asm.hash_into(h);
                }
            }
            19 => {
                h.write_u32(self.humans.len() as u32);
                for agent in &self.humans {
                    agent.hash_into(h);
                }
                h.write_u32(self.settlements.len() as u32);
                for s in &self.settlements {
                    s.hash_into(h);
                }
            }
            _ => {}
        }
    }

    /// Canonical Merkle BLAKE3 state hash (INV-04). Parallelized across logical chunks with NEON
    /// BLAKE3 and bit-identical to [`Self::state_hash_incremental`].
    pub fn state_hash(&self) -> [u8; 32] {
        let leaves: Vec<[u8; 32]> = if self.threads > 1 && self.region.patches.len() >= soc_core::PARALLEL_GRID_CROSSOVER {
            (0..HASH_TOTAL_CHUNKS)
                .into_par_iter()
                .map(|ci| {
                    let mut h = CanonicalHasher::new();
                    h.write_u32(ci as u32);
                    self.hash_state_chunk(ci, &mut h);
                    h.finalize()
                })
                .collect()
        } else {
            (0..HASH_TOTAL_CHUNKS)
                .map(|ci| {
                    let mut h = CanonicalHasher::new();
                    h.write_u32(ci as u32);
                    self.hash_state_chunk(ci, &mut h);
                    h.finalize()
                })
                .collect()
        };
        merkle_root_from_leaves(&leaves)
    }

    /// Incremental dirty-chunk Merkle BLAKE3 state hash: re-hashes ONLY dirty chunks since the
    /// previous call and produces a 100% bit-identical 32-byte digest to [`Self::state_hash`].
    pub fn state_hash_incremental(&mut self) -> [u8; 32] {
        if self.dirty_hasher.chunk_count() != HASH_TOTAL_CHUNKS {
            self.dirty_hasher = DirtyChunkHasher::new(HASH_TOTAL_CHUNKS);
        }
        let threads = self.threads;
        let mut hasher = std::mem::take(&mut self.dirty_hasher);
        let root = hasher.compute_root(threads, |ci, h| self.hash_state_chunk(ci, h));
        self.dirty_hasher = hasher;
        root
    }

    /// Deterministic variable time step chosen strictly from world state (never wall-clock).
    /// Hot objects substep internally at `HOT_SUBSTEP_S`; global tick stays at `Macro` (`3600 s`)
    /// unless a living human is in immediate lethal predator terror (`fear > 0.85`).
    pub fn choose_cadence(&self) -> CadenceTier {
        let alarmed = self.humans.iter().any(|h| h.alive && h.intero.threat_arousal > 0.85);
        if alarmed { CadenceTier::Body } else { CadenceTier::Macro }
    }

    /// Execute one full step of the strict 7-stage Master Tick DAG (PRD 5.1) with LIQSS adaptive
    /// analytical sleep-horizon stepping (4-hour macro rhythm; hot objects substep internally at
    /// `HOT_SUBSTEP_S`; alarmed individuals wake via `SleepRegistry` interrupts without forcing
    /// global 60 s subdivision across calm crowds).
    pub fn step(&mut self) -> StepResult {
        self.on_pool(Self::step_on_pool)
    }

    /// Run `f` on this world's worker pool, so parallel passes inside it start without waking threads
    /// from outside. Runs inline with one thread, or when already on a pool (such as a seed sweep).
    fn on_pool<R: Send>(&mut self, f: impl FnOnce(&mut Self) -> R + Send) -> R {
        if self.threads > 1
            && rayon::current_thread_index().is_none()
            && let Some(pool) = thread_pool(self.threads)
        {
            return pool.install(|| f(self));
        }
        f(self)
    }

    fn step_on_pool(&mut self) -> StepResult {
        let tier = self.choose_cadence();
        let dt_s = if tier == CadenceTier::Macro {
            14_400.0
        } else {
            3_600.0
        };
        self.step_with_dt(dt_s, tier)
    }

    /// Whether living human `idx` belongs to a calm background LIQSS sleep-island cohort when
    /// `living_n > 64`. Focal bands (first 48 living humans / band 0) run full high-frequency
    /// cognition, while calm background bands use analytical 7-day LIQSS sleep-island horizons
    /// with O(0) intermediate CPU and immediate wake interrupts on fire, predators, or danger.
    #[inline]
    fn is_background_sleep_island(idx: usize, h: &HumanAgent, living_n: usize) -> bool {
        living_n > 64 && idx >= 16 && (h.band_id > 0 || idx >= 64)
    }

    /// Analytical LIQSS wake interval for one human based strictly on their deterministic world state.
    /// Uses [`soc_core::LiqssVar`] time-to-threshold bounds on hydration (heat-adjusted) and nutrition
    /// (cold-adjusted) aligned with `URGENCY_THRESHOLD` so calm, well-buffered sleep islands consume
    /// O(0) CPU per intermediate tick while waking immediately on hunger, thirst, thermal stress, fire, or predators.
    #[inline]
    fn human_wake_interval_s(&self, idx: usize, h: &HumanAgent, is_night: bool, living_n: usize) -> f64 {
        if Self::is_background_sleep_island(idx, h, living_n) {
            // Calm background sleep-island member: wakes on a 14-day analytical horizon unless
            // interrupted by fire, predator fear, or physiological stress.
            if h.intero.threat_arousal > 0.40 || h.tissue_ratio() < 0.72 || h.water_ratio() < 0.90 {
                return 28_800.0;
            }
            return 14.0 * 86_400.0;
        }
        let urgency = h.intero.max_urgency();
        if urgency > 0.50 || h.intero.threat_arousal > 0.25 {
            return 3600.0;
        }
        let air_k = self.region.patch_at_pos(h.pos.x_m, h.pos.y_m).air.temp_k;
        let cold_burn_mult = 1.0 + ((295.0 - f64::from(air_k)).max(0.0) / 14.0).min(2.5);
        let heat_sweat_mult = 1.0 + ((f64::from(air_k) - 302.0).max(0.0) / 6.0).min(3.5);
        let max_h = 86_400.0;
        let mut water_var = soc_core::LiqssVar::new(h.water_ratio(), 0.045, 0.0);
        let mut tissue_var = soc_core::LiqssVar::new(h.tissue_ratio(), 0.06, 0.0);
        let t_water = water_var.catch_up_and_schedule(0.0, 0.85, (8.5 * 86_400.0) / heat_sweat_mult, max_h);
        let t_food = tissue_var.catch_up_and_schedule(0.0, 0.55, (24.0 * 86_400.0) / cold_burn_mult, max_h);
        let t_liqss = t_water.min(t_food);
        if urgency > 0.36 {
            return 28_800.0;
        }
        if is_night {
            t_liqss.clamp(43_200.0, 86_400.0)
        } else {
            t_liqss.clamp(43_200.0, 72_000.0)
        }
    }

    pub fn step_with_dt(&mut self, dt_s: f64, tier: CadenceTier) -> StepResult {
        let table = MaterialTable::builtin().expect("builtin 200-material table");
        self.time.advance(dt_s);
        self.dirty_hasher.mark_dirty(0);

        // === STAGE 1: Sky & outside inputs ===
        let was_daylight = self.sky.sun_elevation_rad >= 0.0;
        let was_lean = self.sky.season_factor < LEAN_SEASON_THRESHOLD;
        self.sky = compute_sky_with_planet(&self.time, self.region.latitude_deg, &self.config.planet);
        if self.config.hazards.climate_drift_enabled {
            // Slow multi-decadal orbital/climate drift (±2.5 K over ~40 years).
            let yr = self.time.total_years();
            self.region.custom_temp_offset_k =
                self.config.custom_temp_offset_k + (yr * std::f64::consts::TAU / 40.0).sin() as f32 * 2.5;
        }

        // === STAGE 2: Environment (air, heat, weather, water, fire, condition & decay) ===
        let build_index = self.action_objects.is_none();
        if build_index {
            self.action_objects = Some(ActionObjects::new(
                &self.region,
                &self.assemblies,
                &self.humans,
                self.next_agent_id,
                self.next_assembly_id,
            ));
        }
        if let Some(objects) = &mut self.action_objects {
            objects.pruned_environment = false;
        }
        self.stage2_environment(dt_s, table);

        // Stages 3-5 run in LIQSS / arrival-horizon mode: each human wakes on their own
        // `SleepRegistry` horizon (never forcing all other humans to subdivide because one is busy).
        // Pre-collect hot/burning assembly positions ONCE so fast-interrupt checks never scan
        // nearby_assemblies per human when the map has thousands of cold assemblies.
        let hot_positions: SmallVec<[(WorldPos, Option<AgentId>); 16]> = self
            .assemblies
            .iter()
            .filter(|a| hot_or_burning(a))
            .map(|a| (a.pos, a.holder))
            .collect();
        let is_night = self.sky.solar_irradiance_w_m2 <= 0.1;
        let slot_end = self.time.elapsed_s;
        let living_n = self.humans.iter().filter(|h| h.alive).count();
        self.sleep_registry.ensure_len(self.humans.len());
        let mut dts = vec![0.0f64; self.humans.len()];
        let mut due_count = 0usize;
        let fast_reach = REACH_M * 2.0;
        for (idx, h) in self.humans.iter().enumerate() {
            if !h.alive {
                continue;
            }
            let owed = slot_end - h.paced_to_s;
            if owed <= 1e-9 {
                continue;
            }
            let near_hot = !h.is_infant()
                && !hot_positions.is_empty()
                && hot_positions
                    .iter()
                    .any(|&(p, holder)| holder == Some(h.id) || p.distance_2d_m(h.pos) <= fast_reach);
            let fast = h.body_in_trouble() || h.intero.threat_arousal > 0.85 || near_hot;
            if fast {
                self.sleep_registry.wake_interrupt(idx);
                dts[idx] = owed;
                due_count += 1;
            } else {
                let horizon = self.human_wake_interval_s(idx, h, is_night, living_n);
                if owed >= horizon - 1e-6 {
                    let _ = self.sleep_registry.is_due(idx, slot_end);
                    dts[idx] = owed;
                    due_count += 1;
                } else {
                    self.sleep_registry.put_to_sleep(idx, h.paced_to_s + horizon);
                    let _ = self.sleep_registry.is_due(idx, slot_end);
                }
            }
        }
        let any_human_ran = due_count > 0;
        if any_human_ran {
            // === STAGE 3: Bodies & senses ===
            self.stage3_bodies(&dts, table, due_count);

            // === STAGE 4: Minds (parallel per-index buffer, writes intentions ONLY) ===
            let intents = self.stage4_minds_parallel(slot_end, &dts);

            // === STAGE 5: Resolve & act (strictly ascending AgentId order) ===
            self.stage5_resolve_and_act(&intents, &dts, table);

            // Refresh spatial human grid once after Stage 5 movement so Stage 6 reproduction and
            // the next tick's Stage 3 both see exact current positions identically!
            if let Some(objects) = &mut self.action_objects {
                objects.rebuild_human_grid(&self.region, &self.humans);
            }

            for (h, &d) in self.humans.iter_mut().zip(&dts) {
                if d > 0.0 {
                    h.paced_to_s = slot_end;
                }
            }
            self.dirty_hasher.mark_dirty(18);
            self.dirty_hasher.mark_dirty(19);
        }

        // === STAGE 6: Life, structures, enclosures, caches ===
        self.stage6_life_and_structures(dt_s, table);
        if was_daylight && self.sky.sun_elevation_rad < 0.0 {
            crate::civic::gather_at_dusk(self);
            self.dirty_hasher.mark_dirty(19);
        }
        self.observe_storage(was_lean, table);
        if build_index {
            self.action_objects = None;
        }

        // === STAGE 7: Checks, telemetry, state hash ===
        let (sampled, violation) = self.stage7_checks_and_commit(table, any_human_ran);

        StepResult { dt_s, tier, sampled, violation }
    }

    // ------------------------------------------------------------------------------------------
    // Stage 2
    // ------------------------------------------------------------------------------------------

    #[inline(never)]
    fn stage2_environment(&mut self, dt_s: f64, table: &MaterialTable) {
        let env_dt = self.time.elapsed_s - self.last_env_s;
        if env_dt >= ENV_INTERVAL_S {
            self.last_env_s = self.time.elapsed_s;
            let dispatcher = HybridComputeDispatcher::new(self.compute_backend_kind(), self.threads);
            let backend = dispatcher.select_for_grid(self.region.patches.len());
            let flux = self.region.step_environment_with_backend(
                &self.sky,
                env_dt,
                &mut self.weather_rng,
                self.threads,
                backend,
            );
            flux.book_into_ledger(&mut self.mass_ledger);
            self.energy_ledger
                .add_flux(flux.solar_in_j, flux.radiation_out_j, flux.boundary_energy_j);
            for ci in 1..=HASH_PATCH_CHUNKS {
                self.dirty_hasher.mark_dirty(ci);
            }

            if self.config.hazards.volcanic_ash_events {
                // Rare deterministic volcanic ash injection booked cleanly as boundary carbon soot flux.
                let p_ash = (env_dt / (365.0 * 86_400.0)) * 0.25 * f64::from(self.config.planet.tectonic_activity);
                if f64::from(self.weather_rng.next_f32()) < p_ash {
                    let ash_per_patch = 0.08 * f64::from(self.config.planet.tectonic_activity.max(0.2));
                    let mut total_ash = 0.0;
                    for p in &mut self.region.patches {
                        p.air.smoke_kg += ash_per_patch;
                        total_ash += ash_per_patch;
                    }
                    self.mass_ledger.boundary_elements(&soc_matter::FRACS_CARBON, total_ash);
                    self.mass_ledger.boundary(chem::pool::SOOT, total_ash);
                }
            }
        }
        self.region.waves.prune(self.time.elapsed_s, 60.0);

        self.derive_patch_structures(table);
        self.step_objects(dt_s, table);
        self.derive_patch_fires();
    }

    /// Recompute 3D flood-fill cavities and hydraulic dam obstructions from grounded assemblies.
    fn derive_patch_structures(&mut self, _table: &MaterialTable) {
        let mut any_potential = false;
        let mut any_needs_update = false;
        for a in &self.assemblies {
            if !a.is_carried_or_worn()
                && (a.cavity.is_some()
                    || a.parts.len() >= 3
                    || a.parts.iter().any(|p| p.geom.hollow_vol_m3 > 0.0 || p.mass_kg >= 25.0))
            {
                any_potential = true;
                if a.cavity_sig.0 == 0 || a.cavity_geom_sig() != a.cavity_sig.0 {
                    any_needs_update = true;
                }
            } else if a.is_carried_or_worn() && a.cavity.is_some() {
                any_needs_update = true;
            }
        }
        if !any_potential && !any_needs_update {
            return;
        }
        if !any_needs_update && !self.time.tick.is_multiple_of(6) {
            return;
        }
        for p in &mut self.region.patches {
            if p.enclosure_insulation_r > 0.0 || p.enclosure_rain_shield > 0.0 || p.ground.obstruction_m > 0.0 {
                p.enclosure_insulation_r = 0.0;
                p.enclosure_rain_shield = 0.0;
                p.ground.obstruction_m = 0.0;
            }
        }
        for a in &mut self.assemblies {
            if a.is_carried_or_worn() {
                a.cavity = None;
                continue;
            }
            let pi = self.region.patch_index_at_pos(a.pos.x_m, a.pos.y_m);
            let obs_h = a.hydraulic_obstruction_m();
            if obs_h > 0.0 {
                let p = &mut self.region.patches[pi];
                p.ground.obstruction_m = p.ground.obstruction_m.max(obs_h);
            }
            if a.parts.len() < 3 && a.parts.iter().all(|p| p.geom.hollow_vol_m3 == 0.0) {
                a.cavity = None;
                a.cavity_sig.0 = 0;
                continue;
            }
            let (t, hum) = {
                let p = &self.region.patches[pi];
                (p.air.temp_k, p.air.humidity_0_1)
            };
            let sig = a.cavity_geom_sig();
            if sig == a.cavity_sig.0 {
                let burning = a.is_burning();
                let max_wall_t = a.parts.iter().map(|p| p.temp_k).fold(t, f32::max);
                if let Some(cav) = &mut a.cavity {
                    let trap = (0.5 * cav.lateral_enclosure_0_1 + 0.5 * cav.overhead_cover_0_1).clamp(0.0, 1.0);
                    cav.interior_temp_k = t + (max_wall_t - t) * (0.45 * trap);
                    cav.interior_humidity = (hum * (1.0 - 0.35 * cav.overhead_cover_0_1)).clamp(0.05, 1.0);
                    cav.interior_o2_frac = if burning {
                        (0.21 * (1.0 - 0.65 * cav.lateral_enclosure_0_1)).clamp(0.04, 0.21)
                    } else {
                        0.21
                    };
                }
            } else {
                a.cavity = evaluate_cavity(a, t, hum);
                a.cavity_sig.0 = sig;
            }
            if let Some(cav) = a.cavity {
                let p = &mut self.region.patches[pi];
                p.enclosure_insulation_r = p.enclosure_insulation_r.max(cav.insulation_r);
                p.enclosure_rain_shield = p.enclosure_rain_shield.max(cav.overhead_cover_0_1);
            }
        }
    }

    fn derive_patch_fires(&mut self) {
        let any_burning = self.assemblies.iter().any(AssemblyInstance::is_burning);
        if !any_burning && self.fire_age_s.is_empty() {
            return;
        }
        for p in &mut self.region.patches {
            if p.ground.lava_kg > 10.0 {
                p.active_fire_temp_k = 1250.0;
                p.active_fire_fuel_kg = 0.0;
            } else if p.active_fire_temp_k > 0.0 || p.active_fire_fuel_kg > 0.0 {
                p.active_fire_temp_k = 0.0;
                p.active_fire_fuel_kg = 0.0;
            }
        }
        if !any_burning {
            return;
        }
        for a in &self.assemblies {
            if !a.is_burning() {
                continue;
            }
            let pi = self.region.patch_index_at_pos(a.pos.x_m, a.pos.y_m);
            let p = &mut self.region.patches[pi];
            for part in a.parts.iter().filter(|p| p.burning) {
                p.active_fire_temp_k = p.active_fire_temp_k.max(part.temp_k);
                p.active_fire_fuel_kg += part.dry_kg() as f32;
            }
        }
    }

    /// The best built cavity shelter around `pos`: `(insulation_r, overhead_cover, lateral_enclosure)`.
    pub(crate) fn enclosure_at(&self, pos: WorldPos) -> Option<(f32, f32, f32)> {
        let mut nearby = self.nearby_loose_assemblies(pos, 4.0);
        nearby.sort_unstable();
        let enclosures = nearby.into_iter().filter_map(|i| {
            let a = &self.assemblies[i];
            if a.is_ruined() {
                return None;
            }
            let c = a.cavity.filter(|c| a.holder.is_none() && c.can_shelter_person())?;
            let cond = a.structural_condition_0_1;
            Some((a.pos, (c.insulation_r * cond, c.overhead_cover_0_1 * cond, c.lateral_enclosure_0_1 * cond)))
        });
        best_enclosure_near(enclosures, pos)
    }

    /// Every loose built cavity in id order: `(pos, (insulation_r, overhead_cover, lateral_enclosure))`.
    fn enclosures(&self) -> Vec<(WorldPos, (f32, f32, f32))> {
        self.assemblies
            .iter()
            .filter(|a| a.holder.is_none() && !a.is_ruined())
            .filter_map(|a| {
                a.cavity.map(|c| {
                    let cond = a.structural_condition_0_1;
                    (a.pos, (c.insulation_r * cond, c.overhead_cover_0_1 * cond, c.lateral_enclosure_0_1 * cond))
                })
            })
            .collect()
    }

    /// Condition, decay, fire and in-part reactions for every object, and heat shared between
    /// touching objects. Hot objects and everything touching them step together in fine
    /// substeps, so the fire heats the pot, the pot heats the water and the ore heats the
    /// charcoal as they burn; everything else takes one coarse step.
    fn step_objects(&mut self, dt_s: f64, table: &MaterialTable) {
        let n = self.assemblies.len();
        if n == 0 {
            self.fire_age_s.clear();
            return;
        }
        let now = self.time.elapsed_s;
        // Fast O(N) scan with zero heap allocation: skip entirely when nothing is warm/hot/burning
        // and no cold object is stale enough to need weathering.
        let mut any_due = false;
        for a in &self.assemblies {
            let temp = a.max_temp_k();
            if (a.holder.is_none() && temp > 330.0) || temp > HOT_K || a.is_burning() || now - a.weathered_s >= WEATHER_INTERVAL_S {
                any_due = true;
                break;
            }
        }
        if !any_due {
            if !self.fire_age_s.is_empty() {
                self.fire_age_s.clear();
            }
            return;
        }
        let decay = self.config.constants.decay_rate_scale;
        let mut reactions: Vec<ReactionTerms> = Vec::new();
        let mut fired_vessel = false;

        // Sparse active-only collection: when only a few fires/warm parts are active among thousands
        // of cold assemblies, avoid allocating & looping over `O(N)` tables on every tick!
        let mut warm: SmallVec<[usize; 16]> = SmallVec::new();
        let mut fine_set: SmallVec<[usize; 32]> = SmallVec::new();
        let mut due_indices: Vec<usize> = Vec::new();
        for (i, a) in self.assemblies.iter().enumerate() {
            let temp = a.max_temp_k();
            let loose_and_warm = a.holder.is_none() && temp > 330.0;
            let is_fine = loose_and_warm || temp > HOT_K || a.is_burning();
            if loose_and_warm {
                warm.push(i);
            }
            if is_fine {
                fine_set.push(i);
                due_indices.push(i);
            } else if now - a.weathered_s >= WEATHER_INTERVAL_S {
                due_indices.push(i);
            }
        }
        let mut pairs: SmallVec<[(usize, usize); 16]> = SmallVec::new();
        for &i in &warm {
            let pos = self.assemblies[i].pos;
            for j in self.nearby_loose_assemblies(pos, CONTACT_M) {
                if j != i && self.assemblies[j].holder.is_none() {
                    pairs.push((i.min(j), i.max(j)));
                }
            }
        }
        pairs.sort_unstable();
        pairs.dedup();

        if !pairs.is_empty() {
            for &(i, j) in &pairs {
                if !fine_set.contains(&i) {
                    fine_set.push(i);
                    due_indices.push(i);
                }
                if !fine_set.contains(&j) {
                    fine_set.push(j);
                    due_indices.push(j);
                }
            }
            fine_set.sort_unstable();
            due_indices.sort_unstable();
            due_indices.dedup();
            // Group touching warm assemblies into contiguous connected thermal islands (Factorio FFF-271).
            if let Some(objects) = &mut self.action_objects {
                objects.island_partition.reset(n);
                for &(i, j) in &pairs {
                    objects.island_partition.union(i as u32, j as u32);
                }
                objects.island_partition.build_islands(false);
            }
        }

        // Cold objects change slowly: each catches up in one step once its condition is
        // WEATHER_INTERVAL_S stale. Hot ones first catch up to the start of this step.
        let step_start = now - dt_s;
        let enclosures = if due_indices.is_empty() {
            Vec::new()
        } else {
            self.enclosures()
        };
        type ObjectPlace = (usize, bool, f64, f64, bool);
        let mut place_map: Vec<(usize, ObjectPlace)> = Vec::with_capacity(due_indices.len());
        for &ai in &due_indices {
            let a = &self.assemblies[ai];
            let enc = if enclosures.is_empty() {
                None
            } else {
                best_enclosure_near(enclosures.iter().copied(), a.pos)
            };
            let pi = self.region.patch_index_at_pos(a.pos.x_m, a.pos.y_m);
            let airflow = f64::from(self.region.patches[pi].forced_airflow_m_s)
                * f64::from(self.config.constants.airflow_heat_boost);
            place_map.push((
                ai,
                (
                    pi,
                    enc.is_some_and(|e| e.1 > 0.5),
                    enc.map_or(1.0, |e| 1.0 - 0.8 * f64::from(e.2)),
                    airflow,
                    a.creator_id.is_some(),
                ),
            ));
        }

        let mut step_one = |sim: &mut Self, ai: usize, pl: (usize, bool, f64, f64, bool), sub_dt: f64, reactions: &mut Vec<ReactionTerms>| {
            let (pi, in_enc, o2_access, airflow, made) = pl;
            let fluid_power_w = if sim.assemblies[ai]
                .joints
                .iter()
                .any(|j| matches!(j.dof, soc_objects::JointDof::Revolute { .. }))
            {
                let area = sim.assemblies[ai]
                    .parts
                    .iter()
                    .map(|p| f64::from(p.geom.length_m * p.geom.width_m))
                    .fold(0.0f64, f64::max);
                sim.region.river_power_w(pi, area)
            } else {
                0.0
            };
            let asm = &mut sim.assemblies[ai];
            let patch = &mut sim.region.patches[pi];
            // 1. Passive Exergetic Port-Hamiltonian ports (thermal joints, waterwheel torque, contact Gibbs chemistry).
            if asm.parts.len() >= 2 || fluid_power_w > 0.0 || asm.max_temp_k() > 500.0 {
                let port_rep = step_assembly_ports(asm, patch.air.o2_kg * 0.25, fluid_power_w, sub_dt);
                if port_rep.gas.kind.is_some() {
                    patch.air.o2_kg = (patch.air.o2_kg + port_rep.gas.delta_o2_kg).max(0.0);
                    patch.air.co2_kg += port_rep.gas.delta_co2_kg;
                    patch.ground.soil_water_kg += port_rep.gas.delta_h2o_kg;
                    patch.air.inert_kg += port_rep.gas.delta_n2_kg;
                    patch.air.smoke_kg += port_rep.gas.delta_soot_kg;
                    patch.sync();
                }
                if port_rep.fluid_shaft_power_w > 0.0 {
                    // External river kinetic work entering the shaft is booked cleanly into energy boundary!
                    sim.energy_ledger.add_boundary_j(port_rep.fluid_shaft_power_w * sub_dt);
                    sim.capabilities.max_mechanical_power_w = sim
                        .capabilities
                        .max_mechanical_power_w
                        .max(port_rep.fluid_shaft_power_w as f32);
                }
            }
            // 2. Passive Sparse MNA electrical & dipole EM island solve (O(0) on non-electrical assemblies).
            if has_electrical_activity(asm) {
                let mna_rep = solve_mna_island(asm, sub_dt, &[]);
                if mna_rep.max_voltage_v > 0.05 {
                    sim.capabilities.max_controlled_voltage_v =
                        sim.capabilities.max_controlled_voltage_v.max(mna_rep.max_voltage_v);
                    sim.capabilities.max_controlled_current_a =
                        sim.capabilities.max_controlled_current_a.max(mna_rep.max_current_a);
                }
                if mna_rep.galvanic_power_w > 0.0 {
                    sim.energy_ledger.add_boundary_j(mna_rep.galvanic_power_w * sub_dt);
                }
                if let Some(em) = mna_rep.emission {
                    let asm_id = asm.instance_id;
                    let now_s = sim.time.elapsed_s;
                    sim.region.waves.emit_em(soc_world::EmWavePacket {
                        origin: em.origin,
                        freq_hz: em.freq_hz,
                        tx_power_w: em.tx_power_w,
                        dipole_length_m: em.dipole_length_m,
                        modulation_bits: em.modulation_bits,
                        emitted_s: now_s,
                        source_assembly: asm_id,
                    });
                }
            }
            // 3. Per-part condition, sintering, fire, and in-part carbothermic reduction.
            let patch = &mut sim.region.patches[pi];
            for part in sim.assemblies[ai].parts.iter_mut() {
                let por_before = part.geom.porosity_0_1;
                let out = update_part_condition(part, patch, in_enc, sub_dt, decay, table);
                if made && part.geom.porosity_0_1 < por_before * 0.5 && part.geom.hollow_vol_m3 >= 0.001 && part.temp_k > 700.0 {
                    fired_vessel = true;
                }
                reactions.extend(out.reactions);
                if part.burning || part.temp_k >= 400.0 {
                    let f = step_part_fire(part, patch, o2_access, airflow, sub_dt, table);
                    reactions.extend(f.reactions);
                }
                if part.temp_k > 750.0 && part.matter.elem_kg[soc_matter::Element::C as usize] > 1e-6 {
                    reactions.extend(step_reduction(part, None, patch, sub_dt, table));
                }
            }
            // 4. Physical weathering of 16×16 SurfaceMarkGrid (rain washes pigment; stone grooves endure).
            let primary_hard = sim.assemblies[ai].primary_part().map_or(2.0, |p| p.props().hardness_mohs);
            if let Some(grid) = &mut sim.assemblies[ai].surface_marks {
                grid.weather(
                    patch.air.rain_mm_hr,
                    patch.air.wind_speed_m_s(),
                    primary_hard,
                    in_enc,
                    (sub_dt / 86_400.0) as f32,
                );
            }
        };

        // Cold objects use a single analytical step for `upto - t` (exact pairwise thermal
        // relaxation + bounded hygroscopic/decay rates — avoids 24x redundant 3600s substeps).
        for &(ai, pl) in &place_map {
            let is_fine = fine_set.binary_search(&ai).is_ok();
            let upto = if is_fine { step_start } else { now };
            let t = self.assemblies[ai].weathered_s.min(upto);
            let catchup = upto - t;
            if catchup > 1e-9 {
                step_one(self, ai, pl, catchup, &mut reactions);
            }
            self.assemblies[ai].weathered_s = if is_fine { now } else { upto };
        }
        if fine_set.is_empty() {
            self.observe_fires(&[], dt_s);
        } else {
            let fine_places: SmallVec<[(usize, ObjectPlace); 32]> = fine_set
                .iter()
                .map(|&ai| {
                    let k = place_map.binary_search_by_key(&ai, |&(idx, _)| idx).expect("fine in place_map");
                    place_map[k]
                })
                .collect();
            let n_sub = (dt_s / HOT_SUBSTEP_S).ceil().max(1.0) as usize;
            let sub_dt = dt_s / n_sub as f64;
            for _ in 0..n_sub {
                for &(ai, pl) in &fine_places {
                    step_one(self, ai, pl, sub_dt, &mut reactions);
                }
                self.observe_fires(&fine_set, sub_dt);
                // Within each warm assembly.
                for &i in &warm {
                    let parts = &mut self.assemblies[i].parts;
                    for b in 1..parts.len() {
                        for a in 0..b {
                            let (left, right) = parts.split_at_mut(b);
                            exchange_parts(&mut left[a], &mut right[0], sub_dt);
                        }
                    }
                }
                // Between touching assemblies.
                for &(i, j) in &pairs {
                    let key = if warm.binary_search(&i).is_ok() { i } else { j };
                    let k = place_map.binary_search_by_key(&key, |&(idx, _)| idx).expect("pair in place_map");
                    let pi = place_map[k].1.0;
                    let (lo, hi) = self.assemblies.split_at_mut(j);
                    let a = &mut lo[i];
                    let b = &mut hi[0];
                    let patch = &mut self.region.patches[pi];
                    for pa in a.parts.iter_mut() {
                        for pb in b.parts.iter_mut() {
                            exchange_parts(pa, pb, sub_dt);
                            if pa.temp_k > 700.0 || pb.temp_k > 700.0 {
                                reactions.extend(step_reduction(pa, Some(pb), patch, sub_dt, table));
                                reactions.extend(step_reduction(pb, Some(pa), patch, sub_dt, table));
                            }
                        }
                    }
                }
            }
        }
        self.book_all(reactions);
        if fired_vessel && self.capabilities.first_fired_vessel_day.is_none() {
            self.record_physical_first("First fired hollow vessel", None, |c, d| c.first_fired_vessel_day = Some(d));
        }
    }

    // ------------------------------------------------------------------------------------------
    // Stage 3
    // ------------------------------------------------------------------------------------------

    #[inline(never)]
    fn stage3_bodies(&mut self, dts: &[f64], table: &MaterialTable, due_count: usize) {
        let has_grid = self.action_objects.is_some();
        let living: Vec<(AgentId, WorldPos)> = if has_grid {
            Vec::new()
        } else {
            self.humans.iter().filter(|h| h.alive).map(|h| (h.id, h.pos)).collect()
        };

        // Infants ride with their living mother using O(1) ID-hint lookup (zero O(N^2) scan).
        if self.births_cum > 0 || self.humans.iter().any(|h| h.guardian.is_some()) {
            for (idx, &dt_i) in dts.iter().enumerate() {
                if dt_i > 0.0 && self.humans[idx].alive && self.humans[idx].is_infant()
                    && let Some(mom_id) = self.humans[idx].guardian.or(self.humans[idx].parent_a)
                {
                    let fast = mom_id.raw().saturating_sub(1) as usize;
                    let mpos = if self.humans.get(fast).is_some_and(|m| m.alive && m.id == mom_id) {
                        Some(self.humans[fast].pos)
                    } else {
                        self.humans.iter().find(|m| m.alive && m.id == mom_id).map(|m| m.pos)
                    };
                    if let Some(mpos) = mpos {
                        self.humans[idx].pos = mpos;
                    }
                }
            }
        }

        // Pre-collect living unhabituated predators (via continuous FaunaNeuralReflex), shelters, and warm loose objects ONCE.
        let active_predators: SmallVec<[(WorldPos, f32); 16]> = self
            .ecology
            .animals
            .iter()
            .filter(|a| !a.dead && a.is_predator && a.reflex.calm_trust_0_1() < 0.5)
            .map(|a| (a.pos, a.genome.aggression_0_1()))
            .collect();
        type ShelterEntry = (WorldPos, (f32, f32, f32));
        let shelter_enclosures: SmallVec<[ShelterEntry; 16]> = self
            .assemblies
            .iter()
            .filter(|a| a.holder.is_none())
            .filter_map(|a| {
                let c = a.cavity.filter(|c| c.can_shelter_person())?;
                Some((a.pos, (c.insulation_r, c.overhead_cover_0_1, c.lateral_enclosure_0_1)))
            })
            .collect();
        let warm_loose_ids: SmallVec<[(AssemblyId, WorldPos); 16]> = self
            .assemblies
            .iter()
            .filter(|a| a.holder.is_none() && a.max_temp_k() >= 330.0)
            .map(|a| (a.instance_id, a.pos))
            .collect();
        let mut forage = if due_count >= 256 {
            ForageSearch::WatchForDepletion
        } else {
            ForageSearch::Grid
        };
        let mut near_h: Vec<u32> = Vec::new();
        let mut nearby_warm: SmallVec<[usize; 16]> = SmallVec::new();

        for (idx, &dt_s) in dts.iter().enumerate() {
            if !self.humans[idx].alive || dt_s <= 0.0 {
                continue;
            }
            let dt_days = (dt_s / 86_400.0) as f32;
            let id = self.humans[idx].id;
            let pos = self.humans[idx].pos;
            self.humans[idx].age_days += dt_s / 86_400.0;
            self.humans[idx].since_meal_s += dt_s;
            self.humans[idx].last_work_j = 0.0;
            let pi = self.region.patch_index_at_pos(pos.x_m, pos.y_m);

            // --- Surroundings ---
            let enc = if shelter_enclosures.is_empty() {
                None
            } else {
                best_enclosure_near(shelter_enclosures.iter().copied(), pos)
            };
            let sheltered = enc.is_some();
            if sheltered && self.capabilities.first_enclosed_shelter_day.is_none() {
                self.record_physical_first("First person inside an enclosed shelter", Some(id), |c, d| {
                    c.first_enclosed_shelter_day = Some(d);
                });
            }
            let (wind, rain) = {
                let p = &self.region.patches[pi];
                (f64::from(p.air.wind_speed_m_s()), p.air.rain_mm_hr)
            };
            let wind = if sheltered { 0.0 } else { wind };
            let wet = rain > 0.5 && enc.is_none_or(|e| e.1 < 0.5);
            let touching = if touch::seeks_warmth(&self.humans[idx]) {
                near_h.clear();
                if let Some(objects) = &self.action_objects {
                    objects.human_grid.query_radius(pos.x_m, pos.y_m, 4.0, &mut near_h);
                } else {
                    near_h.extend(0..self.humans.len() as u32);
                }
                touch::touching(&self.humans, idx, near_h.iter().map(|&i| i as usize))
            } else {
                touch::Touching::new()
            };
            let bare = touch::bare_share(&self.humans[idx], &touching);
            let shelter_r = enc.map_or(0.0, |e| f64::from(e.0) * 0.5);
            let held = self.held_indices(id);
            // Wearable protection comes strictly from assemblies attached to SkinZones (never held items!).
            let (cover_r, cover_frac, wind_block, rain_block) = self.humans[idx].anatomy.effective_skin_protection();
            let eff_wind = wind * (1.0 - wind_block);
            let eff_wet = wet && rain_block < 0.65;

            // --- Reflexes BEFORE coupled digestion/metabolism: a person carrying food or water
            // in hand mouths/sips during the interval so digestion offsets multi-hour metabolic burn.
            // Calm sleep-island members waking from a multi-day LIQSS horizon (>= 2 days) also
            // draw their interval's real foraging & hydration directly from local plants and surface
            // water (100% mass- & energy-conserving, zero scrap assembly proliferation). ---
            self.reflex_mouthing(idx, &held, dt_s, table);
            if dt_s >= 2.0 * 86_400.0 && !self.humans[idx].is_infant() {
                self.sleep_island_sustain(idx, dt_s, table, &mut forage);
            }

            // --- Metabolism, zero-alloc exact coupled ODE thermoregulation, breath/sweat, air exchange ---
            {
                let h = &self.humans[idx];
                let size = h.size_factor();
                let mut basal_w = crate::human::BASAL_POWER_W * size.powf(0.75) * (1.0 + 0.3 * f64::from(h.illness_load_0_1));
                if h.pregnant_days.is_some() {
                    basal_w *= 1.15;
                }
                let insensible_kg_s = 0.9 / 86_400.0 * size;
                let patch = &mut self.region.patches[pi];
                let h = &mut self.humans[idx];
                body::step_thermal_coupled_into_ledger(
                    h,
                    patch,
                    &mut self.mass_ledger,
                    eff_wind,
                    eff_wet,
                    cover_r,
                    cover_frac,
                    shelter_r,
                    bare,
                    basal_w,
                    insensible_kg_s,
                    dt_s,
                    table,
                );
                h.anatomy.update_skin_thermal(
                    h.body_temp_k,
                    patch.air.temp_k,
                    if sheltered { 0.0 } else { rain },
                    dt_days,
                );
            }
            for &(other, area_m2) in &touching {
                let [h, other] = self.humans.get_disjoint_mut([idx, other]).expect("two different people");
                touch::share_warmth(h, other, area_m2, eff_wet, dt_s, table);
            }
            {
                let patch = &mut self.region.patches[pi];
                let h = &mut self.humans[idx];
                let (_, nw) = h.nominal_kg();
                if h.water_kg > nw {
                    let excess = (h.water_kg - nw) * (dt_s / 3600.0).min(1.0);
                    body::excrete_water(h, patch, excess, table);
                }
            }

            // Radiant warmth of nearby fires and hot objects; held objects by contact; molten lava hazards.
            let mut burn_pain = if self.region.patches[pi].ground.lava_kg > 10.0 {
                1.0f32
            } else {
                0.0f32
            };
            let held_after = self.held_indices(id);
            let h_temp = self.humans[idx].body_temp_k;
            nearby_warm.clear();
            if !warm_loose_ids.is_empty() {
                for &(aid, apos) in &warm_loose_ids {
                    if apos.distance_2d_m(pos) <= 3.0
                        && let Some(ai) = self.assembly_index(aid)
                    {
                        nearby_warm.push(ai);
                    }
                }
            }
            let has_warm_loose = !nearby_warm.is_empty();
            nearby_warm.extend(held_after.iter().copied());
            if has_warm_loose && nearby_warm.len() > 1 {
                nearby_warm.sort_unstable();
                nearby_warm.dedup();
            }
            for &ai in &nearby_warm {
                let is_held = self.assemblies[ai].holder == Some(id);
                if !is_held && self.assemblies[ai].max_temp_k() < 330.0 {
                    continue;
                }
                for part in self.assemblies[ai].parts.iter_mut() {
                    if is_held && (part.temp_k - h_temp).abs() < 3.0 && part.temp_k < 330.0 {
                        continue;
                    }
                    let g = if is_held {
                        0.5 + 5.0 * part.surface_area_m2().min(0.1)
                    } else {
                        let t = f64::from(part.temp_k);
                        let tb = f64::from(self.humans[idx].body_temp_k);
                        let h_rad = 0.9 * 5.67e-8 * (t * t + tb * tb) * (t + tb);
                        h_rad * part.surface_area_m2() * 0.2
                    };
                    body::exchange_with_part(&mut self.humans[idx], part, g, dt_s, table);
                    if is_held && part.temp_k > 330.0 {
                        burn_pain = burn_pain.max((part.temp_k - 330.0) / 200.0);
                    }
                }
            }
            if burn_pain > 0.0 {
                let h = &mut self.humans[idx];
                let p = burn_pain.min(1.0);
                h.anatomy.right_manipulator.apply_trauma(p * 0.14, 0.0);
                h.anatomy.skin_zone_mut(SkinZone::Arms).wound_0_1 =
                    (h.anatomy.skin_zone(SkinZone::Arms).wound_0_1 + p * 0.10).min(1.0);
                h.anatomy.torso_organs.organ_function_0_1 =
                    (h.anatomy.torso_organs.organ_function_0_1 - p * 0.02).max(0.0);
                h.sync_anatomy_scalars();
            }

            // Atmospheric smog & toxic fallout respiratory/systemic harm.
            {
                let smog_ppm = self.region.patches[pi].air.smog_ppm;
                let fallout = self.region.patches[pi].ground.toxic_fallout_0_1;
                if smog_ppm > 80.0 || fallout > 0.05 {
                    let smog_dose = ((smog_ppm - 80.0).max(0.0) / 400.0).min(1.5) * 0.025 * dt_days;
                    let fallout_dose = fallout * 0.06 * dt_days;
                    let h = &mut self.humans[idx];
                    h.anatomy.torso_organs.organ_function_0_1 =
                        (h.anatomy.torso_organs.organ_function_0_1 - smog_dose - fallout_dose).max(0.0);
                    h.fatigue_0_1 = (h.fatigue_0_1 + (smog_dose + fallout_dose) * 0.8).min(1.0);
                    h.sync_anatomy_scalars();
                }
            }

            // --- Nursing and pregnancy ---
            self.nurse_and_gestate(idx, dt_s, table);

            // --- 8-Compartment Adaptive Epitope Immunity & Organ Function ---
            {
                let virulence = self.config.ecology.pathogen_virulence;
                let patch_o2_frac = {
                    let a = &self.region.patches[pi].air;
                    let tot = (a.inert_kg + a.o2_kg + a.co2_kg + a.water_vapor_kg).max(1.0);
                    (a.o2_kg / tot) as f32
                };
                let h = &mut self.humans[idx];
                let tissue_ratio = h.tissue_ratio();
                let water_ratio = h.water_ratio();
                let nutrition = (tissue_ratio as f32).clamp(0.3, 1.0);
                let immune_dmg = if !h.anatomy.circulatory_immune.active_infections.is_empty()
                    || h.anatomy.circulatory_immune.toxin_load_0_1 > 0.0
                    || h.anatomy.circulatory_immune.sepsis_0_1 > 0.0
                {
                    h.anatomy.circulatory_immune.step_immune(
                        h.traits.disease_resistance,
                        nutrition,
                        h.body_temp_k,
                        virulence,
                        dt_days,
                    )
                } else {
                    0.0
                };
                h.anatomy.update_organ_function(
                    tissue_ratio,
                    water_ratio,
                    h.body_temp_k,
                    patch_o2_frac,
                    immune_dmg,
                    dt_days,
                );
                h.sync_anatomy_scalars();
                // Tiredness eases slowly even awake, faster when resting (Rest operator).
                h.fatigue_0_1 = (h.fatigue_0_1 - 0.05 * dt_days).max(0.0);
            }

            // --- Predators ---
            let mut predator_fear = 0.0f32;
            let near_fire = self.region.patches[pi].active_fire_temp_k > 450.0;
            for &(apos, agg) in &active_predators {
                let dist = pos.distance_2d_m(apos);
                if dist < 24.0 {
                    predator_fear = predator_fear.max((1.0 - (dist as f32 / 24.0)).clamp(0.0, 1.0));
                    let h = &mut self.humans[idx];
                    if dist < 6.0
                        && !sheltered
                        && !near_fire
                        && h.rng.next_f32() < 0.06 * self.config.ecology.predator_density * dt_days
                    {
                        let torso_armor = h.anatomy.skin_zone(SkinZone::Torso).armor_mohs;
                        let mitigation = (1.0 / (1.0 + 0.18 * torso_armor)).clamp(0.25, 1.0);
                        let dmg = 0.30 * agg * mitigation;
                        let hit_limb = h.rng.next_usize(3);
                        match hit_limb {
                            0 => h.anatomy.left_manipulator.apply_trauma(dmg * 0.9, dmg * 0.3),
                            1 => h.anatomy.right_manipulator.apply_trauma(dmg * 0.9, dmg * 0.3),
                            _ => h.anatomy.legs_locomotion.apply_trauma(dmg * 0.9, dmg * 0.35),
                        }
                        h.anatomy.skin_zone_mut(SkinZone::Torso).wound_0_1 =
                            (h.anatomy.skin_zone(SkinZone::Torso).wound_0_1 + dmg * 0.5).min(1.0);
                        h.anatomy.torso_organs.organ_function_0_1 =
                            (h.anatomy.torso_organs.organ_function_0_1 - dmg).max(0.0);
                        h.sync_anatomy_scalars();
                        if h.health_0_1 <= 0.0 {
                            h.death_cause = Some(DeathCause::Wildlife);
                        }
                    }
                }
            }

            // --- Raw 8-channel Interoception from 8-compartment anatomy (ZERO leaked goals!) ---
            let held_food_j: f64 = held_after
                .iter()
                .map(|&ai| self.assemblies[ai].parts.iter().map(|p| edible_energy_j(p, table)).sum::<f64>())
                .sum();
            let held_water_kg: f64 = held_after
                .iter()
                .map(|&ai| self.assemblies[ai].parts.iter().map(PhysicalPart::free_liquid_kg).sum::<f64>())
                .sum();
            let h = &mut self.humans[idx];
            let illness = h.illness_load_0_1;
            let size = h.size_factor();
            let energy_deficit = ((1.0 - h.fed_ratio(table)) / 0.06).clamp(0.0, 1.0) as f32;
            let hydration_deficit = ((1.0 - h.water_ratio()) / 0.08).clamp(0.0, 1.0) as f32;
            let thermal_cold_error = ((309.85 - h.body_temp_k) / 2.5).clamp(0.0, 1.0);
            let thermal_heat_error = ((h.body_temp_k - 311.5) / 3.5).clamp(0.0, 1.0);
            let oxygen_stress = ((0.92 - h.anatomy.circulatory_immune.blood_o2_0_1) / 0.25).clamp(0.0, 1.0);
            let daily_need_j = crate::human::BASAL_POWER_W * 1.5 * 86_400.0 * size.powf(0.75);
            let reserve_days = (f64::from(h.energy_kcal) * 4184.0 + held_food_j) / daily_need_j;
            let food_sec = (reserve_days / 30.0).clamp(0.0, 1.0) as f32;
            let water_sec = ((f64::from(h.water_liters) + held_water_kg) / 6.0).clamp(0.0, 1.0) as f32;
            let shelter_sec = if sheltered || near_fire || thermal_cold_error < 0.05 { 1.0 } else { 0.45 };
            let surplus = ((food_sec * 0.45 + water_sec * 0.30 + shelter_sec * 0.25)
                * (1.0 - predator_fear * 0.7)
                * (1.0 - illness * 0.6))
                .clamp(0.0, 1.0);
            let social_affiliation_drive = (0.35 + 0.55 * surplus * (1.0 - predator_fear)).clamp(0.0, 1.0);
            h.intero = Interoception {
                energy_deficit,
                hydration_deficit,
                thermal_cold_error,
                thermal_heat_error,
                nociceptive_pain: h.injury_0_1,
                fatigue: h.fatigue_0_1,
                oxygen_stress,
                social_affiliation_drive,
                threat_arousal: predator_fear,
                surplus_margin: surplus,
            };
        }
        self.compact_tombstones();

        // Peer familiarity from physical proximity using O(1) FlatSpatialGrid (capped at nearest 8 peers).
        let mut nearby_humans: Vec<u32> = Vec::new();
        for (idx, &dt_s) in dts.iter().enumerate() {
            if !self.humans[idx].alive || dt_s <= 0.0 || dt_s >= 2.0 * 86_400.0 {
                continue;
            }
            let dt_days = (dt_s / 86_400.0) as f32;
            let my_id = self.humans[idx].id;
            let my_pos = self.humans[idx].pos;
            if let Some(objects) = &self.action_objects {
                nearby_humans.clear();
                objects.human_grid.query_radius(my_pos.x_m, my_pos.y_m, 30.0, &mut nearby_humans);
                if nearby_humans.len() > 12 {
                    nearby_humans.select_nth_unstable(12);
                    nearby_humans[..12].sort_unstable();
                } else {
                    nearby_humans.sort_unstable();
                }
                let mut peers: SmallVec<[AgentId; 8]> = SmallVec::new();
                for &other_idx in nearby_humans.iter().take(12) {
                    let o = &self.humans[other_idx as usize];
                    if o.id != my_id && o.alive {
                        peers.push(o.id);
                        if peers.len() >= 8 {
                            break;
                        }
                    }
                }
                let h = &mut self.humans[idx];
                for other_id in peers {
                    h.mind.peers.touch(other_id, 0.0, 0.002 * dt_days);
                }
            } else {
                let h = &mut self.humans[idx];
                let mut seen = 0usize;
                for &(other_id, other_pos) in &living {
                    if other_id != h.id && h.pos.distance_2d_m(other_pos) < 30.0 {
                        h.mind.peers.touch(other_id, 0.0, 0.002 * dt_days);
                        seen += 1;
                        if seen >= 8 {
                            break;
                        }
                    }
                }
            }
        }
    }

    /// Physically attach an assembly onto a human [`SkinZone`] as a wearable garment.
    /// Thermal, wind, rain, and armor protection derive strictly from the attached parts' geometry
    /// and material properties (replacing the held-item `clothing()` heuristic!).
    pub fn attach_garment(&mut self, human_idx: usize, zone: SkinZone, asm_idx: usize) -> bool {
        if human_idx >= self.humans.len() || !self.humans[human_idx].alive || asm_idx >= self.assemblies.len() {
            return false;
        }
        let agent_id = self.humans[human_idx].id;
        let pos = self.humans[human_idx].pos;
        let a = &self.assemblies[asm_idx];
        let reachable = a.holder == Some(agent_id)
            || (!a.is_carried_or_worn() && a.pos.distance_2d_m(pos) <= REACH_M);
        if !reachable || a.parts.is_empty() {
            return false;
        }
        // Detach any existing garment on that zone first so it drops cleanly to the ground.
        if self.humans[human_idx].anatomy.skin_zone(zone).worn_assembly.is_some() {
            self.detach_garment(human_idx, zone);
        }
        let aid = self.assemblies[asm_idx].instance_id;
        let old_holder = self.assemblies[asm_idx].holder.take();
        if let Some(objects) = &mut self.action_objects {
            if let Some(h) = old_holder {
                objects.remove_held(h, aid);
            } else {
                let pi = self.region.patch_index_at_pos(self.assemblies[asm_idx].pos.x_m, self.assemblies[asm_idx].pos.y_m);
                objects.remove_loose(pi, aid);
            }
        }
        self.assemblies[asm_idx].worn_by = Some((agent_id, zone));
        self.assemblies[asm_idx].pos = pos;
        let metrics = evaluate_garment_protection(&self.assemblies[asm_idx], zone);
        self.humans[human_idx].anatomy.skin_zone_mut(zone).apply_garment(aid, metrics);
        self.dirty_hasher.mark_dirty(18);
        self.dirty_hasher.mark_dirty(19);
        true
    }

    /// Physically remove a worn garment from `zone`, placing it loose at the wearer's feet.
    pub fn detach_garment(&mut self, human_idx: usize, zone: SkinZone) -> Option<usize> {
        if human_idx >= self.humans.len() {
            return None;
        }
        let aid = self.humans[human_idx].anatomy.skin_zone(zone).worn_assembly?;
        let pos = self.humans[human_idx].pos;
        self.humans[human_idx].anatomy.skin_zone_mut(zone).clear_garment();
        let ai = self.assembly_index(aid)?;
        self.assemblies[ai].worn_by = None;
        self.assemblies[ai].holder = None;
        self.assemblies[ai].pos = pos;
        if let Some(objects) = &mut self.action_objects {
            let pi = self.region.patch_index_at_pos(pos.x_m, pos.y_m);
            objects.insert_loose(pi, aid);
        }
        self.dirty_hasher.mark_dirty(18);
        self.dirty_hasher.mark_dirty(19);
        Some(ai)
    }

    /// Exact mass- and energy-conserving sustenance for a calm sleep-island human waking from a
    /// multi-day LIQSS horizon (`dt_s >= 2 days`): drinks real local surface water and gathers real
    /// edible harvest from nearby bearing plants into the gut before coupled digestion/metabolism.
    fn sleep_island_sustain(&mut self, idx: usize, dt_s: f64, table: &MaterialTable, forage: &mut ForageSearch) {
        let dt_days = dt_s / 86_400.0;
        let pos = self.humans[idx].pos;
        let size = self.humans[idx].size_factor();
        let (nt, nw) = self.humans[idx].nominal_kg();

        // 1. Local hydration via expanding ring around the human's own patch (finds nearby river/lake
        // in O(ring^2) instead of scanning all 1,500 patches in SIGHT_M).
        let pi_here = self.region.patch_index_at_pos(pos.x_m, pos.y_m);
        let air_k = f64::from(self.region.patches[pi_here].air.temp_k);
        let heat_sweat_kg_day = ((air_k - 301.0).max(0.0) * 0.25).min(2.5);
        let want_w = ((nw - self.humans[idx].water_kg).max(0.0) + (1.05 + heat_sweat_kg_day) * dt_days * size).min(48.0);
        if want_w > 0.05 {
            let min_w = want_w.max(2.0);
            let mut found_pi: Option<usize> = None;
            let g0 = &self.region.patches[pi_here].ground;
            if g0.standing_water_kg + g0.flowing_water_kg > min_w {
                found_pi = Some(pi_here);
            } else {
                let (cx, cy) = self.region.world_to_grid(pos.x_m, pos.y_m);
                let lim = self.region.size.saturating_sub(1);
                let max_r = ((crate::operators::SIGHT_M / self.region.patch_size_m).ceil() as u16).min(lim);
                'ring_search: for r in 1..=max_r {
                    let x0 = cx.saturating_sub(r);
                    let x1 = (cx + r).min(lim);
                    let y0 = cy.saturating_sub(r);
                    let y1 = (cy + r).min(lim);
                    for gx in x0..=x1 {
                        for gy in [y0, y1] {
                            let pi = self.region.patch_index(gx, gy);
                            let g = &self.region.patches[pi].ground;
                            if g.standing_water_kg + g.flowing_water_kg > min_w {
                                found_pi = Some(pi);
                                break 'ring_search;
                            }
                        }
                    }
                    for gy in (y0 + 1)..y1 {
                        for gx in [x0, x1] {
                            let pi = self.region.patch_index(gx, gy);
                            let g = &self.region.patches[pi].ground;
                            if g.standing_water_kg + g.flowing_water_kg > min_w {
                                found_pi = Some(pi);
                                break 'ring_search;
                            }
                        }
                    }
                }
            }
            if let Some(wpi) = found_pi {
                body::drink_from_patch(&mut self.humans[idx], &mut self.region.patches[wpi], want_w, table);
            }
        }

        // 2. Energy-exact local foraging from nearby bearing edible plants (progressive radius avoids wide grid scans).
        let e_t = crate::human::tissue_energy_j_per_kg(table).max(1.0);
        let cold_mult = 1.0 + ((295.0 - air_k).max(0.0) / 14.0).min(2.5);
        let expected_burn_j = crate::human::BASAL_POWER_W * size.powf(0.75) * cold_mult * dt_s * 1.1;
        let tissue_deficit_j = (nt * 1.02 - self.humans[idx].tissue_kg).max(0.0) * e_t;
        let mut need_assim_j = (expected_burn_j + tissue_deficit_j).min(240.0e6);
        let max_forage_r = (crate::operators::SIGHT_M * 2.2).min(f64::from(self.region.size) * self.region.patch_size_m * 0.65);
        for _ in 0..8 {
            if need_assim_j <= 0.5e6 {
                break;
            }
            let Some(pli) = forage.nearest(&self.ecology, table, pos, max_forage_r) else {
                break;
            };
            let mat = self.ecology.plants[pli].harvest_mat_id;
            let props = &table.get(mat).props;
            let assim_j_per_kg = (f64::from(props.bio_utility).clamp(0.1, 1.0)
                * chem::chemical_energy_j_per_kg(props)
                * crate::human::ASSIMILATION)
                .max(1.0e5);
            let want_kg = (need_assim_j / assim_j_per_kg).min(24.0);
            let take_kg = want_kg.min(self.ecology.plants[pli].harvest_kg - 0.02).max(0.0);
            if take_kg <= 0.02 {
                break;
            }
            self.ecology.plants[pli].harvest_kg -= take_kg;
            let p_pi = self.region.patch_index_at_pos(self.ecology.plants[pli].pos.x_m, self.ecology.plants[pli].pos.y_m);
            soc_world::record_harvest_exhaustion(&mut self.region.patches[p_pi], take_kg);
            let c_spec = chem::specific_heat_j_kg_k(props);
            let q = crate::operators::heat_from_patch(self, pi_here, take_kg * c_spec);
            let meal = self.eat_food_with_room(idx, pi_here, &[(mat, take_kg)], 0.0, q, 0.0, take_kg, table);
            need_assim_j = (need_assim_j - meal.food_energy_j * crate::human::ASSIMILATION).max(0.0);
        }
    }

    /// Newborn-level reflexes (PRD 5.4): a hungry person mouths soft things in hand and swallows
    /// what they can bite; a thirsty one sips liquid held in hand. Over multi-day LIQSS sleep
    /// intervals, consumption distributes continuously across the interval so held rations offset
    /// metabolism before digestion runs.
    fn reflex_mouthing(&mut self, idx: usize, held: &[usize], dt_s: f64, table: &MaterialTable) {
        let dt_days = (dt_s / 86_400.0).max(1.0 / 24.0);
        let distributed_room = if dt_s > 28_800.0 {
            self.humans[idx].gut_room_kg().max((1.8 * dt_days).min(9.0))
        } else {
            self.humans[idx].gut_room_kg()
        };
        let hungry = (self.humans[idx].fed_ratio(table) < 1.02 || dt_s >= 43_200.0) && distributed_room > 0.05;
        let thirsty = self.humans[idx].water_ratio() < 0.98 || dt_s >= 43_200.0;
        if !hungry && !thirsty {
            return;
        }
        let pos = self.humans[idx].pos;
        let pi = self.region.patch_index_at_pos(pos.x_m, pos.y_m);
        let mut remaining_bite = (1.6 * dt_days).clamp(0.4, 8.0).min(distributed_room);
        let sip_budget_kg = (2.5 * dt_days).clamp(0.5, 12.0);
        for &ai in held {
            if thirsty {
                let mut exposed: Option<MicrobePopulation> = None;
                self.check_for_pruning(ai);
                if let Some(part) = self.assemblies[ai].parts.iter_mut().find(|p| p.free_liquid_kg() > 0.0) {
                    let drank = body::drink_from_part(&mut self.humans[idx], part, sip_budget_kg, table);
                    if drank > 0.0 && part.microbes.load_0_1 > 0.35 {
                        exposed = Some(part.microbes);
                    }
                }
                if let Some(pm) = exposed {
                    self.expose_human_microbe(idx, pm.genome, pm.load_0_1);
                }
            }
            if hungry && remaining_bite > 0.02 {
                let Some(slot) = self.assemblies[ai]
                    .parts
                    .iter()
                    .position(|p| p.dry_kg() > 0.0 && body::chewable(&p.effective_props(table)))
                else {
                    continue;
                };
                if body::tastes_bitter(&self.assemblies[ai].parts[slot], table) {
                    // Spit it out and let go of it.
                    self.set_holder(ai, None);
                    continue;
                }
                self.check_for_pruning(ai);
                let part = &mut self.assemblies[ai].parts[slot];
                let taken_kg = remaining_bite.min(part.total_kg());
                let frac = (taken_kg / part.total_kg().max(1e-9)).min(1.0);
                let microbes = part.microbes;
                let slice = part.take_fraction(frac);
                self.eat_food_slice_with_room(idx, pi, slice, microbes, remaining_bite, table);
                remaining_bite = (remaining_bite - taken_kg).max(0.0);
                if remaining_bite <= 0.02 {
                    break;
                }
            }
        }
        self.prune_empty_assemblies_deferred();
    }

    /// Swallow a conserved 24-element `PartSlice`, dropping indigestible waste to patch `loose_matter`.
    pub(crate) fn eat_food_slice(
        &mut self,
        idx: usize,
        pi: usize,
        slice: soc_objects::PartSlice,
        microbes: MicrobePopulation,
        table: &MaterialTable,
    ) -> body::Meal {
        let room = self.humans[idx].gut_room_kg();
        self.eat_food_slice_with_room(idx, pi, slice, microbes, room, table)
    }

    pub(crate) fn eat_food_slice_with_room(
        &mut self,
        idx: usize,
        pi: usize,
        slice: soc_objects::PartSlice,
        microbes: MicrobePopulation,
        room_kg: f64,
        table: &MaterialTable,
    ) -> body::Meal {
        let patch = &mut self.region.patches[pi];
        let meal = body::eat_slice_with_room(&mut self.humans[idx], slice, room_kg, table);
        patch.ground.add_loose_matter(&meal.waste_matter);
        if meal.toxic_dose > 0.0 {
            let h = &mut self.humans[idx];
            h.anatomy.ingest_toxin_dose(meal.toxic_dose);
            let harm = (meal.toxic_dose * 4.0).min(1.0) as f32;
            h.anatomy.torso_organs.organ_function_0_1 =
                (h.anatomy.torso_organs.organ_function_0_1 - harm * 0.5).max(0.0);
            h.sync_anatomy_scalars();
            if h.health_0_1 <= 0.0 {
                h.death_cause = Some(DeathCause::Illness);
            }
        }
        if microbes.load_0_1 > 0.40 {
            self.expose_human_microbe(idx, microbes.genome, microbes.load_0_1);
        }
        meal
    }

    /// Swallow food, book the digestion, drop waste, and apply toxins and microbial exposure.
    #[allow(clippy::too_many_arguments, dead_code)]
    pub(crate) fn eat_food(
        &mut self,
        idx: usize,
        pi: usize,
        food: &[(u16, f64)],
        water_kg: f64,
        heat_j: f64,
        microbe_load: f32,
        table: &MaterialTable,
    ) -> body::Meal {
        let room = self.humans[idx].gut_room_kg();
        self.eat_food_with_room(idx, pi, food, water_kg, heat_j, microbe_load, room, table)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn eat_food_with_room(
        &mut self,
        idx: usize,
        pi: usize,
        food: &[(u16, f64)],
        water_kg: f64,
        heat_j: f64,
        microbe_load: f32,
        room_kg: f64,
        table: &MaterialTable,
    ) -> body::Meal {
        let patch = &mut self.region.patches[pi];
        let meal = body::eat_with_room(&mut self.humans[idx], food, water_kg, heat_j, room_kg, table);
        for &(id, kg) in &meal.waste {
            patch.ground.add_deposit(id, kg);
        }
        if meal.toxic_dose > 0.0 {
            let h = &mut self.humans[idx];
            h.anatomy.ingest_toxin_dose(meal.toxic_dose);
            let harm = (meal.toxic_dose * 4.0).min(1.0) as f32;
            h.anatomy.torso_organs.organ_function_0_1 =
                (h.anatomy.torso_organs.organ_function_0_1 - harm * 0.5).max(0.0);
            h.sync_anatomy_scalars();
            if h.health_0_1 <= 0.0 {
                h.death_cause = Some(DeathCause::Illness);
            }
        }
        if microbe_load > 0.45 {
            let mut rng = SplitMix64::new(self.humans[idx].rng.next_u64());
            let g = MicrobeGenome::random_host_pathogen(
                &mut rng,
                TransmissionVector::Foodborne,
                self.config.ecology.pathogen_virulence,
            );
            self.expose_human_microbe(idx, g, microbe_load);
        }
        meal
    }

    /// Expose a human to a continuous-genome microbial strain with 32-bit surface epitope matching!
    pub fn expose_human_microbe(&mut self, idx: usize, mut genome: MicrobeGenome, dose_0_1: f32) -> bool {
        if idx >= self.humans.len() || !self.humans[idx].alive {
            return false;
        }
        let strength = (self.config.ecology.pathogen_virulence * self.config.ecology.pathogen_diversity.sqrt()).clamp(0.1, 3.0);
        let mut_rate = self.config.hazards.novel_pathogen_mutation_rate;
        let h = &mut self.humans[idx];
        if mut_rate > 1.0 && h.rng.next_f32() < ((mut_rate - 1.0) * 0.15).clamp(0.0, 0.5) {
            genome = genome.mutate(mut_rate, &mut h.rng);
        }
        let roll = h.rng.next_f32();
        let established = h.anatomy.circulatory_immune.expose_microbe(
            genome,
            (dose_0_1 * strength * 0.65).clamp(0.0, 1.0),
            h.traits.disease_resistance,
            roll,
        );
        if established {
            h.sync_anatomy_scalars();
        }
        established
    }

    fn nurse_and_gestate(&mut self, idx: usize, dt_s: f64, table: &MaterialTable) {
        let dt_days = dt_s / 86_400.0;
        // Pregnancy: the fetus grows out of the mother's tissue (a transfer within one body).
        if let Some(days) = self.humans[idx].pregnant_days {
            let h = &mut self.humans[idx];
            let d = (f64::from(days) + dt_days).min(280.0);
            h.pregnant_days = Some(d as f32);
            let target = 3.4 * 0.40 * (d / 270.0).powi(2);
            let grow = (target - h.fetus_kg).clamp(0.0, h.tissue_kg * 0.01);
            h.tissue_kg -= grow;
            h.fetus_kg += grow;
            h.sync(table);
        }
        // Nursing: an infant within reach of its mother draws milk (her tissue and water).
        if !self.humans[idx].is_infant() {
            return;
        }
        let Some(mom_id) = self.humans[idx].guardian.or(self.humans[idx].parent_a) else {
            return;
        };
        let my_pos = self.humans[idx].pos;
        let fast = mom_id.raw().saturating_sub(1) as usize;
        let mi = if self.humans.get(fast).is_some_and(|m| m.alive && m.id == mom_id) {
            fast
        } else {
            let Some(pos_i) = self.humans.iter().position(|m| m.alive && m.id == mom_id) else {
                return;
            };
            pos_i
        };
        if self.humans[mi].pos.distance_2d_m(my_pos) > REACH_M {
            return;
        }
        if self.humans[idx].guardian.is_some() {
            let food = self.held_indices(mom_id);
            self.reflex_mouthing(idx, &food, dt_s, table);
            return;
        }
        if self.humans[mi].sex != HumanSex::Female {
            return;
        }
        let (nt, _) = self.humans[idx].nominal_kg();
        let want_t = (nt * 1.05 - self.humans[idx].tissue_kg).max(0.0).min(0.12 * dt_days);
        let (mother_tissue, mother_floor, mother_water, mother_heat, mother_c) = {
            let m = &self.humans[mi];
            (m.tissue_kg, crate::human::STARVATION_FLOOR * m.nominal_kg().0, m.water_kg, m.heat_j, m.heat_capacity_j_k(table))
        };
        let give_t = want_t.min((mother_tissue - mother_floor - 0.5).max(0.0));
        let give_w = (0.7 * dt_days).min(mother_water * 0.01);
        if give_t <= 0.0 && give_w <= 0.0 {
            return;
        }
        let c_t = crate::human::tissue_specific_heat(table);
        let q = (give_t * c_t + give_w * chem::WATER_SPECIFIC_HEAT) * (mother_heat / mother_c.max(1e-9));
        {
            let m = &mut self.humans[mi];
            m.tissue_kg -= give_t;
            m.water_kg -= give_w;
            m.heat_j -= q;
            m.sync(table);
        }
        let inf = &mut self.humans[idx];
        inf.tissue_kg += give_t;
        inf.water_kg += give_w;
        inf.heat_j += q;
        inf.sync(table);
    }

    // ------------------------------------------------------------------------------------------
    // Stage 4
    // ------------------------------------------------------------------------------------------

    #[inline(never)]
    fn stage4_minds_parallel(&mut self, now_s: f64, dts: &[f64]) -> Vec<Option<(MotorAction, PerceptualField)>> {
        let constants = self.config.constants;
        let marked_items: SmallVec<[(WorldPos, [f32; 8]); 16]> = self
            .assemblies
            .iter()
            .filter_map(|a| {
                a.surface_marks
                    .as_ref()
                    .filter(|m| m.has_visible_marks())
                    .map(|m| (a.pos, m.extract_visual_features()))
            })
            .collect();
        let shelter_positions: SmallVec<[WorldPos; 16]> = self
            .assemblies
            .iter()
            .filter(|a| !a.is_carried_or_worn() && a.cavity.is_some_and(|c| c.can_shelter_person()))
            .map(|a| a.pos)
            .collect();
        let instrument_positions: SmallVec<[WorldPos; 32]> = self
            .assemblies
            .iter()
            .filter(|a| a.parts.len() >= 2 && a.creator_id.is_some())
            .map(|a| a.pos)
            .collect();
        let predator_positions: SmallVec<[WorldPos; 16]> = self
            .ecology
            .animals
            .iter()
            .filter(|a| !a.dead && a.is_predator && a.reflex.calm_trust_0_1() < 0.5)
            .map(|a| a.pos)
            .collect();
        let calm_fauna_positions: SmallVec<[WorldPos; 32]> = self
            .ecology
            .animals
            .iter()
            .filter(|a| !a.dead && !a.is_predator)
            .map(|a| a.pos)
            .take(32)
            .collect();
        let table = MaterialTable::builtin().expect("builtin 200-material table");

        let peer_snap: Vec<Peer> = self
            .humans
            .iter()
            .map(|h| (h.id, h.pos, h.alive && !h.is_infant(), h.intero.threat_arousal.max(h.injury_0_1)))
            .collect();
        let action_objects = self.action_objects.as_ref();
        let region = &self.region;
        let ecology = &self.ecology;
        let assemblies = &self.assemblies;
        let sky = &self.sky;
        let active_due = dts
            .iter()
            .zip(&self.humans)
            .filter(|&(&d, h)| d > 0.0 && h.alive && !h.is_infant())
            .count();
        let narrow = active_due >= 128 && action_objects.is_some_and(|objects| objects.peer_positions_current(&peer_snap));
        let use_parallel = self.threads > 1 && active_due >= 96;

        let bearing_to = |from: WorldPos, to: WorldPos| -> Bearing {
            let dx = to.x_m - from.x_m;
            let dy = to.y_m - from.y_m;
            Bearing {
                dir_rad: dy.atan2(dx) as f32,
                dist_m: dx.hypot(dy) as f32,
            }
        };

        let think_one = |(h, &d): (&mut HumanAgent, &f64)| -> Option<(MotorAction, PerceptualField)> {
            if !h.alive || h.is_infant() || d <= 0.0 || now_s - h.mind.last_think_s < 0.25 {
                return None;
            }
            if d >= 2.0 * 86_400.0 && h.intero.max_urgency() < 0.25 && h.intero.threat_arousal < 0.25 {
                return None;
            }
            let held: SmallVec<[usize; 16]> = if let Some(objects) = action_objects {
                let idx = h.id.raw() as usize;
                if let Some(list) = objects.held_by_agent.get(idx) {
                    list.iter().filter_map(|&id| objects.get_id_index(id)).collect()
                } else {
                    SmallVec::new()
                }
            } else {
                let mut v: SmallVec<[usize; 16]> = (0..assemblies.len())
                    .filter(|&i| assemblies[i].holder == Some(h.id))
                    .collect();
                v.sort_by_key(|&i| assemblies[i].instance_id.raw());
                v
            };

            let mut holding_edible = false;
            let mut holding_liquid = false;
            let mut holding_insulating_wrap = false;
            let mut holding_seed = false;
            let mut holding_hard_stylus = false;
            for &ai in &held {
                for p in &assemblies[ai].parts {
                    let props = p.props();
                    if p.free_liquid_kg() > 0.02 {
                        holding_liquid = true;
                    }
                    if props.bio_utility > 0.1 && body::chewable(&props) && !body::tastes_bitter(p, table) {
                        holding_edible = true;
                        if p.matter.bonds.carbohydrate > 0.98 && p.dry_kg() >= 0.05 {
                            holding_seed = true;
                        }
                    }
                    if props.hardness_mohs < 2.5 && props.thermal_cond_w_mk < 0.35 && p.geom.length_m * p.geom.width_m >= 0.12 {
                        holding_insulating_wrap = true;
                    }
                    if props.hardness_mohs >= 3.0 || (props.hardness_mohs > 0.4 && props.hardness_mohs < 3.5 && p.matter.elem_kg[soc_matter::Element::C as usize] > 0.05) {
                        holding_hard_stylus = true;
                    }
                }
            }
            let has_uncovered_zone = h.anatomy.skin_zones.iter().any(|z| z.worn_assembly.is_none());

            // Nearest loose solid object within visual reach (used for both focus & picking up)
            let loose_r = 24.0;
            let mut nearest_loose: Option<(usize, f64)> = None;
            if let Some(objects) = action_objects {
                let (left, top) = region.world_to_grid(h.pos.x_m - loose_r, h.pos.y_m - loose_r);
                let (right, bottom) = region.world_to_grid(h.pos.x_m + loose_r, h.pos.y_m + loose_r);
                for gy in top..=bottom {
                    for gx in left..=right {
                        for &id in &objects.loose_by_patch[region.patch_index(gx, gy)] {
                            if let Some(i) = objects.get_id_index(id) {
                                let a = &assemblies[i];
                                if !a.is_carried_or_worn() && !a.parts.is_empty() && !a.is_burning() {
                                    let dist = a.pos.distance_2d_m(h.pos);
                                    if dist <= loose_r && nearest_loose.is_none_or(|(_, bd)| dist < bd) {
                                        nearest_loose = Some((i, dist));
                                    }
                                }
                            }
                        }
                    }
                }
            } else {
                for (i, a) in assemblies.iter().enumerate() {
                    if !a.is_carried_or_worn() && !a.parts.is_empty() && !a.is_burning() {
                        let dist = a.pos.distance_2d_m(h.pos);
                        if dist <= loose_r && nearest_loose.is_none_or(|(_, bd)| dist < bd) {
                            nearest_loose = Some((i, dist));
                        }
                    }
                }
            }
            let focus = held.first().copied().or_else(|| nearest_loose.filter(|&(_, d)| d <= REACH_M * 2.5).map(|(i, _)| i));
            let at_hand = focus.map_or_else(ObsVec::default, |ai| {
                let p = &assemblies[ai].parts[0];
                let mut look = h.rng;
                let mut bonus = [0.0f32; 10];
                if !instrument_positions.is_empty() {
                    let count = instrument_positions.iter().filter(|&&ipos| ipos.distance_2d_m(h.pos) <= 32.0).count();
                    if count > 0 {
                        bonus = [(0.08 * count as f32).min(0.45); 10];
                    }
                }
                h.mind.senses.observe(&p.effective_props(table), p.temp_k, bonus, &mut look)
            });

            // Expanding-ring surface water bearing (only searched when dehydrated and not already at water!)
            let patch = region.patch_at_pos(h.pos.x_m, h.pos.y_m);
            let surface_water_underfoot = patch.ground.standing_water_kg + patch.ground.flowing_water_kg > 1.0;
            let nearest_water = if !surface_water_underfoot && !holding_liquid && h.intero.hydration_deficit > 0.08 {
                let ps = region.patch_size_m;
                let (cx, cy) = region.world_to_grid(h.pos.x_m, h.pos.y_m);
                let lim = region.size.saturating_sub(1);
                let max_r = ((crate::operators::SIGHT_M / ps).ceil() as u16).min(lim);
                let mut best_w: Option<(f64, WorldPos)> = None;
                for r in 1..=max_r {
                    let x0 = cx.saturating_sub(r);
                    let x1 = (cx + r).min(lim);
                    let y0 = cy.saturating_sub(r);
                    let y1 = (cy + r).min(lim);
                    for gx in x0..=x1 {
                        for gy in [y0, y1] {
                            let p = &region.patches[region.patch_index(gx, gy)];
                            if p.ground.standing_water_kg + p.ground.flowing_water_kg > 5.0 {
                                let wp = WorldPos::new((f64::from(gx) + 0.5) * ps, (f64::from(gy) + 0.5) * ps, h.pos.layer);
                                let dist = wp.distance_2d_m(h.pos);
                                if best_w.is_none_or(|(bd, _)| dist < bd) {
                                    best_w = Some((dist, wp));
                                }
                            }
                        }
                    }
                    for gy in (y0 + 1)..y1 {
                        for gx in [x0, x1] {
                            let p = &region.patches[region.patch_index(gx, gy)];
                            if p.ground.standing_water_kg + p.ground.flowing_water_kg > 5.0 {
                                let wp = WorldPos::new((f64::from(gx) + 0.5) * ps, (f64::from(gy) + 0.5) * ps, h.pos.layer);
                                let dist = wp.distance_2d_m(h.pos);
                                if best_w.is_none_or(|(bd, _)| dist < bd) {
                                    best_w = Some((dist, wp));
                                }
                            }
                        }
                    }
                    if best_w.is_some() {
                        break;
                    }
                }
                best_w.map(|(_, wp)| bearing_to(h.pos, wp))
            } else {
                None
            };

            // Expanding-ring edible plant bearing (only searched when hungry or empty-handed of food)
            let nearest_edible = if h.intero.energy_deficit > 0.05 || !holding_edible {
                ecology
                    .nearest_plant_matching(h.pos.x_m, h.pos.y_m, crate::operators::SIGHT_M, |p| {
                        p.harvest_kg > 0.02 && p.genome.harvest_is_edible()
                    })
                    .map(|(pli, _)| bearing_to(h.pos, ecology.plants[pli].pos))
            } else {
                None
            };

            let nearest_shelter = shelter_positions
                .iter()
                .map(|&p| (p.distance_2d_m(h.pos), p))
                .filter(|&(dist, _)| dist <= 80.0)
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .map(|(_, p)| bearing_to(h.pos, p));
            let nearest_threat = predator_positions
                .iter()
                .map(|&p| (p.distance_2d_m(h.pos), p))
                .filter(|&(dist, _)| dist <= 40.0)
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .map(|(_, p)| bearing_to(h.pos, p));
            let nearest_fauna = calm_fauna_positions
                .iter()
                .map(|&p| (p.distance_2d_m(h.pos), p))
                .filter(|&(dist, _)| dist <= 18.0)
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .map(|(_, p)| bearing_to(h.pos, p));

            let sight_r = crate::operators::COMPANY_SIGHT_M.max(40.0);
            let (best_peer, local_distress) =
                perceive_peers(action_objects.map(|o| &o.human_grid), &peer_snap, h, sight_r, narrow);

            let nearest_marked_entry = marked_items
                .iter()
                .map(|&(p, feats)| (p.distance_2d_m(h.pos), p, feats))
                .filter(|&(dist, _, _)| dist <= 16.0)
                .min_by(|a, b| a.0.total_cmp(&b.0));

            // Physical acoustic wave perception from `region.waves.acoustic`!
            let heard_acoustic = if !region.waves.acoustic.is_empty() {
                let (wx, wy) = (patch.air.wind_x_m_s, patch.air.wind_y_m_s);
                region
                    .waves
                    .acoustic
                    .iter()
                    .rev()
                    .filter(|pkt| pkt.source_agent != Some(h.id))
                    .find_map(|pkt| {
                        let inten = pkt.received_intensity_w_m2(h.pos, wx, wy, 0.0);
                        (inten >= 1e-7).then_some([
                            pkt.pitch_band,
                            pkt.formant[0],
                            pkt.formant[1],
                            pkt.formant[2],
                            pkt.formant[3],
                        ])
                    })
            } else {
                None
            };

            let resting = sky.solar_irradiance_w_m2 < 5.0 && h.last_work_j < 1.0;
            h.mind.affect.update((d / 86_400.0) as f32, local_distress, resting);
            let field = PerceptualField {
                intero: h.mind.affect.anticipate(h.intero, h.traits.emotional_sensitivity),
                at_hand,
                nearest_edible,
                nearest_water,
                nearest_shelter,
                nearest_threat,
                nearest_peer: best_peer.map(|p| bearing_to(h.pos, p)),
                nearest_fauna,
                nearest_loose_solid: nearest_loose.map(|(i, _)| bearing_to(h.pos, assemblies[i].pos)),
                nearest_marked: nearest_marked_entry.map(|(_, p, _)| bearing_to(h.pos, p)),
                held_count: held.len().min(255) as u8,
                holding_edible,
                holding_liquid,
                holding_insulating_wrap,
                holding_seed,
                holding_hard_stylus,
                has_uncovered_zone,
                near_fire_ember: patch.active_fire_temp_k > 420.0,
                surface_water_underfoot,
                dry_ground_with_plants: patch.ground.soil_moisture_0_1 < 0.25 && nearest_edible.is_some_and(|b| b.dist_m <= 2.0),
                ambient_temp_k: patch.air.temp_k,
                ambient_wind_m_s: patch.air.wind_speed_m_s(),
                ambient_light_0_1: (sky.solar_irradiance_w_m2 / 800.0).clamp(0.0, 1.0),
                heard_acoustic,
                seen_mark_features: nearest_marked_entry.filter(|&(d, _, _)| d <= 5.0).map(|(_, _, f)| f),
            };
            h.mind.last_think_s = now_s;
            let action = h.mind.decide_motor(&field, &constants, &mut h.rng);
            Some((action, field))
        };

        if use_parallel {
            return self.humans.par_iter_mut().zip(dts.par_iter()).map(think_one).collect();
        }
        self.humans.iter_mut().zip(dts).map(think_one).collect()
    }

    // ------------------------------------------------------------------------------------------
    // Stage 5
    // ------------------------------------------------------------------------------------------

    #[inline(never)]
    fn stage5_resolve_and_act(
        &mut self,
        intents: &[Option<(MotorAction, PerceptualField)>],
        dts: &[f64],
        table: &MaterialTable,
    ) {
        let world_span = f64::from(self.region.size) * self.region.patch_size_m;

        for (idx, (intent_opt, &dt_s)) in intents.iter().zip(dts).enumerate() {
            let Some((action, field_before)) = intent_opt else {
                continue;
            };
            if !self.humans[idx].alive {
                continue;
            }
            let agent_id = self.humans[idx].id;
            let agent_pos = self.humans[idx].pos;
            let held = self.held_indices(agent_id);
            let focus = held.first().copied().or_else(|| self.nearest_loose(agent_pos, REACH_M * 2.5, |_| true));

            // Physical hidden-sense wake checks (`INV-05`: hidden channels wake ONLY from real physical stimuli!).
            if let Some(ai) = focus {
                let p = &self.assemblies[ai].parts[0];
                let props = p.effective_props(table);
                if props.magnetic_index_0_9 >= 1.5 || props.log10_elec_cond_s_m >= 2.0 {
                    self.capabilities.handled_em_matter = true;
                }
                let wake = self.config.constants.hidden_sense_wake_threshold;
                if props.thermal_cond_w_mk > 20.0 && p.temp_k > 330.0 {
                    let s = ((p.temp_k - 330.0) / 300.0).clamp(0.0, 1.0);
                    if self.humans[idx].mind.senses.try_wake_hidden(ObsVec::THERMAL_K, s, wake) {
                        self.humans[idx].mind.recently_woken_channel = Some(ObsVec::THERMAL_K as u8);
                    }
                }
                if props.magnetic_index_0_9 >= 2.0 {
                    let other_magnetic = held.iter().any(|&h| {
                        h != ai && self.assemblies[h].parts.iter().any(|q| q.effective_props(table).magnetic_index_0_9 >= 1.0)
                    });
                    if other_magnetic
                        && self.humans[idx].mind.senses.try_wake_hidden(ObsVec::MAGNETIC, props.magnetic_index_0_9 / 9.0, wake)
                    {
                        self.humans[idx].mind.recently_woken_channel = Some(ObsVec::MAGNETIC as u8);
                    }
                }
                if props.log10_elec_cond_s_m >= 2.0 && p.node_voltage_v.abs() > 0.25 {
                    let s = (p.node_voltage_v.abs() / 1.5).clamp(0.0, 1.0);
                    if self.humans[idx].mind.senses.try_wake_hidden(ObsVec::ELECTRICAL, s, wake) {
                        self.humans[idx].mind.recently_woken_channel = Some(ObsVec::ELECTRICAL as u8);
                    }
                }
                if props.bandgap_ev > 0.3
                    && props.bandgap_ev < 3.5
                    && p.node_voltage_v.abs() > 0.3
                    && self.humans[idx].mind.senses.try_wake_hidden(ObsVec::BANDGAP, 0.5, wake)
                {
                    self.humans[idx].mind.recently_woken_channel = Some(ObsVec::BANDGAP as u8);
                }
            }

            let ctx = MotorContext {
                idx,
                agent_id,
                agent_pos,
                focus_asm_idx: focus,
                dt_s,
                world_span,
                action: *action,
            };
            execute_motor_primitive(self, ctx, field_before, table);
            self.sync_held_positions(agent_id);
            self.prune_empty_assemblies_deferred();

            // Recompute immediate post-action interoception and update Active-Inference + FastHabitNet!
            let h = &mut self.humans[idx];
            let intero_after = Interoception {
                energy_deficit: ((1.0 - h.fed_ratio(table)) / 0.06).clamp(0.0, 1.0) as f32,
                hydration_deficit: ((1.0 - h.water_ratio()) / 0.08).clamp(0.0, 1.0) as f32,
                thermal_cold_error: ((309.85 - h.body_temp_k) / 2.5).clamp(0.0, 1.0),
                thermal_heat_error: ((h.body_temp_k - 311.5) / 3.5).clamp(0.0, 1.0),
                nociceptive_pain: h.injury_0_1,
                fatigue: h.fatigue_0_1,
                oxygen_stress: ((0.92 - h.anatomy.circulatory_immune.blood_o2_0_1) / 0.25).clamp(0.0, 1.0),
                social_affiliation_drive: h.intero.social_affiliation_drive,
                threat_arousal: h.intero.threat_arousal,
                surplus_margin: h.intero.surplus_margin,
            };
            h.intero = intero_after;
            h.mind.update_after_motor(field_before, action, &intero_after);
        }
        self.compact_tombstones();
    }

    // ------------------------------------------------------------------------------------------
    // Stage 6
    // ------------------------------------------------------------------------------------------

    #[inline(never)]
    fn stage6_life_and_structures(&mut self, dt_s: f64, table: &MaterialTable) {
        let dt_days = (dt_s / 86_400.0) as f32;

        // 1. Plants, animals, and human conception/birth (daily macro biological cadence).
        if self.time.elapsed_s - self.last_macro_s >= MACRO_ECOLOGY_INTERVAL_S {
            let macro_dt = self.time.elapsed_s - self.last_macro_s;
            self.last_macro_s = self.time.elapsed_s;
            let census_before = self.op_ctx.as_ref().map(|_| self.ecology.wildlife_census());
            let habitat = soc_biology::habitat::FaunaHabitat {
                pens: self.assemblies.iter().filter_map(|a| {
                    let c = a.cavity.as_ref()?;
                    (!a.is_carried_or_worn() && a.structural_condition_0_1 > 0.4
                        && c.lateral_enclosure_0_1 >= 0.75 && c.footprint_radius_m >= 1.0)
                        .then_some((a.pos, f64::from(c.footprint_radius_m)))
                }).collect(),
                migration_y_m: -12.0 * (self.time.day_of_year() * std::f64::consts::TAU / 365.0).cos()
                    * self.region.latitude_deg.signum() * macro_dt / 86_400.0,
            };
            self.ecology.hunting_pressure.respond(
                &mut self.ecology.animals, &self.region,
                self.humans.iter().filter(|h| h.alive).map(|h| h.pos), macro_dt / 86_400.0, &habitat,
            );
            let boundary_energy_j = self.ecology.step_ecology_in_habitat(
                &mut self.region, macro_dt, &mut self.plant_rng, &mut self.wildlife_rng,
                table, &mut self.mass_ledger, &habitat, self.threads,
            );
            if let (Some(ctx), Some(before)) = (&self.op_ctx, census_before) {
                let after = self.ecology.wildlife_census();
                if after != before {
                    record_event(ctx, events::WILDLIFE_CENSUS, EventLevel::Info,
                        json!({"day": self.time.total_days(), "before": before, "after": after}));
                }
            }
            // Woodland canopy smog scrubbing: woody flora biomass absorbs airborne smog particulates.
            if self.region.patches.iter().any(|p| p.air.smog_ppm > 1.0) {
                for plant in &self.ecology.plants {
                    if plant.body_kg <= 5.0 {
                        continue;
                    }
                    let pi = self.region.patch_index_at_pos(plant.pos.x_m, plant.pos.y_m);
                    soc_world::apply_canopy_smog_scrub(&mut self.region.patches[pi], plant.body_kg, macro_dt);
                }
            }
            self.energy_ledger.add_boundary_j(boundary_energy_j);
            // Structural weathering of grounded built assemblies & emergent band maintenance repairs.
            let mut any_asm_changed = false;
            let mut damaged_ids: Vec<usize> = Vec::new();
            for (ai, a) in self.assemblies.iter_mut().enumerate() {
                if a.is_carried_or_worn()
                    || (a.parts.len() < 2 && !a.cavity.as_ref().is_some_and(|c| c.can_shelter_person()))
                {
                    continue;
                }
                let pi = self.region.patch_index_at_pos(a.pos.x_m, a.pos.y_m);
                let p = &self.region.patches[pi];
                let wear = soc_objects::step_structural_weathering(
                    a,
                    p.air.wind_speed_m_s(),
                    p.ground.flood_depth_m,
                    p.ground.lava_kg,
                    p.ground.snowpack_kg,
                    p.active_fire_temp_k,
                    p.area_m2,
                    macro_dt,
                );
                if wear > 0.0 {
                    any_asm_changed = true;
                }
                if a.structural_condition_0_1 < 0.85 {
                    damaged_ids.push(ai);
                }
            }
            // O(A + D*H) repair matching: pre-index held solid repair materials once only when damaged structures exist.
            if !damaged_ids.is_empty() {
                let held_repair_mats: Vec<(AgentId, usize)> = self
                    .assemblies
                    .iter()
                    .enumerate()
                    .filter_map(|(hi, held)| {
                        let owner = held.holder?;
                        let p0 = held.parts.first()?;
                        if p0.cached_dry_kg() > 0.25 {
                            let pr = p0.base_props();
                            if pr.hardness_mohs >= 1.0 && pr.bio_utility <= 0.1 {
                                return Some((owner, hi));
                            }
                        }
                        None
                    })
                    .collect();
                if !held_repair_mats.is_empty() {
                    for ai in damaged_ids {
                        let apos = self.assemblies[ai].pos;
                        let worker_held = held_repair_mats.iter().find_map(|&(owner, hi)| {
                            let h = self.humans.iter().find(|h| h.id == owner)?;
                            (h.alive && h.is_adult() && h.pos.distance_2d_m(apos) <= 8.0 && hi != ai).then_some(hi)
                        });
                        if let Some(hi) = worker_held {
                            let next_pid = self.next_part();
                            let (lo, hi_idx) = if ai < hi { (ai, hi) } else { (hi, ai) };
                            let (left, right) = self.assemblies.split_at_mut(hi_idx);
                            let (target, src) = if ai < hi {
                                (&mut left[lo], &mut right[0])
                            } else {
                                (&mut right[0], &mut left[lo])
                            };
                            if soc_objects::repair_assembly_with_part(target, &mut src.parts[0], 0.35, next_pid) > 0.0 {
                                any_asm_changed = true;
                            }
                        }
                    }
                }
            }
            if (self.time.total_days() / 7.0).floor() != ((self.time.elapsed_s - macro_dt) / (7.0 * 86_400.0)).floor()
                || self.civic.bands.is_empty()
            {
                crate::civic::census(self, if self.civic.bands.is_empty() { 1.0 } else { 7.0 });
            }
            crate::households::update(self);
            if self.sky.season_factor < -0.5 && (self.time.total_days().floor() as u64).is_multiple_of(7) {
                let exposed = self.humans.iter().filter(|h| h.alive && h.intero.thermal_cold_error > 0.4
                    && h.intero.energy_deficit > 0.3).count();
                if exposed > 0 {
                    self.push_causal_event(None, None, None,
                        format!("Hard winter brought cold and hunger to {exposed} {}", if exposed == 1 { "person" } else { "people" }));
                }
            }
            let separated = crate::navigation::separate(self);
            if separated {
                self.dirty_hasher.mark_dirty(18);
            }
            let births_before = self.births_cum;
            self.reproduction((macro_dt / 86_400.0) as f32, table);
            if (separated || self.births_cum != births_before)
                && let Some(objects) = &mut self.action_objects
            {
                objects.rebuild_human_grid(&self.region, &self.humans);
            }
            self.dirty_hasher.mark_dirty(17);
            if any_asm_changed {
                self.dirty_hasher.mark_dirty(18);
            }
            self.dirty_hasher.mark_dirty(19);
            for ci in 1..=HASH_PATCH_CHUNKS {
                self.dirty_hasher.mark_dirty(ci);
            }
        }
        if !self.settlements.is_empty() {
            let mut lived = Vec::new();
            for st in &mut self.settlements {
                let pi = self.region.patch_index_at_pos(st.pos.x_m, st.pos.y_m);
                let (reactions, deaths) = st.step_macro(dt_s, self.time.tick, &mut self.region.patches[pi], table);
                lived.extend(reactions);
                for (agent_id, cause) in deaths {
                    self.deaths_by_cause[cause as usize] += 1;
                    self.flight_recorder.push(FlightEvent::Death {
                        tick: self.time.tick,
                        agent_id,
                        cause: format!("{cause:?}"),
                    });
                }
            }
            self.book_all(lived);
            self.dirty_hasher.mark_dirty(19);
        }

        // 2. Deaths: the body becomes a corpse object.
        self.deaths(dt_days, table);

        // 4. Behavior cache invalidation (Subsystem G).
        for asm in &mut self.assemblies {
            let p0_temp = asm.parts[0].temp_k;
            let p0_fat = asm.parts[0].matter.fatigue;
            let n_parts = asm.parts.len() as u16;
            let n_joints = asm.joints.len() as u16;
            if let Some(cache) = &mut asm.cache
                && cache.status != soc_objects::CacheStatus::Invalidated
                && !cache.check_valid(p0_temp, p0_fat, n_parts, n_joints)
            {
                self.flight_recorder.push(FlightEvent::AssemblyFailure {
                    tick: self.time.tick,
                    assembly_id: asm.instance_id,
                    reason: "Behavior cache invalidated by physical disturbance".into(),
                });
            }
        }

        // 5. Measurements: fires, temperatures.
        self.measure_fires_and_heat();
    }

    fn reproduction(&mut self, dt_days: f32, table: &MaterialTable) {
        let mut nursing_mothers: SmallVec<[AgentId; 32]> = SmallVec::new();
        for c in &self.humans {
            if c.alive && c.is_infant() && c.age_days < 270.0
                && let Some(mom) = c.parent_a
            {
                nursing_mothers.push(mom);
            }
        }
        nursing_mothers.sort_unstable();
        nursing_mothers.dedup();

        let mut newborns = Vec::new();
        let mut male_candidates = Vec::new();
        for idx in 0..self.humans.len() {
            if !self.humans[idx].alive {
                continue;
            }
            if self.humans[idx].generation >= 1 && self.humans[idx].is_adult() && self.capabilities.first_second_gen_adult_day.is_none() {
                let aid = self.humans[idx].id;
                self.record_physical_first("First second-generation human reaching adulthood", Some(aid), |c, d| {
                    c.first_second_gen_adult_day = Some(d);
                });
            }
            let h = &self.humans[idx];
            if h.sex != HumanSex::Female || !h.is_adult() || h.age_days >= 45.0 * 365.0 {
                continue;
            }
            if let Some(days) = h.pregnant_days {
                if days >= 270.0 {
                    newborns.push(idx);
                }
                continue;
            }
            // Conception follows the drive between two adults close together; the drive is
            // strong only when the body has a margin to spare. Nursing suppresses ovulation.
            if nursing_mothers.binary_search(&h.id).is_ok() || h.tissue_ratio() < 0.85 || h.health_0_1 < 0.5 {
                continue;
            }
            let my_drive = h.reproductive_drive();
            let pos = h.pos;
            let mut best_male: Option<(AgentId, f32)> = None;
            let mut consider_male = |mi: usize| {
                let other = &self.humans[mi];
                if !other.alive || other.sex != HumanSex::Male || !other.is_adult() || other.age_days >= 70.0 * 365.0 {
                    return;
                }
                if other.pos.distance_2d_m(pos) >= 5.0 {
                    return;
                }
                let drive = other.reproductive_drive();
                if drive <= 0.0 {
                    return;
                }
                let better = match best_male {
                    None => true,
                    Some((bid, bd)) => drive > bd || (drive == bd && other.id < bid),
                };
                if better {
                    best_male = Some((other.id, drive));
                }
            };
            male_candidates.clear();
            if let Some(objects) = &self.action_objects {
                objects.human_grid.query_radius(pos.x_m, pos.y_m, 5.0, &mut male_candidates);
                for &mi in &male_candidates {
                    consider_male(mi as usize);
                }
            } else {
                for mi in 0..self.humans.len() {
                    consider_male(mi);
                }
            }
            let Some((fid, his_drive)) = best_male else {
                continue;
            };
            let p = 0.035 * dt_days * my_drive * his_drive;
            if self.humans[idx].rng.next_f32() < p {
                self.humans[idx].pregnant_days = Some(0.0);
                self.humans[idx].partner_id = Some(fid);
            }
        }

        let streams = SeedStreams::new(self.seed());
        for idx in newborns {
            let mother_id = self.humans[idx].id;
            let father_id = self.humans[idx].partner_id.unwrap_or(mother_id);
            let mother_traits = self.humans[idx].traits;
            let father_traits = self.humans.iter().find(|h| h.id == father_id).map_or(mother_traits, |f| f.traits);
            let relatedness = self.humans[idx].mind.peers.get(father_id).map_or(0.0, |r| r.kinship_0_1);
            let inbreeding = self.config.ecology.inbreeding_harm;
            let m = &mut self.humans[idx];
            let child_traits = InheritedTraits::inherit(&mother_traits, &father_traits, relatedness, inbreeding, &mut m.rng);
            let child_sex = if m.rng.next_f32() < 0.5 { HumanSex::Female } else { HumanSex::Male };
            let child_gen = m.generation.saturating_add(1);
            // The newborn's tissue is the fetus; its water and heat come from the mother.
            let tissue = m.fetus_kg;
            let water = (tissue * 1.5).min(m.water_kg * 0.1);
            let c_m = m.heat_capacity_j_k(table);
            let t_m = m.heat_j / c_m.max(1e-9);
            let heat = (tissue * crate::human::tissue_specific_heat(table) + water * chem::WATER_SPECIFIC_HEAT) * t_m;
            m.pregnant_days = None;
            if tissue <= 0.0 {
                continue;
            }
            m.fetus_kg = 0.0;
            m.water_kg -= water;
            m.heat_j -= heat;
            m.sync(table);
            let pos = m.pos;
            let cid = AgentId::new(self.next_agent_id);
            self.next_agent_id += 1;
            let child_rng = streams.stream(StreamDomain::Agent, cid.raw());
            let mut infant = HumanAgent::new_infant(
                cid, pos, child_sex, mother_id, father_id, child_gen, child_traits, tissue, water, heat, child_rng, table,
            );
            infant.band_id = m.band_id;
            infant.mind.affect.caution = 0.12 * m.mind.affect.caution;
            infant.paced_to_s = self.time.elapsed_s;
            infant.mind.peers.record_kinship(mother_id, 0.5);
            infant.mind.peers.record_kinship(father_id, 0.5);
            self.humans.push(infant);
            self.births_cum += 1;
            self.flight_recorder.push(FlightEvent::Birth {
                tick: self.time.tick,
                child_id: cid,
                parent_a: mother_id,
                parent_b: father_id,
            });
        }
    }

    fn observe_storage(&mut self, was_lean: bool, table: &MaterialTable) {
        let lean = self.sky.season_factor < LEAN_SEASON_THRESHOLD;
        if lean == was_lean {
            return;
        }
        // Geometric cavity containment: an edible loose assembly is sheltered purely when its
        // physical world position lies inside a grounded roofed cavity (`contains_pos`).
        let shelters: Vec<(AssemblyId, WorldPos, soc_objects::CavityState)> = self
            .assemblies
            .iter()
            .filter(|a| a.holder.is_none())
            .filter_map(|a| a.cavity.filter(|c| c.shelters_contents()).map(|c| (a.instance_id, a.pos, c)))
            .collect();
        let is_sheltered_edible = |a: &AssemblyInstance| -> bool {
            if a.holder.is_some() {
                return false;
            }
            let edible = a.parts.iter().any(|p| {
                p.microbe_load <= 0.5
                    && edible_energy_j(p, table) > 0.0
                    && body::chewable(&p.props())
                    && !body::tastes_bitter(p, table)
            });
            edible
                && shelters
                    .iter()
                    .any(|&(sid, spos, cav)| sid != a.instance_id && cav.contains_pos(spos, a.pos))
        };

        if lean {
            self.lean_stored_ids.clear();
            for a in &self.assemblies {
                if a.created_tick < self.time.tick && is_sheltered_edible(a) {
                    self.lean_stored_ids.push(a.instance_id);
                }
            }
        } else {
            let made_it = self.lean_stored_ids.iter().any(|&aid| {
                self.assembly_index(aid)
                    .is_some_and(|i| is_sheltered_edible(&self.assemblies[i]))
            });
            self.lean_stored_ids.clear();
            if made_it && self.capabilities.first_winter_stored_food_day.is_none() {
                self.record_physical_first(
                    "First edible food kept in a geometric cavity through a lean season",
                    None,
                    |c, d| {
                        c.survived_lean_season_with_store = true;
                        c.first_winter_stored_food_day = Some(d);
                    },
                );
            }
        }
    }

    fn deaths(&mut self, dt_days: f32, table: &MaterialTable) {
        let _ = table;
        for idx in 0..self.humans.len() {
            if !self.humans[idx].alive {
                continue;
            }
            let h = &mut self.humans[idx];
            let cause = if let Some(c) = h.death_cause {
                Some(c)
            } else if h.tissue_ratio() <= crate::human::STARVATION_FLOOR {
                Some(DeathCause::Starvation)
            } else if h.water_ratio() <= crate::human::DEHYDRATION_FLOOR {
                Some(DeathCause::Dehydration)
            } else if h.body_temp_k <= 297.0 || h.body_temp_k >= 316.5 {
                Some(DeathCause::Thermal)
            } else if h.illness_load_0_1 >= 0.98
                || h.health_0_1 <= 0.0
                || (h.age_days >= 70.0 * 365.0 && f64::from(h.rng.next_f32()) < 0.0004 * f64::from(dt_days) * (h.age_days / 365.0 - 69.0))
            {
                Some(DeathCause::Illness)
            } else {
                None
            };
            let Some(c) = cause else {
                continue;
            };
            // The body stays in the world as a corpse: same matter, same heat.
            let mut comp = [0.0f64; 4];
            let mut ids = [0u16; 4];
            for (k, &(id, f)) in TISSUE.iter().enumerate() {
                ids[k] = id;
                comp[k] = (h.tissue_kg + h.fetus_kg) * f;
            }
            // Undigested gut contents spill onto the ground where the body lies.
            let gut = std::mem::take(&mut h.gut);
            let gut_matter = std::mem::take(&mut h.gut_matter);
            let mass = h.total_kg() as f32;
            let geom = PartGeometry::from_box_and_edge(1.6, 0.4, 0.22, mass, 8000.0, 2.0);
            let mut corpse = PhysicalPart::from_components(PartId(self.next_part_id), ids, comp, h.water_kg, geom, h.body_temp_k);
            corpse.heat_j = h.heat_j;
            corpse.sync();
            self.next_part_id += 1;
            let pos = h.pos;
            let aid = h.id;
            h.tissue_kg = 0.0;
            h.fetus_kg = 0.0;
            h.water_kg = 0.0;
            h.heat_j = 0.0;
            h.alive = false;
            h.death_cause = Some(c);
            h.death_tick = Some(self.time.tick);
            h.pregnant_days = None;
            let mut asm = AssemblyInstance::single_part(AssemblyId(self.next_assembly_id), pos, corpse, None, self.time.tick);
            asm.created_s = self.time.elapsed_s;
            asm.weathered_s = self.time.elapsed_s;
            self.next_assembly_id += 1;
            self.push_indexed_assembly(asm);
            let gpi = self.region.patch_index_at_pos(pos.x_m, pos.y_m);
            for (id, kg) in gut {
                self.region.patches[gpi].ground.add_deposit(id, kg);
            }
            self.region.patches[gpi].ground.add_loose_matter(&gut_matter);
            for i in self.held_indices(aid) {
                self.set_holder(i, None);
            }
            for zone in SkinZone::ALL {
                self.detach_garment(idx, zone);
            }
            self.deaths_by_cause[c as usize] += 1;
            let unrecorded = self.humans[idx].mind.world_model.active_learned_links() as u32;
            self.capabilities.rules_lost_to_death_window = self.capabilities.rules_lost_to_death_window.saturating_add(unrecorded);
            self.flight_recorder.push(FlightEvent::Death {
                tick: self.time.tick,
                agent_id: aid,
                cause: format!("{c:?}"),
            });
            for witness in &mut self.humans {
                if witness.alive && witness.pos.distance_2d_m(pos) < 8.0 {
                    let closeness = witness.mind.peers.get(aid)
                        .map_or(0.0, |r| r.kinship_0_1.max(r.familiarity_0_1));
                    witness.mind.affect.witness_loss(closeness);
                }
            }
            let age = self.humans[idx].age_days / 365.0;
            self.push_causal_event(None, Some(aid), Some(AssemblyId(self.next_assembly_id - 1)),
                format!("Agent {} died of {c:?} at age {age:.1} yr", aid.raw()));
            crate::households::mark_resting_place(self, aid, pos, table);
        }
    }

    /// Time how long each patch has burned without a break and widen the controlled-temperature
    /// envelope, over the objects in `idx`, after `dt_s` of fire physics. Run once per fine
    /// substep so a fire that lives and dies inside one coarse step is still seen.
    fn observe_fires(&mut self, idx: &[usize], dt_s: f64) {
        let mut burning_patches: SmallVec<[u32; 16]> = idx
            .iter()
            .map(|&i| &self.assemblies[i])
            .filter(|a| a.is_burning())
            .map(|a| self.region.patch_index_at_pos(a.pos.x_m, a.pos.y_m) as u32)
            .collect();
        if burning_patches.is_empty() {
            self.fire_age_s.clear();
            return;
        }
        burning_patches.sort_unstable();
        burning_patches.dedup();
        let mut ages = Vec::with_capacity(burning_patches.len());
        for p in burning_patches {
            let prev = self.fire_age_s.iter().find(|f| f.0 == p).map_or(0.0, |f| f.1);
            ages.push((p, prev + dt_s));
        }
        self.fire_age_s = ages;
        if self.capabilities.first_sustained_fire_day.is_none() && self.fire_age_s.iter().any(|(_, age)| *age >= 600.0) {
            self.record_physical_first("First fire kept burning for ten minutes", None, |c, d| {
                c.first_sustained_fire_day = Some(d);
            });
        }
        let mut tmax = self.capabilities.max_controlled_temp_k;
        for &i in idx {
            let a = &self.assemblies[i];
            if a.creator_id.is_some() || a.is_burning() {
                for p in &a.parts {
                    tmax = tmax.max(p.temp_k);
                }
            }
        }
        self.capabilities.max_controlled_temp_k = tmax;
    }

    fn measure_fires_and_heat(&mut self) {
        // Temperature envelope of objects people made or handled, and of fires (nothing in the
        // world ignites on its own, so every fire was kindled by someone).
        let (mut tmax, mut tmin) = (self.capabilities.max_controlled_temp_k, self.capabilities.min_controlled_temp_k);
        for a in self.assemblies.iter().filter(|a| a.creator_id.is_some() || a.is_burning()) {
            for p in &a.parts {
                tmax = tmax.max(p.temp_k);
                tmin = tmin.min(p.temp_k);
            }
        }
        self.capabilities.max_controlled_temp_k = tmax;
        self.capabilities.min_controlled_temp_k = tmin;
        if tmax >= 1358.0 && self.capabilities.first_copper_melt_day.is_none() {
            self.record_physical_first("First controlled heat past copper melting point (1,358 K)", None, |c, d| {
                c.first_copper_melt_day = Some(d);
            });
        }
        if tmax >= 1811.0 && self.capabilities.first_iron_melt_day.is_none() {
            self.record_physical_first("First controlled heat past iron melting point (1,811 K)", None, |c, d| {
                c.first_iron_melt_day = Some(d);
            });
        }
    }

    // ------------------------------------------------------------------------------------------
    // Stage 7
    // ------------------------------------------------------------------------------------------

    /// INV-01 and INV-02 against a fresh inventory and energy count.
    pub fn check_conservation(&self, table: &MaterialTable) -> Option<InvariantViolation> {
        let (inventory, energy) = self.conserved_stores(table);
        if let Some(d) = self.mass_ledger.check(&inventory, MASS_TOLERANCE_KG) {
            return Some(InvariantViolation {
                kind: InvariantKind::Inv01MassConservation,
                tick: self.time.tick,
                message: format!("Material {} drifted {:.6} kg (tolerance {MASS_TOLERANCE_KG} kg)", d.mat_id, d.drift_kg),
            });
        }
        let e_err = self.energy_ledger.drift_j(energy);
        let e_tol = self.energy_tolerance_j();
        if !e_err.is_finite() || e_err.abs() > e_tol {
            return Some(InvariantViolation {
                kind: InvariantKind::Inv02EnergyConservation,
                tick: self.time.tick,
                message: format!("Energy drift {e_err:.3e} J exceeds tolerance {e_tol:.3e} J"),
            });
        }
        None
    }

    /// Total mass and energy of every conserved store.
    fn conserved_stores(&self, table: &MaterialTable) -> (Inventory, f64) {
        type Stores = (Inventory, f64);
        // Fixed chunks added in order give the same total on any number of threads.
        fn total<T: Sync>(parallel: bool, items: &[T], add: impl Fn(&T, &mut Inventory) -> f64 + Sync) -> Stores {
            let subtotal = |chunk: &[T]| {
                let mut inv = Inventory::new();
                let energy: f64 = chunk.iter().map(|item| add(item, &mut inv)).sum();
                (inv, energy)
            };
            let subtotals: Vec<Stores> = if parallel {
                items.par_chunks(CHECK_CHUNK).map(subtotal).collect()
            } else {
                items.chunks(CHECK_CHUNK).map(subtotal).collect()
            };
            merge(subtotals)
        }
        fn merge(parts: impl IntoIterator<Item = Stores>) -> Stores {
            let mut sum = (Inventory::new(), 0.0);
            for (inv, energy) in parts {
                sum.0.merge_from(&inv);
                sum.1 += energy;
            }
            sum
        }

        let parallel = self.threads > 1;
        let patches = || {
            total(parallel, &self.region.patches, |p, inv| {
                p.add_to_inventory(inv);
                p.stored_energy_j(table)
            })
        };
        let plants = || {
            total(parallel, &self.ecology.plants, |p, inv| {
                p.add_to_inventory(inv);
                p.chemical_energy_j(table)
            })
        };
        let rest = || {
            merge([
                total(false, &self.ecology.animals, |a, inv| {
                    a.add_to_inventory(inv);
                    a.chemical_energy_j(table)
                }),
                total(parallel, &self.assemblies, |a, inv| {
                    a.add_to_inventory(inv);
                    a.total_thermal_energy_j(table) + a.total_chemical_energy_j(table)
                }),
                total(parallel, &self.humans, |h, inv| {
                    h.add_to_inventory(inv);
                    h.stored_energy_j(table)
                }),
                total(false, &self.settlements, |s, inv| {
                    s.add_to_inventory(inv);
                    s.stored_energy_j(table)
                }),
            ])
        };
        let (patches, (plants, rest)) = if parallel {
            rayon::join(patches, || rayon::join(plants, rest))
        } else {
            (patches(), (plants(), rest()))
        };
        merge([patches, plants, rest])
    }

    /// Whether every patch and object holds usable numbers (`INV-03`).
    fn world_is_valid(&self) -> bool {
        fn all<T: Sync>(parallel: bool, items: &[T], valid: impl Fn(&T) -> bool + Sync) -> bool {
            if parallel {
                items.par_chunks(CHECK_CHUNK).all(|chunk| chunk.iter().all(&valid))
            } else {
                items.iter().all(valid)
            }
        }
        let parallel = self.threads > 1;
        self.region.totals_are_valid()
            && all(parallel, &self.region.patches, soc_world::WorldPatch::is_valid)
            && all(parallel, &self.assemblies, AssemblyInstance::is_valid)
    }

    /// INV-02 tolerance: a relative share of the starting stored energy (ADR OQ-12).
    pub fn energy_tolerance_j(&self) -> f64 {
        (self.energy_ledger.start_j.abs() * self.config.constants.energy_tolerance_rel).max(100.0)
    }

    fn record_violation(&mut self, v: &InvariantViolation) {
        self.flight_recorder.push(FlightEvent::InvariantWarning {
            tick: v.tick,
            detail: v.to_string(),
        });
        if let Some(ctx) = &self.op_ctx {
            let hash_hex: String = self.state_hash().iter().map(|b| format!("{b:02x}")).collect();
            record_event(
                ctx,
                events::SIM_INVARIANT_VIOLATION,
                EventLevel::Error,
                json!({
                    "kind": format!("{:?}", v.kind),
                    "tick": v.tick,
                    "elapsed_days": self.time.total_days(),
                    "seed": self.seed(),
                    "message": v.message,
                    "state_hash": hash_hex,
                }),
            );
        }
    }

    #[inline(never)]
    fn stage7_checks_and_commit(&mut self, table: &MaterialTable, any_human_ran: bool) -> (bool, Option<InvariantViolation>) {
        // Validate humans and settlements immediately when active; validate full 4,096-patch region
        // and multi-thousand assembly tables on the full-audit cadence (daily during startup, then
        // every 3 sim-days, plus on every save/load & determinism-audit), while O(1) exact i128
        // delta conservation runs on EVERY single step.
        let check_interval = if self.time.elapsed_s <= 2.0 * 86_400.0 {
            86_400.0
        } else {
            FULL_CONSERVATION_INTERVAL_S
        };
        let full_check_due = self.time.elapsed_s - self.last_conservation_check_s >= check_interval;
        // The dead stop changing on the tick they die, so after that only full checks revisit them.
        let tick = self.time.tick;
        let people_valid = self
            .humans
            .iter()
            .filter(|h| full_check_due || (any_human_ran && (h.alive || h.death_tick == Some(tick))))
            .all(HumanAgent::is_valid);
        if !people_valid
            || !self.settlements.iter().all(SummarizedSettlement::is_valid)
            || (full_check_due && !self.world_is_valid())
        {
            let v = InvariantViolation {
                kind: InvariantKind::Inv03NumericValidity,
                tick: self.time.tick,
                message: "NaN, infinity, negative mass, or out-of-bounds value detected".into(),
            };
            self.record_violation(&v);
            return (false, Some(v));
        }

        // O(1) exact i128 delta conservation check on EVERY step (zero full-world scan overhead).
        if self.mass_ledger.delta_drift_ug() != 0 {
            let v = InvariantViolation {
                kind: InvariantKind::Inv01MassConservation,
                tick: self.time.tick,
                message: format!("Exact i128 mass delta drift {} ug != 0", self.mass_ledger.delta_drift_ug()),
            };
            self.record_violation(&v);
            return (false, Some(v));
        }
        if self.energy_ledger.delta_drift_uj() != 0 {
            let v = InvariantViolation {
                kind: InvariantKind::Inv02EnergyConservation,
                tick: self.time.tick,
                message: format!("Exact i128 energy delta drift {} uJ != 0", self.energy_ledger.delta_drift_uj()),
            };
            self.record_violation(&v);
            return (false, Some(v));
        }

        if full_check_due {
            self.last_conservation_check_s = self.time.elapsed_s;
            if let Some(v) = self.check_conservation(table) {
                self.record_violation(&v);
                return (false, Some(v));
            }
        }

        if self.time.elapsed_s - self.last_audit_check_s >= 7.0 * 86_400.0 {
            self.last_audit_check_s = self.time.elapsed_s;
            for h in self.humans.iter().chain(self.settlements.iter().flat_map(|st| &st.people)) {
                if h.alive && !h.mind.audit_no_leak() {
                    let v = InvariantViolation {
                        kind: InvariantKind::Inv05NoLeakedKnowledge,
                        tick: self.time.tick,
                        message: format!("Agent {} holds a rule referencing an unwoken hidden sense", h.id.raw()),
                    };
                    self.record_violation(&v);
                    return (false, Some(v));
                }
            }
        }

        let mut sampled = false;
        if self.time.elapsed_s - self.last_sample_s >= 86_400.0 {
            self.last_sample_s = self.time.elapsed_s;
            // Compute full Merkle BLAKE3 checkpoint hash on day 1 and quarterly (every 90 days)
            // inside daily telemetry; `state_hash()` / `state_hash_incremental()` remain exact on demand.
            let state_hash = if self.samples.is_empty() || self.samples.len().is_multiple_of(90) {
                self.state_hash_incremental()
            } else {
                [0u8; 32]
            };
            let sample = self.build_telemetry_sample_with_hash(state_hash);
            let win = self.config.constants.stall_window_days as usize;
            let thresh = self.config.constants.stall_velocity_threshold;
            let known = self.stall_detector.diagnosis;
            if let Some(sig) = self.stall_detector.push_sample(&sample, win, thresh, self.capabilities.handled_em_matter) {
                self.flight_recorder.push(FlightEvent::StallDetected { tick: self.time.tick, signature: sig });
                // A stall can last for decades: log when it starts or its cause changes, not every day.
                if known != Some(sig)
                    && let Some(ctx) = &self.op_ctx
                {
                    record_event(
                        ctx,
                        events::SIM_STALL_DETECTED,
                        EventLevel::Warn,
                        json!({
                            "signature": format!("{sig:?}"),
                            "description": sig.as_str(),
                            "tick": self.time.tick,
                            "elapsed_days": self.time.total_days(),
                            "seed": self.seed(),
                            "velocity": self.stall_detector.last_velocity,
                        }),
                    );
                }
            }
            self.samples.push(sample);
            sampled = true;
        }
        (sampled, None)
    }

    pub fn build_telemetry_sample(&self) -> WorldEnvelopeSample {
        self.build_telemetry_sample_with_hash(self.state_hash())
    }

    fn build_telemetry_sample_with_hash(&self, state_hash: [u8; 32]) -> WorldEnvelopeSample {
        let table = MaterialTable::builtin().expect("builtin table");
        let living: Vec<&HumanAgent> = self.humans.iter()
            .chain(self.settlements.iter().flat_map(|st| &st.people))
            .filter(|h| h.alive)
            .collect();
        let assemblies = || self.assemblies.iter().chain(self.settlements.iter().flat_map(|st| &st.goods));
        let n_living = living.len() as u32;
        let denom = n_living.max(1) as f32;

        let mean_surplus = living.iter().map(|h| h.intero.surplus_margin).sum::<f32>() / denom;
        let daily_need_j = crate::human::BASAL_POWER_W * 1.5 * 86_400.0;
        let sheltered_cavities: Vec<(AssemblyId, WorldPos, soc_objects::CavityState)> = self
            .assemblies
            .iter()
            .filter(|a| !a.is_carried_or_worn())
            .filter_map(|a| a.cavity.filter(|c| c.shelters_contents()).map(|c| (a.instance_id, a.pos, c)))
            .collect();
        let mut kept_food_j = 0.0f64;
        let mut water_kg = 0.0f64;
        let mut external_recorded_rules = 0u32;
        let mut max_assembly_part_count = 1u32;
        let mut max_solid_purity = 0.0f32;
        for a in assemblies() {
            if a.surface_marks.as_ref().is_some_and(|m| m.has_visible_marks()) {
                external_recorded_rules += 1;
            }
            max_assembly_part_count = max_assembly_part_count.max(a.parts.len() as u32);
            let is_supply = a.is_carried_or_worn()
                || (!sheltered_cavities.is_empty()
                    && sheltered_cavities
                        .iter()
                        .any(|&(sid, spos, cav)| sid != a.instance_id && cav.contains_pos(spos, a.pos)));
            let is_crafted = a.creator_id.is_some();
            if is_supply || is_crafted {
                for p in &a.parts {
                    if is_crafted {
                        max_solid_purity = max_solid_purity.max(p.max_purity());
                    }
                    if is_supply && p.microbe_load <= 0.5 {
                        water_kg += p.free_liquid_kg();
                        let bp = p.base_props();
                        if bp.bio_utility > 0.0 && body::chewable(&bp) {
                            let pr = p.props();
                            if pr.bio_utility > 0.0 && body::chewable(&pr) && !body::tastes_bitter(p, table) {
                                kept_food_j += edible_energy_j(p, table);
                            }
                        }
                    }
                }
            }
        }
        let caloric_buffer_days = (kept_food_j / (f64::from(denom) * daily_need_j)) as f32;
        let clean_water_buffer_days = (water_kg / (f64::from(denom) * 2.4)) as f32;

        // Aggregate Active-Inference learned world-model links, compiled habits, & CPC prototypes!
        let mut unique_rule_count = 0u32;
        let mut mean_sens = [0.0f32; 10];
        let mut shared_cpc_protos = 0u32;
        for h in &living {
            unique_rule_count = unique_rule_count
                .saturating_add((h.mind.world_model.active_learned_links() + h.mind.fast_net.habits.len()) as u32);
            for (i, &p) in h.mind.senses.precision.iter().enumerate() {
                mean_sens[i] += p / denom;
            }
            shared_cpc_protos = shared_cpc_protos.saturating_add(h.mind.cpc.shared_prototype_count() as u32);
        }
        let mut mean_agreement = 0.0f32;
        if living.len() >= 2 {
            let mut pairs = 0u32;
            for i in 0..living.len().min(12) {
                for j in (i + 1)..living.len().min(12) {
                    mean_agreement += cpc_mutual_intelligibility(&living[i].mind.cpc, &living[j].mind.cpc);
                    pairs += 1;
                }
            }
            if pairs > 0 {
                mean_agreement /= pairs as f32;
            }
        }
        let emergent_lexicon_size = shared_cpc_protos;
        WorldEnvelopeSample {
            tick: self.time.tick,
            elapsed_days: self.time.total_days(),
            state_hash,
            living_agents: n_living,
            births_cum: self.births_cum,
            deaths_by_cause: self.deaths_by_cause,
            mean_surplus_margin: mean_surplus,
            caloric_buffer_days,
            clean_water_buffer_days,
            max_controlled_temp_k: self.capabilities.max_controlled_temp_k,
            min_controlled_temp_k: self.capabilities.min_controlled_temp_k,
            max_quench_rate_k_s: self.capabilities.max_quench_rate_k_s,
            min_controlled_cool_k_s: self.capabilities.min_controlled_cool_k_s,
            unique_mix_hashes_created: self.capabilities.unique_mix_hashes.len() as u32,
            max_solid_purity,
            max_delta_rx_harnessed: self.capabilities.max_delta_rx_harnessed,
            min_edge_radius_um: self.capabilities.min_edge_radius_um,
            min_feature_tolerance_um: self.capabilities.min_feature_tolerance_um,
            max_assembly_part_count,
            max_mechanical_power_w: self.capabilities.max_mechanical_power_w,
            max_controlled_voltage_v: self.capabilities.max_controlled_voltage_v,
            max_controlled_current_a: self.capabilities.max_controlled_current_a,
            max_switching_freq_hz: self.capabilities.max_switching_freq_hz,
            max_signal_range_m: self.capabilities.max_signal_range_m,
            max_channel_bitrate_bps: self.capabilities.max_channel_bitrate_bps,
            max_controlled_photon_ev: self.capabilities.max_controlled_photon_ev,
            total_unique_causal_rules: unique_rule_count,
            rules_lost_to_death_window: self.capabilities.rules_lost_to_death_window,
            external_recorded_rules,
            emergent_lexicon_size,
            mean_lexicon_agreement: mean_agreement,
            mean_sensory_precision: mean_sens,
        }
    }

    /// Run headless until `target_days` elapsed, extinction, optional stall stop, or invariant failure.
    pub fn run_for_days(&mut self, target_days: f64, stop_on_stall: bool) -> (RunOutcome, Option<InvariantViolation>) {
        self.run_for_days_with(target_days, stop_on_stall, |_| {})
    }

    /// Run up to `max_steps` steps, reusing derived object lookups between them. `after_step` sees the
    /// world after every step and returns `false` to end the batch early. Results are bit-identical
    /// to calling [`Self::step`] in a loop.
    pub fn step_batch(&mut self, max_steps: usize, after_step: impl FnMut(&Self, &StepResult) -> bool + Send) {
        self.on_pool(|sim| sim.step_batch_on_pool(max_steps, after_step));
    }

    fn step_batch_on_pool(&mut self, max_steps: usize, mut after_step: impl FnMut(&Self, &StepResult) -> bool) {
        self.action_objects = Some(ActionObjects::new(
            &self.region,
            &self.assemblies,
            &self.humans,
            self.next_agent_id,
            self.next_assembly_id,
        ));
        for _ in 0..max_steps {
            let res = self.step();
            if !after_step(self, &res) {
                break;
            }
        }
        self.action_objects = None;
    }

    /// As [`Self::run_for_days`], calling `on_stall` once when a stall is first diagnosed (the
    /// harness writes its reproduction file there; test_spec.md, flight recorder).
    pub fn run_for_days_with(
        &mut self,
        target_days: f64,
        stop_on_stall: bool,
        on_stall: impl FnMut(&Simulation) + Send,
    ) -> (RunOutcome, Option<InvariantViolation>) {
        self.on_pool(|sim| sim.run_for_days_on_pool(target_days, stop_on_stall, on_stall))
    }

    fn run_for_days_on_pool(
        &mut self,
        target_days: f64,
        stop_on_stall: bool,
        mut on_stall: impl FnMut(&Simulation),
    ) -> (RunOutcome, Option<InvariantViolation>) {
        let end_s = self.time.elapsed_s + target_days * 86_400.0;
        let mut stall_seen = self.stall_detector.diagnosis.is_some();
        // The runner owns all mutations until this call returns. Keep derived object lookups
        // current across steps and discard them before returning the world to its caller.
        self.action_objects = Some(ActionObjects::new(
            &self.region,
            &self.assemblies,
            &self.humans,
            self.next_agent_id,
            self.next_assembly_id,
        ));
        let mut result = (RunOutcome::Completed, None);
        let mut next_progress_day = (self.time.total_days() / 365.0).floor() * 365.0 + 365.0;
        while self.time.elapsed_s < end_s {
            let res = self.step();
            if let Some(v) = res.violation {
                result = (RunOutcome::InvariantFailed(v.kind), Some(v));
                break;
            }
            if self.living_count() == 0 {
                result = (RunOutcome::Extinction, None);
                break;
            }
            if let Some(sig) = self.stall_detector.diagnosis {
                if !stall_seen {
                    stall_seen = true;
                    on_stall(self);
                }
                if stop_on_stall {
                    result = (RunOutcome::Stalled(sig), None);
                    break;
                }
            }
            if self.op_ctx.is_some() && self.time.total_days() >= next_progress_day {
                next_progress_day += 365.0;
                if let Some(ctx) = &self.op_ctx {
                    record_event(
                        ctx,
                        events::SIM_PROGRESS,
                        EventLevel::Info,
                        json!({
                            "seed": self.seed(),
                            "tick": self.time.tick,
                            "elapsed_days": self.time.total_days(),
                            "living_agents": self.living_count(),
                            "births_cum": self.births_cum,
                            "samples_collected": self.samples.len(),
                        }),
                    );
                }
            }
        }
        self.action_objects = None;
        result
    }

    // ------------------------------------------------------------------------------------------
    // Object helpers shared by operators
    // ------------------------------------------------------------------------------------------

    /// Human indices within `radius` of `pos` via the flat CSR spatial grid, when indexed.
    pub(crate) fn nearby_human_indices(&self, pos: WorldPos, radius: f64) -> Option<Vec<usize>> {
        let objects = self.action_objects.as_ref()?;
        let mut raw = Vec::new();
        objects.human_grid.query_radius(pos.x_m, pos.y_m, radius, &mut raw);
        Some(raw.into_iter().map(|i| i as usize).collect())
    }

    /// Indices of assemblies held by `agent`, in ascending assembly ID order (O(1) flat lookup).
    pub(crate) fn held_indices(&self, agent: AgentId) -> SmallVec<[usize; 16]> {
        if let Some(objects) = &self.action_objects {
            let idx = agent.raw() as usize;
            if let Some(list) = objects.held_by_agent.get(idx) {
                return list
                    .iter()
                    .map(|&id| self.assembly_index(id).expect("indexed held assembly"))
                    .collect();
            }
            return SmallVec::new();
        }
        let mut v: SmallVec<[usize; 16]> = (0..self.assemblies.len()).filter(|&i| self.assemblies[i].holder == Some(agent)).collect();
        v.sort_by_key(|&i| self.assemblies[i].instance_id.raw());
        v
    }

    /// Nearest loose (unheld and unworn) assembly within `radius` of `pos` passing `filter`.
    pub(crate) fn nearest_loose<F: Fn(&AssemblyInstance) -> bool>(&self, pos: WorldPos, radius: f64, filter: F) -> Option<usize> {
        self.nearby_loose_assemblies(pos, radius)
            .into_iter()
            .map(|i| (i, &self.assemblies[i]))
            .filter(|(_, a)| !a.is_carried_or_worn() && !a.parts.is_empty() && filter(a))
            .min_by(|(_, a), (_, b)| {
                a.pos
                    .distance_2d_m(pos)
                    .total_cmp(&b.pos.distance_2d_m(pos))
                    .then(a.instance_id.raw().cmp(&b.instance_id.raw()))
            })
            .map(|(i, _)| i)
    }

    /// Loose (`!is_carried_or_worn()`) assembly indices within a circle using O(1) `loose_by_patch`.
    pub(crate) fn nearby_loose_assemblies(&self, pos: WorldPos, radius: f64) -> SmallVec<[usize; 32]> {
        let near = |&i: &usize| {
            let a = &self.assemblies[i];
            !a.is_carried_or_worn() && !a.parts.is_empty() && a.pos.distance_2d_m(pos) <= radius
        };
        let Some(objects) = &self.action_objects else {
            return (0..self.assemblies.len()).filter(near).collect();
        };
        let (left, top) = self.region.world_to_grid(pos.x_m - radius, pos.y_m - radius);
        let (right, bottom) = self.region.world_to_grid(pos.x_m + radius, pos.y_m + radius);
        let cells = usize::from(right - left + 1) * usize::from(bottom - top + 1);
        if cells * 4 >= self.region.patches.len() {
            return (0..self.assemblies.len()).filter(near).collect();
        }
        let mut indices = SmallVec::new();
        for y in top..=bottom {
            for x in left..=right {
                for &id in &objects.loose_by_patch[self.region.patch_index(x, y)] {
                    if let Some(i) = objects.get_id_index(id)
                        && self.assemblies[i].pos.distance_2d_m(pos) <= radius
                    {
                        indices.push(i);
                    }
                }
            }
        }
        indices
    }

    /// All assembly indices (both loose and held) within a circle.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn nearby_assemblies(&self, pos: WorldPos, radius: f64) -> SmallVec<[usize; 32]> {
        let mut indices = self.nearby_loose_assemblies(pos, radius);
        if let Some(objects) = &self.action_objects {
            for list in &objects.held_by_agent {
                for &id in list {
                    if let Some(i) = objects.get_id_index(id)
                        && self.assemblies[i].pos.distance_2d_m(pos) <= radius
                    {
                        indices.push(i);
                    }
                }
            }
        } else {
            for (i, a) in self.assemblies.iter().enumerate() {
                if a.holder.is_some() && !a.parts.is_empty() && a.pos.distance_2d_m(pos) <= radius {
                    indices.push(i);
                }
            }
        }
        indices
    }

    pub(crate) fn move_assembly(&mut self, i: usize, pos: WorldPos) {
        let a = &mut self.assemblies[i];
        if !a.is_carried_or_worn()
            && let Some(objects) = &mut self.action_objects
        {
            let old = self.region.patch_index_at_pos(a.pos.x_m, a.pos.y_m);
            let new = self.region.patch_index_at_pos(pos.x_m, pos.y_m);
            if old != new {
                objects.remove_loose(old, a.instance_id);
                objects.insert_loose(new, a.instance_id);
            }
        }
        a.pos = pos;
    }

    #[inline]
    fn assembly_index(&self, id: AssemblyId) -> Option<usize> {
        if let Some(objects) = &self.action_objects {
            objects.get_id_index(id)
        } else {
            self.assemblies.binary_search_by_key(&id, |a| a.instance_id).ok()
        }
    }

    pub(crate) fn set_holder(&mut self, ai: usize, holder: Option<AgentId>) {
        let a = &mut self.assemblies[ai];
        if a.holder == holder {
            return;
        }
        if let Some(objects) = &mut self.action_objects {
            let pi = self.region.patch_index_at_pos(a.pos.x_m, a.pos.y_m);
            match (a.holder, holder) {
                (None, Some(new)) => {
                    objects.remove_loose(pi, a.instance_id);
                    objects.add_held(new, a.instance_id);
                }
                (Some(old), None) => {
                    objects.remove_held(old, a.instance_id);
                    objects.insert_loose(pi, a.instance_id);
                }
                (Some(old), Some(new)) => {
                    objects.remove_held(old, a.instance_id);
                    objects.add_held(new, a.instance_id);
                }
                (None, None) => {}
            }
        }
        a.holder = holder;
    }

    pub(crate) fn sync_held_positions(&mut self, agent: AgentId) {
        let fast_idx = agent.raw().saturating_sub(1) as usize;
        let h_idx = if self.humans.get(fast_idx).is_some_and(|h| h.id == agent) {
            Some(fast_idx)
        } else {
            self.humans.iter().position(|h| h.id == agent)
        };
        if let Some(hi) = h_idx {
            let pos = self.humans[hi].pos;
            for i in self.held_indices(agent) {
                self.assemblies[i].pos = pos;
            }
            let worn_ids: [Option<AssemblyId>; 5] =
                std::array::from_fn(|zi| self.humans[hi].anatomy.skin_zones[zi].worn_assembly);
            for wid in worn_ids.into_iter().flatten() {
                if let Some(ai) = self.assembly_index(wid) {
                    self.assemblies[ai].pos = pos;
                }
            }
        }
    }

    /// Create a new single-part assembly from a part already carved out of existing matter.
    pub(crate) fn spawn_assembly(&mut self, part: PhysicalPart, pos: WorldPos, creator: Option<AgentId>, holder: Option<AgentId>) -> usize {
        let mut asm = AssemblyInstance::single_part(AssemblyId(self.next_assembly_id), pos, part, creator, self.time.tick);
        asm.created_s = self.time.elapsed_s;
        asm.weathered_s = self.time.elapsed_s;
        asm.holder = holder;
        self.next_assembly_id += 1;
        self.capabilities.record_mix_hash(asm.parts[0].physical_hash());
        let i = self.push_indexed_assembly(asm);
        self.check_for_pruning(i);
        i
    }

    fn push_indexed_assembly(&mut self, asm: AssemblyInstance) -> usize {
        let idx = self.assemblies.len();
        if let Some(objects) = &mut self.action_objects {
            objects.set_id_index(asm.instance_id, idx as u32);
            if let Some(holder) = asm.holder {
                objects.add_held(holder, asm.instance_id);
            } else if asm.worn_by.is_none() {
                let pi = self.region.patch_index_at_pos(asm.pos.x_m, asm.pos.y_m);
                objects.loose_by_patch[pi].push(asm.instance_id);
            }
        }
        self.assemblies.push(asm);
        idx
    }

    pub(crate) fn next_part(&mut self) -> PartId {
        let id = PartId(self.next_part_id);
        self.next_part_id += 1;
        id
    }

    /// Before changing an assembly's matter, register it for cleanup after the action.
    pub(crate) fn check_for_pruning(&mut self, i: usize) {
        if let Some(objects) = &mut self.action_objects {
            objects.prune.push(self.assemblies[i].instance_id);
        }
    }

    /// Drop depleted parts and tombstone emptied assemblies in O(1) without shifting `self.assemblies`.
    /// Call [`Self::compact_tombstones`] once at stage end to remove tombstones in a single linear pass.
    pub(crate) fn prune_empty_assemblies_deferred(&mut self) {
        if let Some(objects) = &mut self.action_objects {
            if objects.pruned_environment && objects.prune.is_empty() {
                return;
            }
            let mut candidates = std::mem::take(&mut objects.prune);
            if std::mem::replace(&mut objects.pruned_environment, true) {
                if candidates.len() > 1 {
                    candidates.sort_unstable();
                    candidates.dedup();
                }
                for id in candidates {
                    if let Some(i) = self.assembly_index(id) {
                        self.tombstone_assembly_if_empty(i);
                    }
                }
                return;
            }
            for i in 0..self.assemblies.len() {
                self.tombstone_assembly_if_empty(i);
            }
            return;
        }
        self.prune_empty_assemblies();
    }

    /// Drop parts and assemblies whose matter is all gone and immediately compact tombstones.
    pub(crate) fn prune_empty_assemblies(&mut self) {
        if self.action_objects.is_some() {
            self.prune_empty_assemblies_deferred();
            self.compact_tombstones();
            return;
        }
        let mut i = 0;
        while i < self.assemblies.len() {
            if !self.prune_assembly_unindexed(i) {
                i += 1;
            }
        }
    }

    fn tombstone_assembly_if_empty(&mut self, i: usize) -> bool {
        let aid = self.assemblies[i].instance_id;
        if let Some(objects) = &self.action_objects
            && objects.get_id_index(aid).is_none()
        {
            return false;
        }
        let parts = &self.assemblies[i].parts;
        if !parts.is_empty() && parts.iter().all(|p| {
            let dry = p.cached_dry_kg();
            dry > 1e-9 && dry + p.water_kg >= 1e-6
        }) {
            return false;
        }
        let pos = self.assemblies[i].pos;
        let pi = self.region.patch_index_at_pos(pos.x_m, pos.y_m);
        if !remove_depleted_parts(&mut self.assemblies[i], &mut self.region.patches[pi]) {
            return false;
        }
        let old_holder = self.assemblies[i].holder.take();
        let old_worn = self.assemblies[i].worn_by.take();
        if let Some((wearer_id, zone)) = old_worn
            && let Some(h) = self.humans.iter_mut().find(|h| h.id == wearer_id)
        {
            h.anatomy.skin_zone_mut(zone).clear_garment();
        }
        if let Some(objects) = &mut self.action_objects {
            if let Some(h) = old_holder {
                objects.remove_held(h, aid);
            } else if old_worn.is_none() {
                objects.remove_loose(pi, aid);
            }
            objects.set_id_index(aid, u32::MAX);
            objects.tombstones += 1;
        }
        true
    }

    fn compact_tombstones(&mut self) {
        let need = self.action_objects.as_ref().is_some_and(|o| o.tombstones > 0);
        if !need {
            return;
        }
        let mut write = 0usize;
        let len = self.assemblies.len();
        for read in 0..len {
            if !self.assemblies[read].parts.is_empty() {
                if write != read {
                    self.assemblies.swap(write, read);
                }
                write += 1;
            }
        }
        self.assemblies.truncate(write);
        if let Some(objects) = &mut self.action_objects {
            for (idx, a) in self.assemblies.iter().enumerate() {
                objects.set_id_index(a.instance_id, idx as u32);
            }
            objects.tombstones = 0;
        }
    }

    /// Returns true when the entire assembly was removed and the next one took its index.
    fn prune_assembly_unindexed(&mut self, i: usize) -> bool {
        let parts = &self.assemblies[i].parts;
        if !parts.is_empty() && parts.iter().all(|p| {
            let dry = p.cached_dry_kg();
            dry > 1e-9 && dry + p.water_kg >= 1e-6
        }) {
            return false;
        }
        let pos = self.assemblies[i].pos;
        let pi = self.region.patch_index_at_pos(pos.x_m, pos.y_m);
        if !remove_depleted_parts(&mut self.assemblies[i], &mut self.region.patches[pi]) {
            return false;
        }
        if let Some((wearer_id, zone)) = self.assemblies[i].worn_by.take()
            && let Some(h) = self.humans.iter_mut().find(|h| h.id == wearer_id)
        {
            h.anatomy.skin_zone_mut(zone).clear_garment();
        }
        self.assemblies.remove(i);
        true
    }

    pub(crate) fn record_physical_first<F: FnOnce(&mut CapabilityRecords, f64)>(&mut self, desc: &str, agent_id: Option<AgentId>, setter: F) {
        let days = self.time.total_days();
        setter(&mut self.capabilities, days);
        self.flight_recorder.push(FlightEvent::PhysicalFirst {
            tick: self.time.tick,
            elapsed_days: days,
            description: desc.to_string(),
            agent_id,
        });
        self.push_causal_event(None, agent_id, None, desc.to_string());
    }

    pub(crate) fn push_causal_event(&mut self, parent: Option<u64>, agent: Option<AgentId>, assembly: Option<AssemblyId>, summary: String) {
        if self.causal_log.len() >= 4096 {
            self.causal_log.pop_front();
        }
        let resolved_parent = parent.or_else(|| {
            self.causal_log
                .iter()
                .rev()
                .find(|ev| (agent.is_some() && ev.subject_agent == agent) || (assembly.is_some() && ev.subject_assembly == assembly))
                .map(|ev| ev.event_id)
        });
        let id = self.next_causal_event_id;
        self.next_causal_event_id += 1;
        self.causal_log.push_back(CausalEvent {
            event_id: id,
            tick: self.time.tick,
            parent_event_id: resolved_parent,
            subject_agent: agent,
            subject_assembly: assembly,
            summary,
        });
    }
}

/// Contact heat exchange between two touching parts: conduction through the contact patch plus
/// radiation between their surfaces.
pub(crate) fn exchange_parts(a: &mut PhysicalPart, b: &mut PhysicalPart, dt_s: f64) {
    let ta = f64::from(a.temp_k);
    let tb = f64::from(b.temp_k);
    let h_rad = 0.9 * 5.67e-8 * (ta * ta + tb * tb) * (ta + tb);
    let area = a.surface_area_m2().min(b.surface_area_m2()) * 0.3;
    let g = (30.0 + h_rad) * area;
    let q = pair_exchange_j(a.heat_j, a.heat_capacity_j_k(), b.heat_j, b.heat_capacity_j_k(), g, dt_s);
    a.heat_j += q;
    b.heat_j -= q;
    a.sync();
    b.sync();
}

/// Food energy a body could draw from a part (J), from its 24-element matter bio_utility & enthalpy.
pub(crate) fn edible_energy_j(p: &PhysicalPart, table: &MaterialTable) -> f64 {
    let bio = f64::from(p.props().bio_utility);
    if bio <= 0.0 {
        0.0
    } else {
        bio * p.chemical_energy_j(table)
    }
}

/// The best-insulating enclosure within 4 m of `pos`, from (position, enclosure) pairs.
fn best_enclosure_near(enclosures: impl Iterator<Item = (WorldPos, (f32, f32, f32))>, pos: WorldPos) -> Option<(f32, f32, f32)> {
    enclosures.filter(|(p, _)| p.distance_2d_m(pos) < 4.0).map(|(_, e)| e).max_by(|a, b| a.0.total_cmp(&b.0))
}

/// Return depleted parts and their 24-element bindings to the patch, reindexing connected parts.
pub(crate) fn remove_depleted_parts(asm: &mut AssemblyInstance, patch: &mut soc_world::WorldPatch) -> bool {
    let deposit_binding = |j: &soc_objects::PhysicalJoint, patch: &mut soc_world::WorldPatch| {
        patch.ground.add_loose_matter(&j.binding_matter);
        patch.add_heat(j.binding_matter.enthalpy_j);
    };
    let mut k = 0;
    while k < asm.parts.len() {
        let joined = asm.joints.iter().any(|j| j.part_a_idx as usize == k || j.part_b_idx as usize == k);
        let no_solid = asm.parts[k].dry_kg() <= 1e-9;
        if (asm.parts[k].total_kg() < 1e-6 && !joined) || no_solid {
            let p = asm.parts.remove(k);
            asm.joints.retain(|j| {
                let holds = j.part_a_idx as usize == k || j.part_b_idx as usize == k;
                if holds {
                    patch.ground.add_loose_matter(&j.binding_matter);
                    patch.add_heat(j.binding_matter.enthalpy_j);
                }
                !holds
            });
            patch.ground.add_loose_matter(&p.matter);
            patch.ground.soil_water_kg += p.water_kg;
            patch.add_heat(p.heat_j);
            for j in asm.joints.iter_mut() {
                if j.part_a_idx as usize > k {
                    j.part_a_idx -= 1;
                }
                if j.part_b_idx as usize > k {
                    j.part_b_idx -= 1;
                }
            }
        } else {
            k += 1;
        }
    }
    if asm.parts.is_empty() {
        for j in &asm.joints {
            deposit_binding(j, patch);
        }
        return true;
    }
    false
}

fn hot_or_burning(assembly: &AssemblyInstance) -> bool {
    assembly.is_burning() || assembly.max_temp_k() > HOT_K
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::save::SaveFile;
    use soc_core::{SeedSpec, SettlementId};

    fn cfg(seed: u64) -> ScenarioConfig {
        ScenarioConfig {
            seed: SeedSpec::Fixed(seed),
            fine_grid_size: 16,
            ..Default::default()
        }
    }

    #[test]
    fn progressive_peer_search_preserves_grid_order_and_sight_boundaries() {
        let sim = Simulation::new(cfg(42)).unwrap();
        let mut h = sim.humans[0].clone();
        let pos = WorldPos::new(128.0, 128.0, 0);
        h.pos = pos;
        let (left_id, right_id) = (AgentId::new(900), AgentId::new(901));
        let sight = 100.0;
        let mut grid = FlatSpatialGrid::new(16, 16.0);
        let mut check = |h: &HumanAgent, peers: &[Peer], expected: Option<WorldPos>| {
            let items: Vec<_> = peers.iter().enumerate().map(|(i, p)| (i as u32, p.1.x_m, p.1.y_m)).collect();
            grid.rebuild(16, 16.0, &items);
            let full = perceive_peers(Some(&grid), peers, h, sight, false);
            assert_eq!(full.0, expected);
            assert_eq!(perceive_peers(Some(&grid), peers, h, sight, true), full);
        };
        for offset in [0.5, 2.0, 7.0, 12.0, 30.0, 100.0, 100.1] {
            let left = WorldPos::new(pos.x_m - offset, pos.y_m, 0);
            let right = WorldPos::new(pos.x_m + offset, pos.y_m, 0);
            let mut peers = [
                (h.id, pos, true, 1.0),
                (AgentId::new(902), pos, false, 1.0),
                (right_id, right, true, 0.3),
                (left_id, left, true, 0.9),
            ];
            h.bond = None;
            check(&h, &peers, (offset <= sight).then_some(left));
            // A partner wins from further off, even from beyond the short search.
            h.bond = Some(right_id);
            peers[2].1 = WorldPos::new(pos.x_m + offset * 2.4, pos.y_m, 0);
            let partner_in_sight = offset * 2.4 <= sight;
            check(&h, &peers, if partner_in_sight { Some(peers[2].1) } else { (offset <= sight).then_some(left) });
        }
    }

    #[test]
    fn newly_eligible_passenger_requires_full_peer_search() {
        let sim = Simulation::new(cfg(42)).unwrap();
        let objects = ActionObjects::new(&sim.region, &[], &sim.humans, sim.next_agent_id, 0);
        let mut peers: Vec<_> = sim.humans.iter().map(|h| (h.id, h.pos, true, 0.0)).collect();
        peers[0].1.x_m += 20.0;
        peers[0].2 = false;
        assert!(objects.peer_positions_current(&peers));
        peers[0].2 = true;
        assert!(!objects.peer_positions_current(&peers));
    }

    #[test]
    fn depleted_harvest_search_preserves_remote_food_ties_and_exhaustion() {
        let table = MaterialTable::builtin().unwrap();
        let mut sim = Simulation::new(cfg(42)).unwrap();
        let ecology = &mut sim.ecology;
        ecology.plants.truncate(3);
        for (i, plant) in ecology.plants.iter_mut().enumerate() {
            plant.pos = WorldPos::new(110.0 - 10.0 * i as f64, 100.0, 0);
            plant.id = 3 - i as u64;
            plant.harvest_kg = 1.0;
            plant.harvest_mat_id = if i == 1 { 36 } else { 34 }; // Toxic plant between two fruit plants.
        }
        ecology.reindex(&sim.region);
        let mut search = ForageSearch::WatchForDepletion;
        assert_eq!(search.nearest(ecology, table, WorldPos::new(5.0, 5.0, 0), 80.0), None);
        assert!(matches!(search, ForageSearch::Remaining(_)));
        let pos = WorldPos::new(100.0, 100.0, 0);
        for expected in [Some(2), Some(0), None] {
            assert_eq!(search.nearest(ecology, table, pos, 10.0), expected);
            assert_eq!(ForageSearch::Grid.nearest(ecology, table, pos, 10.0), expected);
            if let Some(i) = expected {
                ecology.plants[i].harvest_kg = 0.05;
            }
        }
    }

    #[test]
    fn inv04_determinism_straight_vs_save_reload_vs_multithread() {
        let mut sim_straight = Simulation::new(cfg(42)).unwrap();
        sim_straight.set_threads(1);
        for _ in 0..40 {
            let r = sim_straight.step();
            assert!(r.violation.is_none(), "violation: {:?}", r.violation);
        }
        let hash_straight = sim_straight.state_hash();

        let mut sim_half = Simulation::new(cfg(42)).unwrap();
        sim_half.set_threads(1);
        for _ in 0..20 {
            sim_half.step();
        }
        let bytes = SaveFile::from_sim(&sim_half, None, None).to_bytes().unwrap();
        let mut sim_reloaded = SaveFile::from_bytes(&bytes).unwrap().sim;
        sim_reloaded.set_threads(1);
        for _ in 0..20 {
            sim_reloaded.step();
        }
        let hash_reloaded = sim_reloaded.state_hash();

        let mut sim_mt = Simulation::new(cfg(42)).unwrap();
        sim_mt.set_threads(MAX_THREADS);
        for _ in 0..40 {
            sim_mt.step();
        }
        let hash_mt = sim_mt.state_hash();

        assert_eq!(hash_straight, hash_reloaded, "save/reload hash mismatch!");
        assert_eq!(hash_straight, hash_mt, "1-thread vs 8-thread hash mismatch!");
    }

    /// Grids at or above `PARALLEL_GRID_CROSSOVER` split per-patch work across threads.
    #[test]
    fn inv04_parallel_grid_is_independent_of_thread_count() {
        let mut big = cfg(7);
        big.fine_grid_size = 128;
        let start = Simulation::new(big).unwrap();
        let hash_with = |threads: usize| {
            let mut sim = start.clone();
            sim.set_threads(threads);
            for _ in 0..60 {
                assert!(sim.step().violation.is_none());
            }
            sim.state_hash()
        };
        let one = hash_with(1);
        assert_eq!(one, hash_with(2), "1-thread vs 2-thread hash mismatch!");
        assert_eq!(one, hash_with(MAX_THREADS), "1-thread vs {MAX_THREADS}-thread hash mismatch!");
    }

    #[test]
    fn step_batch_matches_single_steps_and_stops_on_request() {
        let mut single = Simulation::new(cfg(42)).unwrap();
        let mut batched = single.clone();
        for _ in 0..25 {
            single.step();
        }
        batched.step_batch(100, |sim, _| sim.time.tick < 25);
        assert_eq!(batched.time.tick, 25);
        assert_eq!(single.state_hash(), batched.state_hash());
        assert!(batched.action_objects.is_none());
    }

    #[test]
    fn inv01_inv02_hold_over_ten_days_of_full_simulation() {
        let mut sim = Simulation::new(cfg(7)).unwrap();
        let table = MaterialTable::builtin().unwrap();
        let end = 10.0 * 86_400.0;
        while sim.time.elapsed_s < end {
            let r = sim.step();
            assert!(r.violation.is_none(), "violation: {:?}", r.violation);
        }
        assert!(sim.check_conservation(table).is_none());
    }

    #[test]
    fn combined_conservation_pass_agrees_with_the_independent_totals() {
        let table = MaterialTable::builtin().unwrap();
        let mut sim = Simulation::new(cfg(42)).unwrap();
        let group: Vec<_> = sim.humans.iter().rev().take(4).map(|h| h.id).collect();
        sim.summarize_group(SettlementId(1), &group);
        let (_, violation) = sim.run_for_days(3.0, false);
        assert!(violation.is_none());
        // The combined pass adds subtotals, so the last digits round differently.
        let same = |a: f64, b: f64| (a - b).abs() <= 1e-12 * a.abs().max(b.abs());
        let (stores, energy_j) = sim.conserved_stores(table);
        let independent = sim.inventory();
        assert!(stores.elem_kg.iter().zip(&independent.elem_kg).all(|(a, b)| same(*a, *b)));
        assert!(stores.kg.iter().zip(&independent.kg).all(|(a, b)| same(*a, *b)));
        assert!(same(energy_j, sim.stored_energy_j(table)));
    }

    #[test]
    fn random_seed_is_resolved_and_recorded() {
        let sim = Simulation::new(ScenarioConfig { fine_grid_size: 16, ..Default::default() }).unwrap();
        assert!(sim.config.seed.fixed().is_some());
    }

    #[test]
    fn action_lookups_follow_pickup_movement_and_removal() {
        let mut sim = Simulation::new(cfg(42)).unwrap();
        sim.action_objects = Some(ActionObjects::new(
            &sim.region,
            &sim.assemblies,
            &sim.humans,
            sim.next_agent_id,
            sim.next_assembly_id,
        ));
        sim.prune_empty_assemblies();

        let old = WorldPos::new(16.5, 16.0, 0);
        let new = WorldPos::new(63.5, 16.0, 0);
        let part_id = sim.next_part();
        let part = PhysicalPart::new(
            part_id,
            MaterialMix::pure(1),
            PartGeometry::from_box_and_edge(0.1, 0.1, 0.1, 1.0, 5000.0, 1.0),
            1.0,
            293.0,
        );
        let i = sim.spawn_assembly(part, old, None, None);
        let id = sim.assemblies[i].instance_id;
        assert_eq!(sim.nearest_loose(WorldPos::new(15.5, 16.0, 0), 1.0, |a| a.instance_id == id), Some(i));

        let person = sim.humans[0].id;
        sim.set_holder(i, Some(person));
        sim.move_assembly(i, new);
        assert!(!sim.nearby_assemblies(old, 2.0).contains(&i));
        assert!(sim.nearby_assemblies(new, 1.0).contains(&i));
        assert!(sim.held_indices(person).contains(&i));
        assert_eq!(sim.nearest_loose(new, 1.0, |a| a.instance_id == id), None);

        sim.check_for_pruning(i);
        sim.assemblies[i].parts[0].take_fraction(1.0);
        sim.prune_empty_assemblies();
        assert!(sim.assembly_index(id).is_none());
        assert!(!sim.held_indices(person).contains(&i));
        assert!(!sim.nearby_assemblies(new, 1.0).contains(&i));
    }

    #[test]
    fn reused_action_lookups_match_single_steps_across_a_death() {
        let mut single = Simulation::new(cfg(42)).unwrap();
        single.humans[0].death_cause = Some(DeathCause::Accident);
        let mut continuous = single.clone();
        while single.time.total_days() < 4.0 {
            assert!(single.step().violation.is_none());
        }
        let (result, violation) = continuous.run_for_days(4.0, false);
        assert_eq!(result, RunOutcome::Completed);
        assert!(violation.is_none());
        assert_eq!(continuous.deaths_by_cause[DeathCause::Accident as usize], 1);
        assert_eq!(single.state_hash(), continuous.state_hash());
        assert!(continuous.action_objects.is_none());
    }

    #[test]
    fn winter_food_counts_only_if_it_remains_edible_in_an_enclosure() {
        let table = MaterialTable::builtin().unwrap();
        let mut sim = Simulation::new(cfg(42)).unwrap();
        let pos = WorldPos::new(32.0, 32.0, 0);
        let creator = Some(sim.humans[0].id);
        let dome_geom = PartGeometry::shell(1.6, 1.6, 1.2, 0.08, 1.5, [0.0, 0.0, -1.0], 0.02, 20.0);
        let dome = PhysicalPart::new(sim.next_part(), MaterialMix::pure(1), dome_geom, 20.0, 293.0);
        let _enclosure = sim.spawn_assembly(dome, pos, creator, None);
        sim.derive_patch_structures(table);
        let food_part = PhysicalPart::new(
            sim.next_part(),
            MaterialMix::pure(34),
            PartGeometry::from_box_and_edge(0.1, 0.1, 0.1, 0.5, 5000.0, 1.0),
            0.5,
            293.0,
        );
        // Outside the cavity footprint -> does NOT count as sheltered storage.
        let outside_pos = WorldPos::new(pos.x_m + 10.0, pos.y_m, 0);
        let food = sim.spawn_assembly(food_part, outside_pos, creator, None);
        sim.time.tick = 1;
        sim.sky.season_factor = -1.0;
        sim.observe_storage(false, table);
        sim.sky.season_factor = 1.0;
        sim.observe_storage(true, table);
        assert!(sim.capabilities.first_winter_stored_food_day.is_none());

        // Move the food physically INSIDE the geometric cavity footprint (zero StoragePlacement tag!).
        sim.move_assembly(food, pos);
        sim.time.tick += 1;
        sim.sky.season_factor = -1.0;
        sim.observe_storage(false, table);

        let mut spoiled = sim.clone();
        spoiled.assemblies[food].parts[0].microbes.load_0_1 = 1.0;
        spoiled.assemblies[food].parts[0].microbe_load = 1.0;
        spoiled.sky.season_factor = 1.0;
        spoiled.observe_storage(true, table);
        assert!(spoiled.capabilities.first_winter_stored_food_day.is_none());

        let mut removed = sim.clone();
        removed.set_holder(food, creator);
        removed.sky.season_factor = 1.0;
        removed.observe_storage(true, table);
        assert!(removed.capabilities.first_winter_stored_food_day.is_none());

        sim.sky.season_factor = 1.0;
        sim.observe_storage(true, table);
        assert!(sim.capabilities.first_winter_stored_food_day.is_some());
    }

    #[test]
    fn fire_that_extinguishes_inside_a_world_step_can_still_be_sustained() {
        let mut sim = Simulation::new(cfg(42)).unwrap();
        let part_id = sim.next_part();
        let mut fuel = PhysicalPart::new(
            part_id, MaterialMix::pure(27),
            PartGeometry::from_box_and_edge(0.3, 0.08, 0.08, 1.0, 5000.0, 1.0), 1.0, 600.0,
        );
        fuel.burning = true;
        let i = sim.spawn_assembly(fuel, WorldPos::new(16.0, 16.0, 0), None, None);

        sim.observe_fires(&[i], 590.0);
        assert!(sim.capabilities.first_sustained_fire_day.is_none());
        sim.observe_fires(&[i], 10.0);
        sim.assemblies[i].parts[0].burning = false;
        sim.observe_fires(&[i], 10.0);
        assert!(sim.fire_age_s.is_empty());
        assert!(sim.capabilities.first_sustained_fire_day.is_some());
    }

    #[test]
    fn m4_summarize_and_expand_conserve_people_goods_and_knowledge() {
        let table = MaterialTable::builtin().unwrap();
        let mut sim = Simulation::new(cfg(11)).unwrap();
        for _ in 0..6 {
            sim.step();
        }
        let before_inv = sim.inventory();
        let before_e = sim.stored_energy_j(table);
        let before_living = sim.living_count();
        let group: Vec<AgentId> = sim.humans.iter().take(4).map(|h| h.id).collect();
        let rules_before: usize = sim.humans.iter().take(4).map(|h| h.mind.world_model.active_learned_links()).sum();
        let hashes_before: Vec<[u8; 32]> = sim
            .humans
            .iter()
            .map(|h| {
                let mut c = CanonicalHasher::new();
                h.hash_into(&mut c);
                c.finalize()
            })
            .collect();

        let si = sim.summarize_group(SettlementId(1), &group);
        assert_eq!(sim.settlements[si].population(), 4);
        assert_eq!(sim.settlements[si].rule_count(), rules_before);
        assert_eq!(sim.living_count(), before_living);
        assert_eq!(sim.humans.len(), 8);
        // Nothing appeared or vanished in the move.
        let after_inv = sim.inventory();
        for (id, (a, b)) in before_inv.kg.iter().zip(&after_inv.kg).enumerate() {
            assert!((a - b).abs() < 1e-9, "material {id} changed");
        }
        assert!((sim.stored_energy_j(table) - before_e).abs() < 1e-6 * before_e.abs());

        sim.expand_settlement(si);
        let hashes_after: Vec<[u8; 32]> = sim
            .humans
            .iter()
            .map(|h| {
                let mut c = CanonicalHasher::new();
                h.hash_into(&mut c);
                c.finalize()
            })
            .collect();
        assert_eq!(hashes_before, hashes_after, "people come back exactly as they left");
    }

    #[test]
    fn m4_death_in_summary_retains_matter_and_updates_population() {
        let table = MaterialTable::builtin().unwrap();
        let mut sim = Simulation::new(cfg(42)).unwrap();
        let agent = sim.humans[0].id;
        let settlement = sim.summarize_group(SettlementId(1), &[agent]);
        let body = &mut sim.settlements[settlement].people[0];
        body.tissue_kg = body.nominal_kg().0 * (crate::human::STARVATION_FLOOR - 0.01);
        body.heat_j = body.heat_capacity_j_k(table) * crate::human::CORE_SET_POINT_K;
        body.sync(table);
        sim.mass_ledger = MassLedger::from_start(&sim.inventory());
        sim.energy_ledger.start_j = sim.stored_energy_j(table);

        assert_eq!(sim.build_telemetry_sample().living_agents, 12);
        let step = sim.step_with_dt(3600.0, CadenceTier::Macro);
        assert!(step.violation.is_none(), "{:?}", step.violation);
        assert_eq!(sim.settlements[settlement].population(), 0);
        assert_eq!(sim.deaths_by_cause[DeathCause::Starvation as usize], 1);
        assert_eq!(sim.build_telemetry_sample().living_agents, 11);
        assert!(sim.check_conservation(table).is_none());
    }

    #[test]
    fn m4_summarized_mode_matches_full_simulation_on_a_test_region() {
        let table = MaterialTable::builtin().unwrap();
        let mut full = Simulation::new(cfg(12)).unwrap();
        for _ in 0..4 {
            full.step();
        }
        let mut summ = full.clone();
        let group: Vec<AgentId> = summ.humans.iter().rev().take(4).map(|h| h.id).collect();
        let rules_start: usize = summ.humans.iter().filter(|h| group.contains(&h.id)).map(|h| h.mind.world_model.active_learned_links()).sum();
        let si = summ.summarize_group(SettlementId(1), &group);

        let end = full.time.elapsed_s + 2.0 * 86_400.0;
        while full.time.elapsed_s < end {
            assert!(full.step().violation.is_none());
        }
        while summ.time.elapsed_s < end {
            let r = summ.step();
            assert!(r.violation.is_none(), "violation: {:?}", r.violation);
        }
        assert!(summ.check_conservation(table).is_none(), "mass and energy hold with a summarized settlement");

        // People: the same group is alive either way.
        let alive_full = full.humans.iter().filter(|h| group.contains(&h.id) && h.alive).count() as u32;
        assert_eq!(summ.settlements[si].population(), alive_full);
        // Bodies: two days of the same physics leave them in the same shape.
        let tissue = |hs: &mut dyn Iterator<Item = &HumanAgent>| {
            let v: Vec<f64> = hs.map(HumanAgent::tissue_ratio).collect();
            v.iter().sum::<f64>() / v.len().max(1) as f64
        };
        let t_full = tissue(&mut full.humans.iter().filter(|h| group.contains(&h.id)));
        let t_summ = tissue(&mut summ.settlements[si].people.iter());
        assert!((t_full - t_summ).abs() < 0.06, "tissue full {t_full:.3} vs summarized {t_summ:.3}");
        // Knowledge: nothing the group knew is lost while summarized.
        assert_eq!(summ.settlements[si].rule_count(), rules_start);
    }

    #[test]
    fn phase0_supports_solo_multiband_500_founders_and_sandbox_conservation() {
        let table = MaterialTable::builtin().unwrap();

        // 1. Solo survivor
        let solo_cfg = soc_core::ScenarioPreset::SoloSurvivor.build(soc_core::SeedSpec::Fixed(7));
        let mut solo = Simulation::new(solo_cfg).unwrap();
        assert_eq!(solo.living_count(), 1);
        assert!(solo.step().violation.is_none());

        // 2. Two rival bands at distinct drop pins
        let mut two_cfg = soc_core::ScenarioPreset::TwoRivalBands.build(soc_core::SeedSpec::Fixed(8));
        two_cfg.fine_grid_size = 32;
        let two = Simulation::new(two_cfg).unwrap();
        assert_eq!(two.living_count(), 24);
        let b0 = two.humans.iter().find(|h| h.band_id == 0).unwrap().pos;
        let b1 = two.humans.iter().find(|h| h.band_id == 1).unwrap().pos;
        assert!(b0.distance_2d_m(b1) > 150.0, "bands spawned at distinct drop zones");

        // 3. 500 founders across 2 bands
        let mut big_cfg = cfg(9);
        big_cfg.bands = vec![
            soc_core::FoundingBandConfig {
                name: "West".into(),
                count: 250,
                sex_distribution: SexDistribution::Binomial { female_prob: 0.5 },
                drop_zone: DropZoneSpec::NormalizedCoord { x: 0.3, y: 0.5 },
                ..Default::default()
            },
            soc_core::FoundingBandConfig {
                name: "East".into(),
                count: 250,
                sex_distribution: SexDistribution::ExactFemales { females: 125 },
                drop_zone: DropZoneSpec::NormalizedCoord { x: 0.7, y: 0.5 },
                ..Default::default()
            },
        ];
        let mut big = Simulation::new(big_cfg).unwrap();
        assert_eq!(big.living_count(), 500);
        assert!(big.step().violation.is_none());

        // 4. Canonical mode forbids sandbox mutations; Sandbox mode allows & preserves INV-01/02.
        let mut canon = Simulation::new(cfg(10)).unwrap();
        let item = SandboxKitItem {
            material_id: 61,
            mass_kg: 2.0,
            edge_radius_um: 500.0,
            cavity_vol_m3: 0.0,
            temp_k: 300.0,
        };
        assert!(canon.sandbox_spawn_item(&item, WorldPos::new(100.0, 100.0, 0)).is_err());

        let mut sb_cfg = soc_core::ScenarioPreset::PhysicsSandbox.build(soc_core::SeedSpec::Fixed(10));
        sb_cfg.fine_grid_size = 16;
        let mut sb = Simulation::new(sb_cfg).unwrap();
        let spawned = sb.sandbox_spawn_item(&item, WorldPos::new(100.0, 100.0, 0)).unwrap();
        sb.sandbox_heat_assembly(spawned, 25_000.0).unwrap();
        assert!(sb.check_conservation(table).is_none());
        assert!(sb.step().violation.is_none());
    }
}
