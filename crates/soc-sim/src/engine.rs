//! The master tick (PRD 5.1) on conserving physics.
//!
//! Every kilogram lives in exactly one store (patch pools, plants, animals, object parts, human
//! bodies) and every joule in a heat, latent or chemical store. Stages move matter and energy
//! between stores; reactions and boundary fluxes are booked in the [`MassLedger`] and
//! [`EnergyLedger`], and INV-01/INV-02 compare a fresh inventory against them.

use crate::body;
use crate::human::{DeathCause, HumanAgent, HumanSex, InheritedTraits, TISSUE};
use crate::invariants::{InvariantKind, InvariantViolation};
use crate::operators::{OperatorContext, execute_operator};
use crate::settlement::SummarizedSettlement;
use crate::telemetry::{CausalEvent, FlightEvent, FlightRecorder, StallDetector, StallSignature, WorldEnvelopeSample};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::json;
use smallvec::SmallVec;
use std::collections::{BTreeMap, BTreeSet};
use soc_core::observability::{EventLevel, OpContext, events, record_event, record_state_transition};
use soc_core::{
    AgeProfile, AgentId, AssemblyId, CadenceTier, CanonicalHasher, DropZoneSpec, EnergyLedger, Inventory, MassLedger,
    PartId, SandboxKitItem, ScenarioConfig, SeedStreams, SexDistribution, SimTime, SplitMix64, StartKit, StreamDomain,
    WorldPos,
};
use soc_biology::{EcologyState, SpeciesCatalog};
use soc_matter::{MaterialMix, MaterialTable, chem};
use soc_mind::{ExperimentStrategy, IntendedAction, ObsVec, mutual_intelligibility};
use soc_objects::{AssemblyInstance, PartGeometry, PhysicalPart, evaluate_enclosure};
use soc_world::{
    CoarsePlanet, FineRegion, ReactionTerms, SkyState, compute_sky_with_planet, pair_exchange_j, step_part_fire,
    step_reduction, update_part_condition,
};

/// Mass tolerance for INV-01 (kg, PRD 4.2).
pub const MASS_TOLERANCE_KG: f64 = 1e-4;
/// Environment (air, weather, water) runs on its own slower clock; its exchanges are exact.
const ENV_INTERVAL_S: f64 = 600.0;
/// Longest single fire/condition sub-step for hot or burning objects (s).
const HOT_SUBSTEP_S: f64 = 10.0;
/// How stale a cold object's condition may get before it catches up (s).
const WEATHER_INTERVAL_S: f64 = 600.0;
/// Longest single body heat/metabolism sub-step (s); keeps shivering feedback stable.
const BODY_SUBSTEP_S: f64 = 300.0;
/// Body substep while core temperature or water is out of the safe band (s).
const BODY_TROUBLE_SUBSTEP_S: f64 = 60.0;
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
const WATCH_M: f64 = 8.0;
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

/// Object lookups used while the environment, body, and action stages are running.
#[derive(Debug, Clone, Default)]
struct ActionObjects {
    held: BTreeMap<AgentId, BTreeSet<AssemblyId>>,
    by_patch: Vec<Vec<AssemblyId>>,
    ids: Vec<AssemblyId>,
    prune: BTreeSet<AssemblyId>,
    pruned_environment: bool,
}

impl ActionObjects {
    fn new(region: &FineRegion, assemblies: &[AssemblyInstance]) -> Self {
        let mut objects = Self {
            by_patch: vec![Vec::new(); region.patches.len()],
            ids: Vec::with_capacity(assemblies.len()),
            ..Self::default()
        };
        for a in assemblies {
            objects.ids.push(a.instance_id);
            let patch = region.patch_index_at_pos(a.pos.x_m, a.pos.y_m);
            objects.by_patch[patch].push(a.instance_id);
            if let Some(holder) = a.holder {
                objects.held.entry(holder).or_default().insert(a.instance_id);
            }
        }
        objects
    }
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
    pub causal_log: Vec<CausalEvent>,
    /// Runtime thread count (never affects state hash, INV-04).
    #[serde(skip)]
    pub threads: usize,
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

            // Natural raw loose stones, clay lumps, deadwood, and ore nodules around this band's valley.
            let loose_count = if config.bands.len() == 1 { 42usize } else { (42 / config.bands.len()).max(14) };
            for idx in 0..loose_count {
                let mat_id = raw_ground_mats[idx % raw_ground_mats.len()];
                let x = (drop_x + world_rng.range_f64(-90.0, 90.0)).clamp(1.0, world_span - 1.0);
                let y = (drop_y + world_rng.range_f64(-90.0, 90.0)).clamp(1.0, world_span - 1.0);
                let mass = world_rng.range_f32(0.4, 2.5);
                let ground_t = region.patch_at_pos(x, y).air.temp_k;
                let geom = PartGeometry::from_box_and_edge(0.14, 0.10, 0.06, mass, 4500.0, 1.3);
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
            causal_log: Vec::new(),
            threads: 1,
            action_objects: None,
            op_ctx: None,
        };
        sim.mass_ledger = MassLedger::from_start(&sim.inventory());
        sim.energy_ledger.start_j = sim.stored_energy_j(table);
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
        for (id, kg) in inv.kg.iter().enumerate() {
            if *kg > 0.0 {
                self.mass_ledger.boundary(id as u16, *kg);
            }
        }
        self.energy_ledger.boundary_j += asm.total_thermal_energy_j(table) + asm.total_chemical_energy_j(table);
        self.assemblies.push(asm);
        self.action_objects = None;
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
            self.energy_ledger.boundary_j += part.heat_j - before;
            part.sync();
        }
        Ok(())
    }

    /// The resolved world seed.
    pub fn seed(&self) -> u64 {
        self.config.seed_value()
    }

    pub fn set_threads(&mut self, threads: usize) {
        self.threads = threads.max(1);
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
            let theirs = a.holder.is_some_and(|hid| members.contains(&hid));
            let at_home = a.holder.is_none() && people.iter().any(|h| h.pos.distance_2d_m(a.pos) <= 10.0);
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

    /// Book one reaction (already applied to the stores) in the mass ledger.
    pub(crate) fn book(&mut self, mut terms: ReactionTerms) {
        if !terms.is_empty() {
            self.mass_ledger.react(&mut terms);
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

    /// Canonical BLAKE3 state hash (INV-04).
    pub fn state_hash(&self) -> [u8; 32] {
        let mut h = CanonicalHasher::new();
        self.config.hash_into(&mut h);
        h.write_u64(self.time.tick);
        h.write_f64(self.time.elapsed_s);
        h.write_u16(self.time.start_day_of_year);
        self.sky.hash_into(&mut h);
        self.planet.hash_into(&mut h);
        self.region.hash_into(&mut h);
        self.ecology.hash_into(&mut h);
        h.write_u32(self.humans.len() as u32);
        for agent in &self.humans {
            agent.hash_into(&mut h);
        }
        h.write_u32(self.assemblies.len() as u32);
        for asm in &self.assemblies {
            asm.hash_into(&mut h);
        }
        h.write_u32(self.settlements.len() as u32);
        for s in &self.settlements {
            s.hash_into(&mut h);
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
        for masses in [
            &self.mass_ledger.start_kg,
            &self.mass_ledger.boundary_kg,
            &self.mass_ledger.reacted_kg,
        ] {
            h.write_u64(masses.len() as u64);
            for &mass in masses {
                h.write_f64(mass);
            }
        }
        h.write_u64(self.mass_ledger.reaction_count);
        h.write_f64(self.energy_ledger.start_j);
        h.write_f64(self.energy_ledger.solar_in_j);
        h.write_f64(self.energy_ledger.radiation_out_j);
        h.write_f64(self.energy_ledger.boundary_j);
        h.write_u64(self.fire_age_s.len() as u64);
        for &(p, s) in &self.fire_age_s {
            h.write_u32(p);
            h.write_f64(s);
        }
        self.capabilities.hash_into(&mut h);
        self.stall_detector.hash_into(&mut h);
        h.finalize()
    }

    /// Deterministic variable time step chosen strictly from world state (never wall-clock).
    /// Anything hot or burning, or a body in danger, needs minute steps; otherwise the world
    /// moves an hour at a time.
    pub fn choose_cadence(&self) -> CadenceTier {
        // Fine steps run only where something fast is happening (PRD 3.2): fires and hot objects
        // substep on their own in Stage 2, a body in trouble substeps on its own in Stage 3, and
        // cold objects weather lazily. The world steps finely only where people and fast physics
        // meet: someone tending something burning or hot (an ember dies in minutes, so fire and
        // hands must take turns) or a predator encounter, where seconds decide who lives.
        let alarmed = self.humans.iter().any(|h| h.alive && h.drives.fear > 0.85);
        if alarmed || self.anyone_at_a_fire() { CadenceTier::Body } else { CadenceTier::Macro }
    }

    /// Whether a living person holds, or stands within reach of, something burning or hot.
    fn anyone_at_a_fire(&self) -> bool {
        self.assemblies.iter().any(|a| {
            hot_or_burning(a) && self.humans.iter().any(|h| {
                h.alive && !h.is_infant() && (a.holder == Some(h.id) || a.pos.distance_2d_m(h.pos) <= REACH_M * 2.0)
            })
        })
    }

    /// Whether this person needs to react before their regular action slot is due.
    fn in_fast_situation(&self, h: &HumanAgent) -> bool {
        h.body_in_trouble()
            || h.drives.fear > 0.85
            || (!h.is_infant() && self.nearby_assemblies(h.pos, REACH_M * 2.0).into_iter()
                .chain(self.held_indices(h.id))
                .any(|i| hot_or_burning(&self.assemblies[i])))
    }

    /// Execute one full step of the strict 7-stage Master Tick DAG (PRD 5.1).
    pub fn step(&mut self) -> StepResult {
        let tier = self.choose_cadence();
        let dt_s = tier.dt_seconds();
        self.step_with_dt(dt_s, tier)
    }

    pub fn step_with_dt(&mut self, dt_s: f64, tier: CadenceTier) -> StepResult {
        let table = MaterialTable::builtin().expect("builtin 200-material table");
        let catalog = SpeciesCatalog::builtin();
        self.time.advance(dt_s);

        // === STAGE 1: Sky & outside inputs ===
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
            self.action_objects = Some(ActionObjects::new(&self.region, &self.assemblies));
        }
        if let Some(objects) = &mut self.action_objects {
            objects.pruned_environment = false;
        }
        self.stage2_environment(dt_s, table);

        // Stages 3-5 run in action slots: thinking is event-driven (PRD 3.2), so a person decides
        // again whenever an action ends rather than once per macro step, and the body exchanges
        // heat and digests between actions so work heat is shed as it is made.
        let slots = ((dt_s / ACTION_SLOT_S).ceil() as usize).max(1);
        let slot_dt = dt_s / slots as f64;
        let step_start_s = self.time.elapsed_s - dt_s;
        for p in &mut self.region.patches {
            p.forced_airflow_m_s = 0.0;
        }
        for k in 0..slots {
            // Who runs in this slot, and for how long: people where something fast is happening
            // every slot, everyone else once a full action slot is owed (event-driven thinking).
            let slot_end = step_start_s + (k + 1) as f64 * slot_dt;
            let dts: Vec<f64> = self
                .humans
                .iter()
                .map(|h| {
                    let owed = slot_end - h.paced_to_s;
                    if h.alive && owed > 1e-9 && (owed >= ACTION_SLOT_S - 1e-6 || self.in_fast_situation(h)) {
                        owed
                    } else {
                        0.0
                    }
                })
                .collect();

            // === STAGE 3: Bodies & senses ===
            self.stage3_bodies(&dts, table, &catalog);

            // === STAGE 4: Minds (parallel per-index buffer, writes intentions ONLY) ===
            let intents = self.stage4_minds_parallel(slot_end, &dts);

            // === STAGE 5: Resolve & act (strictly ascending AgentId order) ===
            self.stage5_resolve_and_act(&intents, &dts, table, &catalog);

            for (h, &d) in self.humans.iter_mut().zip(&dts) {
                if d > 0.0 {
                    h.paced_to_s = slot_end;
                }
            }
        }

        // === STAGE 6: Life, structures, enclosures, caches ===
        self.stage6_life_and_structures(dt_s, table);
        self.observe_storage(was_lean, table);
        if build_index {
            self.action_objects = None;
        }

        // === STAGE 7: Checks, telemetry, state hash ===
        let (sampled, violation) = self.stage7_checks_and_commit(table);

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
            let flux = self.region.step_environment(&self.sky, env_dt, &mut self.weather_rng);
            for (id, kg) in flux.mass_terms() {
                self.mass_ledger.boundary(id, kg);
            }
            self.energy_ledger.solar_in_j += flux.solar_in_j;
            self.energy_ledger.radiation_out_j += flux.radiation_out_j;
            self.energy_ledger.boundary_j += flux.boundary_energy_j;

            if self.config.hazards.volcanic_ash_events {
                // Rare deterministic volcanic ash injection booked cleanly as boundary soot flux.
                let p_ash = (env_dt / (365.0 * 86_400.0)) * 0.25 * f64::from(self.config.planet.tectonic_activity);
                if f64::from(self.weather_rng.next_f32()) < p_ash {
                    let ash_per_patch = 0.08 * f64::from(self.config.planet.tectonic_activity.max(0.2));
                    let mut total_ash = 0.0;
                    for p in &mut self.region.patches {
                        p.air.smoke_kg += ash_per_patch;
                        total_ash += ash_per_patch;
                    }
                    self.mass_ledger.boundary(chem::pool::SOOT, total_ash);
                }
            }
        }

        self.derive_patch_structures(table);
        self.step_objects(dt_s, table);
        self.derive_patch_fires();
    }

    /// Patch fields that describe built enclosures, recomputed from objects each step.
    fn derive_patch_structures(&mut self, table: &MaterialTable) {
        for p in &mut self.region.patches {
            p.enclosure_insulation_r = 0.0;
            p.enclosure_rain_shield = 0.0;
        }
        for a in &mut self.assemblies {
            if a.holder.is_some() || (a.parts.len() < 3 && a.parts.iter().all(|p| p.geom.hollow_vol_m3 == 0.0)) {
                a.enclosure = None;
                continue;
            }
            let pi = self.region.patch_index_at_pos(a.pos.x_m, a.pos.y_m);
            let (t, hum) = {
                let p = &self.region.patches[pi];
                (p.air.temp_k, p.air.humidity_0_1)
            };
            a.enclosure = evaluate_enclosure(a, t, hum, table);
            if let Some(enc) = a.enclosure {
                let p = &mut self.region.patches[pi];
                p.enclosure_insulation_r = p.enclosure_insulation_r.max(enc.insulation_r);
                p.enclosure_rain_shield = p.enclosure_rain_shield.max(enc.rain_shield_0_1);
            }
        }
    }

    fn derive_patch_fires(&mut self) {
        for p in &mut self.region.patches {
            p.active_fire_temp_k = 0.0;
            p.active_fire_fuel_kg = 0.0;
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

    /// The best built enclosure around `pos`: (insulation R, rain shield, airtightness).
    pub(crate) fn enclosure_at(&self, pos: WorldPos) -> Option<(f32, f32, f32)> {
        let mut nearby = self.nearby_assemblies(pos, 4.0);
        nearby.sort_unstable();
        let enclosures = nearby.into_iter().filter_map(|i| {
            let a = &self.assemblies[i];
            let e = a.enclosure.filter(|e| a.holder.is_none() && e.can_shelter_person())?;
            Some((a.pos, (e.insulation_r, e.rain_shield_0_1, e.airtightness_0_1)))
        });
        best_enclosure_near(enclosures, pos)
    }

    /// Every loose built enclosure in id order: (where it stands, insulation R, rain shield,
    /// airtightness).
    fn enclosures(&self) -> Vec<(WorldPos, (f32, f32, f32))> {
        self.assemblies
            .iter()
            .filter(|a| a.holder.is_none())
            .filter_map(|a| a.enclosure.map(|e| (a.pos, (e.insulation_r, e.rain_shield_0_1, e.airtightness_0_1))))
            .collect()
    }

    /// Condition, decay, fire and in-part reactions for every object, and heat shared between
    /// touching objects. Hot objects and everything touching them step together in fine
    /// substeps, so the fire heats the pot, the pot heats the water and the ore heats the
    /// charcoal as they burn; everything else takes one coarse step.
    fn step_objects(&mut self, dt_s: f64, table: &MaterialTable) {
        let decay = self.config.constants.decay_rate_scale;
        let mut reactions: Vec<ReactionTerms> = Vec::new();
        let mut fired_vessel = false;
        let n = self.assemblies.len();

        // Warm loose objects share heat with loose objects touching them, each pair once.
        let mut warm = Vec::new();
        let mut fine = vec![false; n];
        for (i, a) in self.assemblies.iter().enumerate() {
            let temp = a.max_temp_k();
            let loose_and_warm = a.holder.is_none() && temp > 330.0;
            if loose_and_warm {
                warm.push(i);
            }
            fine[i] = loose_and_warm || temp > HOT_K || a.is_burning();
        }
        let mut pairs: Vec<(usize, usize)> = Vec::new();
        for &i in &warm {
            let pos = self.assemblies[i].pos;
            for j in self.nearby_assemblies(pos, CONTACT_M) {
                if j != i && self.assemblies[j].holder.is_none() {
                    pairs.push((i.min(j), i.max(j)));
                }
            }
        }
        pairs.sort_unstable();
        pairs.dedup();

        for &(i, j) in &pairs {
            fine[i] = true;
            fine[j] = true;
        }

        // Cold objects change slowly: each catches up in one step once its condition is
        // WEATHER_INTERVAL_S stale. Hot ones first catch up to the start of this step.
        let now = self.time.elapsed_s;
        let step_start = now - dt_s;
        let due: Vec<bool> = (0..n).map(|i| fine[i] || now - self.assemblies[i].weathered_s >= WEATHER_INTERVAL_S).collect();

        // Nothing moves during Stage 2, so where each object sits is found once.
        let enclosures = self.enclosures();
        let place: Vec<(usize, bool, f64, f64, bool)> = (0..n)
            .map(|ai| {
                if !due[ai] {
                    return (0, false, 1.0, 0.0, false);
                }
                let a = &self.assemblies[ai];
                let enc = best_enclosure_near(enclosures.iter().copied(), a.pos);
                let pi = self.region.patch_index_at_pos(a.pos.x_m, a.pos.y_m);
                let airflow = f64::from(self.region.patches[pi].forced_airflow_m_s)
                    * f64::from(self.config.constants.airflow_heat_boost);
                (pi, enc.is_some_and(|e| e.1 > 0.5), enc.map_or(1.0, |e| 1.0 - 0.8 * f64::from(e.2)), airflow, a.creator_id.is_some())
            })
            .collect();

        let mut step_one = |sim: &mut Self, ai: usize, sub_dt: f64, reactions: &mut Vec<ReactionTerms>| {
            let (pi, in_enc, o2_access, airflow, made) = place[ai];
            let asm = &mut sim.assemblies[ai];
            let patch = &mut sim.region.patches[pi];
            for part in asm.parts.iter_mut() {
                let before = part.mix.mat_ids;
                let out = update_part_condition(part, patch, in_enc, sub_dt, decay, table);
                if made && part.mix.mat_ids != before && part.geom.hollow_vol_m3 >= 0.001 && part.temp_k > 700.0 {
                    fired_vessel = true;
                }
                reactions.extend(out.reactions);
                let f = step_part_fire(part, patch, o2_access, airflow, sub_dt, table);
                reactions.extend(f.reactions);
                if part.temp_k > 700.0 && part.mix.mat_ids.iter().filter(|&&m| m != 0).count() >= 2 {
                    reactions.extend(step_reduction(part, None, patch, sub_dt, table));
                }
            }
        };

        for ai in 0..n {
            if !due[ai] {
                continue;
            }
            let upto = if fine[ai] { step_start } else { now };
            let mut t = self.assemblies[ai].weathered_s.min(upto);
            while upto - t > 1e-9 {
                let d = (upto - t).min(CadenceTier::Macro.dt_seconds());
                step_one(self, ai, d, &mut reactions);
                t += d;
            }
            self.assemblies[ai].weathered_s = if fine[ai] { now } else { upto };
        }
        let fine_idx: Vec<usize> = (0..n).filter(|&i| fine[i]).collect();
        if fine_idx.is_empty() {
            self.observe_fires(&[], dt_s);
        } else {
            let n_sub = (dt_s / HOT_SUBSTEP_S).ceil().max(1.0) as usize;
            let sub_dt = dt_s / n_sub as f64;
            for _ in 0..n_sub {
                for &ai in &fine_idx {
                    step_one(self, ai, sub_dt, &mut reactions);
                }
                self.observe_fires(&fine_idx, sub_dt);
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
                    let pi = place[if warm.binary_search(&i).is_ok() { i } else { j }].0;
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
    fn stage3_bodies(&mut self, dts: &[f64], table: &MaterialTable, catalog: &SpeciesCatalog) {
        let living: Vec<(AgentId, WorldPos)> = self.humans.iter().filter(|h| h.alive).map(|h| (h.id, h.pos)).collect();

        // Infants ride with their living mother.
        for idx in 0..self.humans.len() {
            if self.humans[idx].alive && self.humans[idx].is_infant() {
                let mom = self.humans[idx].parent_a;
                if let Some(mpos) = self.humans.iter().find(|m| m.alive && Some(m.id) == mom).map(|m| m.pos) {
                    self.humans[idx].pos = mpos;
                }
            }
        }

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
            let enc = self.enclosure_at(pos);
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
            let huddle = if self.humans[idx].body_temp_k < 309.85 {
                body::huddle_resistance(pos, living.iter().filter(|(other, _)| *other != id).map(|(_, pos)| *pos))
            } else {
                0.0
            };
            let shelter_r = enc.map_or(0.0, |e| f64::from(e.0) * 0.5) + huddle;
            let held = self.held_indices(id);
            let (cover_r, cover_frac) = self.clothing(&held, table, &self.humans[idx]);

            // --- Metabolism, thermoregulation, breath and sweat, exchange with the air ---
            let body_sub_s = if self.humans[idx].body_in_trouble() { BODY_TROUBLE_SUBSTEP_S } else { BODY_SUBSTEP_S };
            let n_sub = (dt_s / body_sub_s).ceil().max(1.0) as usize;
            let sdt = dt_s / n_sub as f64;
            let mut reactions = Vec::new();
            for _ in 0..n_sub {
                let h = &self.humans[idx];
                let size = h.size_factor();
                let mut basal_w = crate::human::BASAL_POWER_W * size.powf(0.75) * (1.0 + 0.3 * f64::from(h.illness_load_0_1));
                if h.pregnant_days.is_some() {
                    basal_w *= 1.15;
                }
                let (shiver_w, sweat_kg_s) = body::thermoregulation(h);
                let g = body::core_to_air_conductance_w_k(h, wind, wet, cover_r, cover_frac, shelter_r);
                let patch = &mut self.region.patches[pi];
                let h = &mut self.humans[idx];
                let (r, _) = body::metabolize(h, patch, (basal_w + shiver_w) * sdt, table);
                reactions.extend(r);
                reactions.extend(body::digest(h, patch, sdt, table));
                let insensible = 0.9 / 86_400.0 * size * sdt;
                body::evaporate(h, patch, insensible + sweat_kg_s * sdt, table);
                body::exchange_with_patch(h, patch, g, sdt, table);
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
            self.book_all(reactions);

            // Radiant warmth of nearby fires and hot objects; held objects by contact.
            let mut burn_pain = 0.0f32;
            let mut nearby = self.nearby_assemblies(pos, 3.0);
            nearby.extend(held.iter().copied());
            nearby.sort_unstable();
            nearby.dedup();
            for ai in nearby {
                let is_held = self.assemblies[ai].holder == Some(id);
                if !is_held && self.assemblies[ai].max_temp_k() < 330.0 {
                    continue;
                }
                for part in self.assemblies[ai].parts.iter_mut() {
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
                h.injury_0_1 = (h.injury_0_1 + burn_pain.min(1.0) * 0.05).min(1.0);
                h.health_0_1 = (h.health_0_1 - burn_pain.min(1.0) * 0.02).max(0.0);
            }

            // --- Reflexes: mouthing held soft things when hungry, sipping held liquid when thirsty ---
            self.reflex_mouthing(idx, &held, dt_s, table);

            // --- Nursing and pregnancy ---
            self.nurse_and_gestate(idx, dt_s, table);

            // --- Illness (Subsystem J) ---
            {
                let disease = self.config.ecology.pathogen_virulence;
                let h = &mut self.humans[idx];
                if let Some(g_idx) = h.active_germ_idx {
                    let germ = &catalog.germs[(g_idx as usize).min(catalog.germs.len() - 1)];
                    let nutrition = (h.tissue_ratio() as f32).clamp(0.3, 1.0);
                    let resist = (h.traits.disease_resistance + h.immunity[g_idx as usize]) * nutrition;
                    let fever = ((h.body_temp_k - 310.15) / 2.0).clamp(0.0, 0.5);
                    let delta = (germ.virulence_0_1 * disease - resist * (0.95 + fever)) * 0.16 * dt_days;
                    h.illness_load_0_1 = (h.illness_load_0_1 + delta).clamp(0.0, 1.0);
                    if h.illness_load_0_1 < 0.04 {
                        h.active_germ_idx = None;
                        h.illness_load_0_1 = 0.0;
                        h.immunity[g_idx as usize] = (h.immunity[g_idx as usize] + 0.35).min(0.95);
                    } else {
                        h.health_0_1 = (h.health_0_1 - h.illness_load_0_1 * 0.06 * dt_days).clamp(0.0, 1.0);
                    }
                } else if h.tissue_ratio() > 0.8 && h.water_ratio() > 0.92 {
                    h.illness_load_0_1 = (h.illness_load_0_1 - 0.2 * dt_days).max(0.0);
                    h.injury_0_1 = (h.injury_0_1 - 0.08 * dt_days).max(0.0);
                    h.health_0_1 = (h.health_0_1 + 0.05 * dt_days).min(1.0);
                }
                // Tiredness eases slowly even awake, faster when resting (Rest operator).
                h.fatigue_0_1 = (h.fatigue_0_1 - 0.05 * dt_days).max(0.0);
            }

            // --- Predators ---
            let mut predator_fear = 0.0f32;
            let near_fire = self.region.patches[pi].active_fire_temp_k > 450.0;
            for animal in &self.ecology.animals {
                if animal.dead || !animal.is_predator || animal.habituated_0_1 >= 0.5 {
                    continue;
                }
                let dist = pos.distance_2d_m(animal.pos);
                if dist < 24.0 {
                    predator_fear = predator_fear.max((1.0 - (dist as f32 / 24.0)).clamp(0.0, 1.0));
                    let h = &mut self.humans[idx];
                    if dist < 6.0
                        && !sheltered
                        && !near_fire
                        && h.rng.next_f32() < 0.06 * self.config.ecology.predator_density * dt_days
                    {
                        let dmg = 0.30 * animal.traits.aggression_0_1;
                        h.injury_0_1 = (h.injury_0_1 + dmg).min(1.0);
                        h.health_0_1 = (h.health_0_1 - dmg).max(0.0);
                        if h.health_0_1 <= 0.0 {
                            h.death_cause = Some(DeathCause::Wildlife);
                        }
                    }
                }
            }

            // --- Drives and survival surplus (from the body's own stores and what is in hand) ---
            // (Mouthing may have used up and pruned held objects, so look again.)
            let held = self.held_indices(id);
            let held_food_j: f64 = held
                .iter()
                .map(|&ai| self.assemblies[ai].parts.iter().map(|p| edible_energy_j(p, table)).sum::<f64>())
                .sum();
            let held_water_kg: f64 = held
                .iter()
                .map(|&ai| self.assemblies[ai].parts.iter().map(PhysicalPart::free_liquid_kg).sum::<f64>())
                .sum();
            let h = &mut self.humans[idx];
            let illness = h.illness_load_0_1;
            let size = h.size_factor();
            // Urgency climbs steeply: a day without food or half a day without water is felt.
            let hunger = ((1.0 - h.fed_ratio(table)) / 0.06).clamp(0.0, 1.0) as f32;
            let thirst = ((1.0 - h.water_ratio()) / 0.08).clamp(0.0, 1.0) as f32;
            let cold = ((309.85 - h.body_temp_k) / 2.5).clamp(0.0, 1.0);
            let heat = ((h.body_temp_k - 311.5) / 3.5).clamp(0.0, 1.0);
            let daily_need_j = crate::human::BASAL_POWER_W * 1.5 * 86_400.0 * size.powf(0.75);
            let reserve_days = (f64::from(h.energy_kcal) * 4184.0 + held_food_j) / daily_need_j;
            let food_sec = (reserve_days / 30.0).clamp(0.0, 1.0) as f32;
            let water_sec = ((f64::from(h.water_liters) + held_water_kg) / 6.0).clamp(0.0, 1.0) as f32;
            let shelter_sec = if sheltered || near_fire || cold < 0.05 { 1.0 } else { 0.45 };
            let surplus =
                (food_sec * 0.45 + water_sec * 0.30 + shelter_sec * 0.25) * (1.0 - predator_fear * 0.7) * (1.0 - illness * 0.6);
            h.drives = soc_mind::BodyDrives {
                hunger,
                thirst,
                cold,
                heat,
                injury: h.injury_0_1,
                fear: predator_fear,
                fatigue: h.fatigue_0_1,
                survival_surplus: surplus.clamp(0.0, 1.0),
            };

            // Social familiarity from proximity.
            for &(other_id, other_pos) in &living {
                if other_id != h.id && h.pos.distance_2d_m(other_pos) < 30.0 {
                    h.mind.social.upsert(other_id, 0.0, 0.002 * dt_days, 0.0, 0.0, self.time.tick);
                }
            }
        }
    }

    /// Insulation of worn covers: held sheet-like parts made of poor heat conductors.
    fn clothing(&self, held: &[usize], table: &MaterialTable, h: &HumanAgent) -> (f64, f64) {
        let mut area = 0.0;
        let mut r_weighted = 0.0;
        for &ai in held {
            for p in &self.assemblies[ai].parts {
                let a = f64::from(p.geom.length_m * p.geom.width_m);
                if p.geom.thickness_m < 0.03 && a >= 0.2 {
                    let k = f64::from(p.effective_props(table).thermal_cond_w_mk).max(0.02);
                    let r = f64::from(p.geom.thickness_m) / k;
                    area += a;
                    r_weighted += r * a;
                }
            }
        }
        if area <= 0.0 {
            return (0.0, 0.0);
        }
        // Fur and fiber trap a still-air layer under the cover.
        let r = r_weighted / area + 0.1;
        (r, (area / h.surface_area_m2()).min(1.0))
    }

    /// Newborn-level reflexes (PRD 5.4): a hungry person mouths soft things in hand and swallows
    /// what they can bite; a thirsty one sips liquid held in hand. Nothing tells them what is food.
    fn reflex_mouthing(&mut self, idx: usize, held: &[usize], dt_s: f64, table: &MaterialTable) {
        let hungry = self.humans[idx].fed_ratio(table) < 1.02 && self.humans[idx].gut_room_kg() > 0.05;
        let thirsty = self.humans[idx].water_ratio() < 0.98;
        if !hungry && !thirsty {
            return;
        }
        let pos = self.humans[idx].pos;
        let pi = self.region.patch_index_at_pos(pos.x_m, pos.y_m);
        let bite_budget_kg = (0.8 / 3600.0 * dt_s).min(0.6).min(self.humans[idx].gut_room_kg());
        let sip_budget_kg = (1.0 / 3600.0 * dt_s).min(1.0);
        for &ai in held {
            if thirsty {
                let mut dirty = false;
                self.check_for_pruning(ai);
                if let Some(part) = self.assemblies[ai].parts.iter_mut().find(|p| p.free_liquid_kg() > 0.0) {
                    body::drink_from_part(&mut self.humans[idx], part, sip_budget_kg, table);
                    dirty = part.microbe_load > 0.5;
                }
                if dirty {
                    self.infect(idx, 0);
                }
            }
            if hungry {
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
                let frac = (bite_budget_kg / part.total_kg().max(1e-9)).min(1.0);
                let microbes = part.microbe_load;
                let slice = part.take_fraction(frac);
                let food: Vec<(u16, f64)> = slice.comp.iter().copied().filter(|c| c.0 != 0 && c.1 > 0.0).collect();
                self.eat_food(idx, pi, &food, slice.water_kg, slice.heat_j, microbes, table);
                break;
            }
        }
        self.prune_empty_assemblies();
    }

    /// Swallow food, book the digestion, drop waste, and apply toxins and germs.
    #[allow(clippy::too_many_arguments)]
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
        let patch = &mut self.region.patches[pi];
        let meal = body::eat(&mut self.humans[idx], food, water_kg, heat_j, table);
        for &(id, kg) in &meal.waste {
            patch.ground.add_deposit(id, kg);
        }
        if meal.toxic_dose > 0.0 {
            let h = &mut self.humans[idx];
            let harm = (meal.toxic_dose * 4.0).min(1.0) as f32;
            h.health_0_1 = (h.health_0_1 - harm * 0.5).max(0.0);
            h.illness_load_0_1 = (h.illness_load_0_1 + harm * 0.4).min(1.0);
            if h.health_0_1 <= 0.0 {
                h.death_cause = Some(DeathCause::Illness);
            }
        }
        if microbe_load > 0.5 {
            self.infect(idx, 1);
        }
        meal
    }

    pub(crate) fn infect(&mut self, idx: usize, germ: u8) {
        let strength = self.config.ecology.pathogen_virulence * self.config.ecology.pathogen_diversity.sqrt();
        let mut_rate = self.config.hazards.novel_pathogen_mutation_rate;
        let h = &mut self.humans[idx];
        let eff_immunity = (h.immunity[germ as usize] / (1.0 + 0.12 * (mut_rate - 1.0).max(0.0))).clamp(0.0, 0.95);
        if h.active_germ_idx.is_none() && h.rng.next_f32() < 0.25 * strength * (1.0 - eff_immunity) {
            h.active_germ_idx = Some(germ);
            h.illness_load_0_1 = 0.25;
        }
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
        let mom = self.humans[idx].parent_a;
        let my_pos = self.humans[idx].pos;
        let Some(mi) = self.humans.iter().position(|m| m.alive && Some(m.id) == mom) else {
            return;
        };
        if self.humans[mi].pos.distance_2d_m(my_pos) > REACH_M || self.humans[mi].sex != HumanSex::Female {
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
    fn stage4_minds_parallel(&mut self, now_s: f64, dts: &[f64]) -> Vec<Option<IntendedAction>> {
        let constants = self.config.constants;
        let living_positions: Vec<(AgentId, WorldPos)> = self.humans.iter()
            .filter(|h| h.alive && !h.is_infant())
            .map(|h| (h.id, h.pos))
            .collect();
        let record_positions: Vec<WorldPos> = self.assemblies.iter().filter(|a| !a.marks.is_empty()).map(|a| a.pos).collect();
        let table = MaterialTable::builtin().expect("builtin 200-material table");
        let contexts: Vec<soc_mind::DecisionContext> = self
            .humans
            .iter()
            .zip(dts)
            .map(|(h, &d)| {
                if !h.alive || d <= 0.0 {
                    return soc_mind::DecisionContext::default();
                }
                let held = self.held_indices(h.id);
                let holding_food = held.iter().any(|&ai| {
                    self.assemblies[ai]
                        .parts
                        .iter()
                        .any(|p| edible_energy_j(p, table) > 0.0 && !body::tastes_bitter(p, table))
                });
                // What they would handle: the first held object, else the nearest loose one.
                let focus = held.first().copied().or_else(|| self.nearest_loose(h.pos, REACH_M * 2.5, |_| true));
                let at_hand = focus.map_or_else(soc_mind::ObsVec::default, |ai| {
                    let p = &self.assemblies[ai].parts[0];
                    let mut look = h.rng;
                    h.mind.senses.observe(&p.effective_props(table), p.temp_k, self.workspace_instrument_bonus(h.pos), &mut look)
                });
                let peer_distance = living_positions.iter()
                    .filter(|(other, _)| *other != h.id)
                    .map(|(_, pos)| h.pos.distance_2d_m(*pos))
                    .fold(f64::INFINITY, f64::min);
                let company_desire = if (2.0..=crate::operators::survival::COMPANY_SIGHT_M).contains(&peer_distance) {
                    let attachment = ((peer_distance - 2.0) / 30.0).clamp(0.0, 1.0) as f32;
                    attachment * (0.45 + 0.55 * h.reproductive_drive())
                } else {
                    0.0
                };
                soc_mind::DecisionContext {
                    at_hand,
                    has_nearby_peers: peer_distance < 40.0,
                    company_desire,
                    has_records_nearby: record_positions.iter().any(|&rpos| h.pos.distance_2d_m(rpos) < 40.0),
                    holding_food,
                    env_now: self.perceived_control_axes(h, &held, table),
                }
            })
            .collect();

        let compute_intent = |((h, ctx), &d): ((&mut HumanAgent, &soc_mind::DecisionContext), &f64)| -> Option<IntendedAction> {
            if !h.alive || h.is_infant() || d <= 0.0 {
                return None;
            }
            if now_s - h.mind.last_think_s < 0.25 {
                return None;
            }
            h.mind.last_think_s = now_s;
            Some(h.mind.decide_next_action(&h.drives, &constants, ctx, &mut h.rng))
        };

        if self.threads > 1
            && self.humans.len() >= 8
            && let Some(p) = thread_pool(self.threads)
        {
            return p.install(|| self.humans.par_iter_mut().zip(contexts.par_iter()).zip(dts.par_iter()).map(compute_intent).collect());
        }
        self.humans.iter_mut().zip(contexts.iter()).zip(dts.iter()).map(compute_intent).collect()
    }

    // ------------------------------------------------------------------------------------------
    // Stage 5
    // ------------------------------------------------------------------------------------------

    #[inline(never)]
    fn stage5_resolve_and_act(
        &mut self,
        intents: &[Option<IntendedAction>],
        dts: &[f64],
        table: &MaterialTable,
        catalog: &SpeciesCatalog,
    ) {
        let world_span = f64::from(self.region.size) * self.region.patch_size_m;

        for (idx, (&intent, &dt_s)) in intents.iter().zip(dts).enumerate() {
            let Some(intent) = intent else {
                continue;
            };
            if !self.humans[idx].alive {
                continue;
            }
            let agent_id = self.humans[idx].id;
            let agent_pos = self.humans[idx].pos;

            // What the person handles: the first held object, else the nearest loose one in reach.
            let held = self.held_indices(agent_id);
            let focus = held.first().copied().or_else(|| self.nearest_loose(agent_pos, REACH_M * 2.5, |_| true));

            let obs_a = if let Some(ai) = focus {
                let p = &self.assemblies[ai].parts[0];
                let props = p.effective_props(table);
                if props.magnetic_index_0_9 >= 1.5 || props.log10_elec_cond_s_m >= 2.0 {
                    self.capabilities.handled_em_matter = true;
                }
                let wake = self.config.constants.hidden_sense_wake_threshold;
                // Heat flow is felt when a good conductor is hot to the touch.
                if props.thermal_cond_w_mk > 20.0 && p.temp_k > 330.0 {
                    let s = ((p.temp_k - 330.0) / 300.0).clamp(0.0, 1.0);
                    if self.humans[idx].mind.senses.try_wake_hidden(ObsVec::THERMAL_K, s, wake) {
                        self.humans[idx].mind.recently_woken_channel = Some(ObsVec::THERMAL_K as u8);
                    }
                }
                // Magnetism is seen when a magnetized object pulls another held iron-bearing one.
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
                let temp = p.temp_k;
                let inst_bonus = self.workspace_instrument_bonus(agent_pos);
                let agent = &mut self.humans[idx];
                agent.mind.senses.observe(&props, temp, inst_bonus, &mut agent.rng)
            } else {
                ObsVec::default()
            };

            let env_vals = self.perceived_control_axes(&self.humans[idx], &held, table);

            let op_ctx = OperatorContext {
                idx,
                agent_id,
                agent_pos,
                focus_asm_idx: focus,
                dt_s,
                world_span,
                intent,
            };
            let outcome = execute_operator(self, intent.op, op_ctx, &obs_a, table, catalog);
            self.sync_held_positions(agent_id);
            self.prune_empty_assemblies();

            if intent.strategy != ExperimentStrategy::SurvivalReflex || outcome.pain_incurred > 0.0 || outcome.utility_magnitude() > 0.0 {
                self.humans[idx].mind.learn_from_outcome(intent.op, &obs_a, env_vals, outcome, self.time.tick as u32);
            }
            // Watching: people close by who see an action work copy the rule at low confidence.
            if outcome.utility_magnitude() > 0.02 && outcome.pain_incurred < 0.1 {
                let tick = self.time.tick as u32;
                let rule = {
                    let m = &self.humans[idx].mind;
                    m.rule_bank.matching(intent.op, &obs_a, &m.senses).copied()
                };
                if let Some(rule) = rule {
                    let pos = self.humans[idx].pos;
                    for j in 0..self.humans.len() {
                        let o = &self.humans[j];
                        if j == idx || !o.alive || o.pos.distance_2d_m(pos) > WATCH_M {
                            continue;
                        }
                        let senses = o.mind.senses;
                        self.humans[j].mind.rule_bank.copy_rule_masked(rule, tick, &senses);
                    }
                }
            }
        }
    }

    fn perceived_control_axes(&self, h: &HumanAgent, held: &[usize], table: &MaterialTable) -> [f32; 6] {
        let patch = self.region.patch_at_pos(h.pos.x_m, h.pos.y_m);
        let senses = &h.mind.senses;
        let voltage = if senses.can_observe_axis(4) {
            crate::operators::electromagnetic::touching_cell_voltage(self, held, table)
        } else {
            0.0
        };
        let uv = if senses.can_observe_axis(5) { self.sky.solar_irradiance_w_m2 } else { 0.0 };
        [patch.air.temp_k, patch.air.pressure_pa, patch.forced_airflow_m_s, 0.0, voltage, uv]
    }

    // ------------------------------------------------------------------------------------------
    // Stage 6
    // ------------------------------------------------------------------------------------------

    #[inline(never)]
    fn stage6_life_and_structures(&mut self, dt_s: f64, table: &MaterialTable) {
        let dt_days = (dt_s / 86_400.0) as f32;

        // 1. Plants and animals.
        if self.time.elapsed_s - self.last_macro_s >= 3600.0 {
            let macro_dt = self.time.elapsed_s - self.last_macro_s;
            self.last_macro_s = self.time.elapsed_s;
            let flux = self.ecology.step_ecology(&mut self.region, macro_dt, &mut self.plant_rng, &mut self.wildlife_rng, table);
            self.book_all(flux.reactions);
            for (id, kg) in flux.boundary {
                self.mass_ledger.boundary(id, kg);
            }
            self.energy_ledger.boundary_j += flux.boundary_energy_j;
            let mut lived = Vec::new();
            for st in &mut self.settlements {
                let pi = self.region.patch_index_at_pos(st.pos.x_m, st.pos.y_m);
                let (reactions, deaths) = st.step_macro(macro_dt, self.time.tick, &mut self.region.patches[pi], table);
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
        }

        // 2. Conception and birth.
        self.reproduction(dt_days, table);

        // 3. Deaths: the body becomes a corpse object.
        self.deaths(dt_days, table);

        // 4. Behavior cache invalidation (Subsystem G).
        for asm in &mut self.assemblies {
            let p0_temp = asm.parts[0].temp_k;
            let p0_fat = asm.parts[0].fatigue_damage;
            let n_parts = asm.parts.len() as u16;
            if let Some(cache) = &mut asm.cache
                && cache.status != soc_objects::CacheStatus::Invalidated
                && !cache.check_valid(p0_temp, p0_fat, n_parts)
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
        let males: Vec<(AgentId, WorldPos, f32)> = self
            .humans
            .iter()
            .filter(|h| h.alive && h.sex == HumanSex::Male && h.is_adult() && h.age_days < 70.0 * 365.0)
            .map(|h| (h.id, h.pos, h.reproductive_drive()))
            .collect();
        let mut newborns = Vec::new();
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
            let nursing = self
                .humans
                .iter()
                .any(|c| c.alive && c.is_infant() && c.parent_a == Some(h.id) && c.age_days < 270.0);
            if nursing || h.tissue_ratio() < 0.85 || h.health_0_1 < 0.5 {
                continue;
            }
            let my_drive = h.reproductive_drive();
            let pos = h.pos;
            let Some(&(fid, _, his_drive)) = males.iter()
                .filter(|(_, fpos, drive)| *drive > 0.0 && fpos.distance_2d_m(pos) < 5.0)
                .max_by(|a, b| a.2.total_cmp(&b.2).then_with(|| b.0.cmp(&a.0)))
            else {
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
            let relatedness = self.humans[idx].mind.social.get(father_id).map_or(0.0, |r| r.kinship);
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
            infant.paced_to_s = self.time.elapsed_s;
            infant.mind.social.upsert(mother_id, 0.5, 0.8, 0.0, 0.0, self.time.tick);
            infant.mind.social.upsert(father_id, 0.5, 0.6, 0.0, 0.0, self.time.tick);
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
        let mut made_it = false;
        for i in 0..self.assemblies.len() {
            let a = &self.assemblies[i];
            let Some(storage) = a.storage else { continue };
            let usable_store = self.assembly_index(storage.enclosure_id).is_some_and(|j| {
                let enclosure = &self.assemblies[j];
                enclosure.holder.is_none() && enclosure.pos == a.pos
                    && enclosure.enclosure.is_some_and(|e| e.rain_shield_0_1 >= 0.5)
            });
            if !usable_store {
                self.assemblies[i].storage = None;
                continue;
            }
            if lean == was_lean {
                continue;
            }
            let edible = a.parts.iter().any(|p| {
                p.microbe_load <= 0.5 && edible_energy_j(p, table) > 0.0
                    && body::chewable(&p.effective_props(table)) && !body::tastes_bitter(p, table)
            });
            if lean {
                if let Some(s) = &mut self.assemblies[i].storage {
                    s.entered_lean_season = edible && s.placed_tick < self.time.tick;
                }
            } else {
                made_it |= storage.entered_lean_season && edible;
            }
        }
        if made_it && self.capabilities.first_winter_stored_food_day.is_none() {
            self.record_physical_first("First edible food kept in an enclosure through a lean season", None, |c, d| {
                c.survived_lean_season_with_store = true;
                c.first_winter_stored_food_day = Some(d);
            });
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
                || (h.health_0_1 <= 0.0 && h.active_germ_idx.is_some())
                || (h.age_days >= 70.0 * 365.0 && f64::from(h.rng.next_f32()) < 0.0004 * f64::from(dt_days) * (h.age_days / 365.0 - 69.0))
            {
                Some(DeathCause::Illness)
            } else if h.health_0_1 <= 0.0 {
                Some(DeathCause::Wildlife)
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
            for i in self.held_indices(aid) {
                self.set_holder(i, None);
            }
            self.deaths_by_cause[c as usize] += 1;
            let unrecorded = self.humans[idx]
                .mind
                .rule_bank
                .rules
                .iter()
                .filter(|r| r.occupied && !r.recorded_externally)
                .count() as u32;
            self.capabilities.rules_lost_to_death_window = self.capabilities.rules_lost_to_death_window.saturating_add(unrecorded);
            self.flight_recorder.push(FlightEvent::Death {
                tick: self.time.tick,
                agent_id: aid,
                cause: format!("{c:?}"),
            });
            let age = self.humans[idx].age_days / 365.0;
            self.push_causal_event(None, Some(aid), None, format!("Agent {} died of {c:?} at age {age:.1} yr", aid.raw()));
        }
    }

    /// Time how long each patch has burned without a break and widen the controlled-temperature
    /// envelope, over the objects in `idx`, after `dt_s` of fire physics. Run once per fine
    /// substep so a fire that lives and dies inside one coarse step is still seen.
    fn observe_fires(&mut self, idx: &[usize], dt_s: f64) {
        let mut burning_patches: Vec<u32> = idx
            .iter()
            .map(|&i| &self.assemblies[i])
            .filter(|a| a.is_burning())
            .map(|a| self.region.patch_index_at_pos(a.pos.x_m, a.pos.y_m) as u32)
            .collect();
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

    /// Visit each store for mass and energy together while preserving their summation order.
    fn conserved_stores(&self, table: &MaterialTable) -> (Inventory, f64) {
        let mut inventory = Inventory::new();
        let region_energy: f64 = self.region.patches.iter().map(|p| {
            p.add_to_inventory(&mut inventory);
            p.stored_energy_j(table)
        }).sum();
        self.ecology.add_to_inventory(&mut inventory);
        let mut energy = region_energy + self.ecology.chemical_energy_j(table);
        for a in &self.assemblies {
            a.add_to_inventory(&mut inventory);
            energy += a.total_thermal_energy_j(table) + a.total_chemical_energy_j(table);
        }
        for h in &self.humans {
            h.add_to_inventory(&mut inventory);
            energy += h.stored_energy_j(table);
        }
        for s in &self.settlements {
            s.add_to_inventory(&mut inventory);
            energy += s.stored_energy_j(table);
        }
        (inventory, energy)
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
    fn stage7_checks_and_commit(&mut self, table: &MaterialTable) -> (bool, Option<InvariantViolation>) {
        if !self.region.is_valid()
            || !self.humans.iter().all(HumanAgent::is_valid)
            || !self.assemblies.iter().all(AssemblyInstance::is_valid)
            || !self.settlements.iter().all(SummarizedSettlement::is_valid)
        {
            let v = InvariantViolation {
                kind: InvariantKind::Inv03NumericValidity,
                tick: self.time.tick,
                message: "NaN, infinity, negative mass, or out-of-bounds value detected".into(),
            };
            self.record_violation(&v);
            return (false, Some(v));
        }

        if self.time.elapsed_s - self.last_conservation_check_s >= 60.0 {
            self.last_conservation_check_s = self.time.elapsed_s;
            if let Some(v) = self.check_conservation(table) {
                self.record_violation(&v);
                return (false, Some(v));
            }
        }

        if self.time.elapsed_s - self.last_audit_check_s >= 240.0 {
            self.last_audit_check_s = self.time.elapsed_s;
            for h in self.humans.iter().chain(self.settlements.iter().flat_map(|st| &st.people)) {
                if h.alive && !h.mind.rule_bank.audit_no_leak(&h.mind.senses) {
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
            let sample = self.build_telemetry_sample();
            let win = self.config.constants.stall_window_days as usize;
            let thresh = self.config.constants.stall_velocity_threshold;
            if let Some(sig) = self.stall_detector.push_sample(&sample, win, thresh, self.capabilities.handled_em_matter) {
                self.flight_recorder.push(FlightEvent::StallDetected { tick: self.time.tick, signature: sig });
                if let Some(ctx) = &self.op_ctx {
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
        let table = MaterialTable::builtin().expect("builtin table");
        let living: Vec<&HumanAgent> = self.humans.iter()
            .chain(self.settlements.iter().flat_map(|st| &st.people))
            .filter(|h| h.alive)
            .collect();
        let assemblies = || self.assemblies.iter().chain(self.settlements.iter().flat_map(|st| &st.goods));
        let n_living = living.len() as u32;
        let denom = n_living.max(1) as f32;

        let mean_surplus = living.iter().map(|h| h.drives.survival_surplus).sum::<f32>() / denom;
        let daily_need_j = crate::human::BASAL_POWER_W * 1.5 * 86_400.0;
        let supplies = || assemblies()
            .filter(|a| a.holder.is_some() || a.storage.is_some())
            .flat_map(|a| a.parts.iter())
            .filter(|p| p.microbe_load <= 0.5);
        let kept_food_j: f64 = supplies()
            .filter(|p| body::chewable(&p.effective_props(table)) && !body::tastes_bitter(p, table))
            .map(|p| edible_energy_j(p, table))
            .sum();
        let caloric_buffer_days = (kept_food_j / (f64::from(denom) * daily_need_j)) as f32;
        let water_kg: f64 = supplies().map(PhysicalPart::free_liquid_kg).sum();
        let clean_water_buffer_days = (water_kg / (f64::from(denom) * 2.4)) as f32;

        let mut unique_rules = BTreeSet::new();
        let mut mean_sens = [0.0f32; 10];
        let mut shared_words = BTreeSet::new();
        for h in &living {
            for r in &h.mind.rule_bank.rules {
                if r.occupied {
                    unique_rules.insert(r.fingerprint());
                }
            }
            for (i, &p) in h.mind.senses.precision.iter().enumerate() {
                mean_sens[i] += p / denom;
            }
            for e in &h.mind.lexicon.entries {
                if e.shared_agreement >= 0.5 {
                    shared_words.insert(e.token);
                }
            }
        }
        let mut mean_agreement = 0.0f32;
        if living.len() >= 2 {
            let mut pairs = 0u32;
            for i in 0..living.len().min(12) {
                for j in (i + 1)..living.len().min(12) {
                    mean_agreement += mutual_intelligibility(&living[i].mind.lexicon, &living[j].mind.lexicon);
                    pairs += 1;
                }
            }
            if pairs > 0 {
                mean_agreement /= pairs as f32;
            }
        }
        let external_recorded_rules: u32 = assemblies().map(|a| a.marks.len() as u32).sum();
        let max_assembly_part_count = assemblies().map(|a| a.parts.len() as u32).max().unwrap_or(1);
        let max_solid_purity = assemblies()
            .filter(|a| a.creator_id.is_some())
            .flat_map(|a| a.parts.iter())
            .map(|p| p.mix.max_purity())
            .fold(0.0f32, f32::max);

        WorldEnvelopeSample {
            tick: self.time.tick,
            elapsed_days: self.time.total_days(),
            state_hash: self.state_hash(),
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
            total_unique_causal_rules: unique_rules.len() as u32,
            rules_lost_to_death_window: self.capabilities.rules_lost_to_death_window,
            external_recorded_rules,
            emergent_lexicon_size: shared_words.len() as u32,
            mean_lexicon_agreement: mean_agreement,
            mean_sensory_precision: mean_sens,
        }
    }

    /// Run headless until `target_days` elapsed, extinction, optional stall stop, or invariant failure.
    pub fn run_for_days(&mut self, target_days: f64, stop_on_stall: bool) -> (RunOutcome, Option<InvariantViolation>) {
        self.run_for_days_with(target_days, stop_on_stall, |_| {})
    }

    /// As [`Self::run_for_days`], calling `on_stall` once when a stall is first diagnosed (the
    /// harness writes its reproduction file there; test_spec.md, flight recorder).
    pub fn run_for_days_with(
        &mut self,
        target_days: f64,
        stop_on_stall: bool,
        mut on_stall: impl FnMut(&Simulation),
    ) -> (RunOutcome, Option<InvariantViolation>) {
        let end_s = self.time.elapsed_s + target_days * 86_400.0;
        let mut stall_seen = self.stall_detector.diagnosis.is_some();
        // The runner owns all mutations until this call returns. Keep derived object lookups
        // current across steps and discard them before returning the world to its caller.
        self.action_objects = Some(ActionObjects::new(&self.region, &self.assemblies));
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

    /// Indices of assemblies held by `agent`, in ascending assembly ID order.
    pub(crate) fn held_indices(&self, agent: AgentId) -> SmallVec<[usize; 16]> {
        if let Some(objects) = &self.action_objects {
            return objects
                .held
                .get(&agent)
                .into_iter()
                .flatten()
                .map(|&id| self.assembly_index(id).expect("indexed held assembly"))
                .collect();
        }
        let mut v: SmallVec<[usize; 16]> = (0..self.assemblies.len()).filter(|&i| self.assemblies[i].holder == Some(agent)).collect();
        v.sort_by_key(|&i| self.assemblies[i].instance_id.raw());
        v
    }

    /// Nearest loose (unheld) assembly within `radius` of `pos` passing `filter`.
    pub(crate) fn nearest_loose<F: Fn(&AssemblyInstance) -> bool>(&self, pos: WorldPos, radius: f64, filter: F) -> Option<usize> {
        self.nearby_assemblies(pos, radius)
            .into_iter()
            .map(|i| (i, &self.assemblies[i]))
            .filter(|(_, a)| a.holder.is_none() && filter(a))
            .min_by(|(_, a), (_, b)| {
                a.pos
                    .distance_2d_m(pos)
                    .total_cmp(&b.pos.distance_2d_m(pos))
                    .then(a.instance_id.raw().cmp(&b.instance_id.raw()))
            })
            .map(|(i, _)| i)
    }

    /// Assembly indices within a circle. The patch index limits the candidates, while the
    /// exact distance check retains the original reach and contact boundaries.
    pub(crate) fn nearby_assemblies(&self, pos: WorldPos, radius: f64) -> SmallVec<[usize; 32]> {
        let near = |&i: &usize| self.assemblies[i].pos.distance_2d_m(pos) <= radius;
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
                indices.extend(
                    objects.by_patch[self.region.patch_index(x, y)]
                        .iter()
                        .map(|&id| self.assembly_index(id).expect("indexed nearby assembly"))
                        .filter(near),
                );
            }
        }
        indices
    }

    pub(crate) fn move_assembly(&mut self, i: usize, pos: WorldPos) {
        let a = &mut self.assemblies[i];
        if a.pos != pos {
            a.storage = None;
        }
        if let Some(objects) = &mut self.action_objects {
            let old = self.region.patch_index_at_pos(a.pos.x_m, a.pos.y_m);
            let new = self.region.patch_index_at_pos(pos.x_m, pos.y_m);
            if old != new {
                let bin = &mut objects.by_patch[old];
                let previous = bin.binary_search(&a.instance_id).expect("indexed assembly in old patch");
                bin.remove(previous);
                let bin = &mut objects.by_patch[new];
                let insert_at = bin.partition_point(|&id| id < a.instance_id);
                bin.insert(insert_at, a.instance_id);
            }
        }
        a.pos = pos;
    }

    fn assembly_index(&self, id: AssemblyId) -> Option<usize> {
        if let Some(objects) = &self.action_objects {
            objects.ids.binary_search(&id).ok()
        } else {
            self.assemblies.binary_search_by_key(&id, |a| a.instance_id).ok()
        }
    }

    pub(crate) fn set_holder(&mut self, ai: usize, holder: Option<AgentId>) {
        let a = &mut self.assemblies[ai];
        if let Some(objects) = &mut self.action_objects {
            if let Some(old) = a.holder {
                objects.held.entry(old).or_default().remove(&a.instance_id);
            }
            if let Some(new) = holder {
                objects.held.entry(new).or_default().insert(a.instance_id);
            }
        }
        a.holder = holder;
        if holder.is_some() {
            a.storage = None;
        }
    }

    pub(crate) fn sync_held_positions(&mut self, agent: AgentId) {
        if let Some(pos) = self.humans.iter().find(|h| h.id == agent).map(|h| h.pos) {
            for i in self.held_indices(agent) {
                self.move_assembly(i, pos);
            }
        }
    }

    /// Create a new single-part assembly from a part already carved out of existing matter.
    pub(crate) fn spawn_assembly(&mut self, part: PhysicalPart, pos: WorldPos, creator: Option<AgentId>, holder: Option<AgentId>) -> usize {
        let mut asm = AssemblyInstance::single_part(AssemblyId(self.next_assembly_id), pos, part, creator, self.time.tick);
        asm.created_s = self.time.elapsed_s;
        asm.weathered_s = self.time.elapsed_s;
        self.next_assembly_id += 1;
        self.capabilities.record_mix_hash(asm.parts[0].mix.physical_hash());
        let i = self.push_indexed_assembly(asm);
        self.set_holder(i, holder);
        self.check_for_pruning(i);
        i
    }

    fn push_indexed_assembly(&mut self, asm: AssemblyInstance) -> usize {
        if let Some(objects) = &mut self.action_objects {
            let pi = self.region.patch_index_at_pos(asm.pos.x_m, asm.pos.y_m);
            objects.by_patch[pi].push(asm.instance_id);
            objects.ids.push(asm.instance_id);
        }
        self.assemblies.push(asm);
        self.assemblies.len() - 1
    }

    pub(crate) fn next_part(&mut self) -> PartId {
        let id = PartId(self.next_part_id);
        self.next_part_id += 1;
        id
    }

    /// Before changing an assembly's matter, register it for cleanup after the action.
    pub(crate) fn check_for_pruning(&mut self, i: usize) {
        if let Some(objects) = &mut self.action_objects {
            objects.prune.insert(self.assemblies[i].instance_id);
        }
    }

    /// Drop parts and assemblies whose matter is all gone. Any last crumbs go to the patch.
    pub(crate) fn prune_empty_assemblies(&mut self) {
        if let Some(objects) = &mut self.action_objects {
            let candidates = std::mem::take(&mut objects.prune);
            if std::mem::replace(&mut objects.pruned_environment, true) {
                for id in candidates {
                    if let Some(i) = self.assembly_index(id) {
                        self.prune_assembly(i);
                    }
                }
                return;
            }
        }
        // The environment can change any assembly. Scan once at the first cleanup of the step.
        let mut i = 0;
        while i < self.assemblies.len() {
            if !self.prune_assembly(i) {
                i += 1;
            }
        }
    }

    /// Returns true when the entire assembly was removed and the next one took its index.
    fn prune_assembly(&mut self, i: usize) -> bool {
        let parts = &self.assemblies[i].parts;
        if !parts.is_empty() && parts.iter().all(|p| {
            let dry = p.dry_kg();
            dry > 1e-9 && dry + p.water_kg >= 1e-6
        }) {
            return false;
        }
        let pos = self.assemblies[i].pos;
        let pi = self.region.patch_index_at_pos(pos.x_m, pos.y_m);
        if !remove_depleted_parts(&mut self.assemblies[i], &mut self.region.patches[pi]) {
            return false;
        }
        self.set_holder(i, None);
        let a = self.assemblies.remove(i);
        if let Some(objects) = &mut self.action_objects {
            objects.ids.remove(i);
            let bin = &mut objects.by_patch[pi];
            let index = bin.binary_search(&a.instance_id).expect("indexed assembly before removal");
            bin.remove(index);
        }
        true
    }

    fn workspace_instrument_bonus(&self, pos: WorldPos) -> [f32; 10] {
        let mut bonus = [0.0f32; 10];
        for a in &self.assemblies {
            if a.parts.len() >= 2 && a.creator_id.is_some() && a.pos.distance_2d_m(pos) < 32.0 {
                for b in &mut bonus {
                    *b = (*b + 0.08).min(0.45);
                }
            }
        }
        bonus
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
            return;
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
        self.causal_log.push(CausalEvent {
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

/// Food energy a body could draw from a part (J), from its materials' biological value.
pub(crate) fn edible_energy_j(p: &PhysicalPart, table: &MaterialTable) -> f64 {
    (0..4)
        .filter(|&i| p.mix.mat_ids[i] != 0)
        .map(|i| {
            let props = &table.get(p.mix.mat_ids[i]).props;
            p.comp_kg[i] * f64::from(props.bio_utility).max(0.0) * chem::chemical_energy_j_per_kg(props)
        })
        .sum()
}

/// The best-insulating enclosure within 4 m of `pos`, from (position, enclosure) pairs.
fn best_enclosure_near(enclosures: impl Iterator<Item = (WorldPos, (f32, f32, f32))>, pos: WorldPos) -> Option<(f32, f32, f32)> {
    enclosures.filter(|(p, _)| p.distance_2d_m(pos) < 4.0).map(|(_, e)| e).max_by(|a, b| a.0.total_cmp(&b.0))
}

/// Return depleted parts and their bindings to the patch, reindexing connected parts.
pub(crate) fn remove_depleted_parts(asm: &mut AssemblyInstance, patch: &mut soc_world::WorldPatch) -> bool {
    let deposit_binding = |j: &soc_objects::PhysicalJoint, patch: &mut soc_world::WorldPatch| {
        for (&id, &fraction) in j.binding_mix.mat_ids.iter().zip(&j.binding_mix.mass_fracs) {
            if id != 0 {
                patch.ground.add_deposit(id, f64::from(j.binding_mass_kg) * f64::from(fraction));
            }
        }
    };
    let mut k = 0;
    while k < asm.parts.len() {
        let joined = asm.joints.iter().any(|j| j.part_a_idx as usize == k || j.part_b_idx as usize == k);
        // A part with no solid left is no longer a thing: what water it held soaks away.
        let no_solid = asm.parts[k].dry_kg() <= 1e-9;
        if (asm.parts[k].total_kg() < 1e-6 && !joined) || no_solid {
            let p = asm.parts.remove(k);
            // Bindings that held it fall away with it.
            asm.joints.retain(|j| {
                let holds = j.part_a_idx as usize == k || j.part_b_idx as usize == k;
                if holds {
                    for s in 0..4 {
                        if j.binding_mix.mat_ids[s] != 0 {
                            patch
                                .ground
                                .add_deposit(j.binding_mix.mat_ids[s], f64::from(j.binding_mass_kg) * f64::from(j.binding_mix.mass_fracs[s]));
                        }
                    }
                }
                !holds
            });
            for s in 0..4 {
                if p.mix.mat_ids[s] != 0 && p.comp_kg[s] > 0.0 {
                    patch.ground.add_deposit(p.mix.mat_ids[s], p.comp_kg[s]);
                }
            }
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
        sim_mt.set_threads(8);
        for _ in 0..40 {
            sim_mt.step();
        }
        let hash_mt = sim_mt.state_hash();

        assert_eq!(hash_straight, hash_reloaded, "save/reload hash mismatch!");
        assert_eq!(hash_straight, hash_mt, "1-thread vs 8-thread hash mismatch!");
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
        assert_eq!(sim.conserved_stores(table), (sim.inventory(), sim.stored_energy_j(table)));
    }

    #[test]
    fn random_seed_is_resolved_and_recorded() {
        let sim = Simulation::new(ScenarioConfig { fine_grid_size: 16, ..Default::default() }).unwrap();
        assert!(sim.config.seed.fixed().is_some());
    }

    #[test]
    fn action_lookups_follow_pickup_movement_and_removal() {
        let mut sim = Simulation::new(cfg(42)).unwrap();
        sim.action_objects = Some(ActionObjects::new(&sim.region, &sim.assemblies));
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
        let mut geom = PartGeometry::from_box_and_edge(0.5, 0.5, 0.5, 1.0, 5000.0, 1.0);
        geom.hollow_vol_m3 = 0.05;
        let vessel = PhysicalPart::new(sim.next_part(), MaterialMix::pure(1), geom, 1.0, 293.0);
        let enclosure = sim.spawn_assembly(vessel, pos, creator, None);
        let enclosure_id = sim.assemblies[enclosure].instance_id;
        sim.derive_patch_structures(table);
        let food = PhysicalPart::new(
            sim.next_part(), MaterialMix::pure(34),
            PartGeometry::from_box_and_edge(0.1, 0.1, 0.1, 0.5, 5000.0, 1.0), 0.5, 293.0,
        );
        let food = sim.spawn_assembly(food, pos, creator, None);
        sim.time.tick = 1;
        sim.sky.season_factor = -1.0;
        sim.observe_storage(false, table);
        sim.sky.season_factor = 1.0;
        sim.observe_storage(true, table);
        assert!(sim.capabilities.first_winter_stored_food_day.is_none());

        sim.assemblies[food].storage = Some(soc_objects::StoragePlacement {
            enclosure_id, placed_tick: 1, entered_lean_season: false,
        });
        sim.time.tick += 1;
        sim.sky.season_factor = -1.0;
        sim.observe_storage(false, table);

        let mut spoiled = sim.clone();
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
        let rules_before: usize = sim.humans.iter().take(4).map(|h| h.mind.rule_bank.active_count()).sum();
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
        let rules_start: usize = summ.humans.iter().filter(|h| group.contains(&h.id)).map(|h| h.mind.rule_bank.active_count()).sum();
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
