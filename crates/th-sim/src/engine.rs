use crate::human::{DeathCause, HumanAgent, HumanSex, InheritedTraits};
use crate::invariants::{InvariantKind, InvariantViolation};
use crate::operators::{OperatorContext, execute_operator};
use crate::settlement::SummarizedSettlement;
use crate::telemetry::{
    CausalEvent, FlightEvent, FlightRecorder, StallDetector, StallSignature, WorldEnvelopeSample,
};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use th_core::{
    AgentId, AssemblyId, CadenceTier, CanonicalHasher, PartId, ScenarioConfig, SeedStreams,
    SimTime, SplitMix64, StartKit, StreamDomain, WorldPos,
};
use th_ecology::{EcologyState, SpeciesCatalog};
use th_materials::{MaterialMix, MaterialTable};
use th_mind::{ExperimentStrategy, IntendedAction, ObsVec, mutual_intelligibility};
use th_objects::{AssemblyInstance, PartGeometry, PhysicalPart, evaluate_enclosure};
use th_world::{CoarsePlanet, FineRegion, SkyState, compute_sky, update_part_condition};

/// Tracks emergent physical firsts & capability envelopes (measurements only, NEVER unlocks).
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
        hasher.write_f32(self.max_controlled_temp_k);
        hasher.write_f32(self.min_controlled_temp_k);
        hasher.write_f32(self.max_quench_rate_k_s);
        hasher.write_f32(self.min_edge_radius_um);
        hasher.write_f32(self.max_mechanical_power_w);
        hasher.write_f32(self.max_controlled_voltage_v);
        hasher.write_f64(self.max_switching_freq_hz);
        hasher.write_f32(self.max_signal_range_m);
        hasher.write_f64(self.max_channel_bitrate_bps);
        hasher.write_u32(self.unique_mix_hashes.len() as u32);
        hasher.write_u32(self.rules_lost_to_death_window);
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

    // Conservation accounting (INV-01 & INV-02)
    pub initial_mass_kg: f64,
    pub boundary_mass_delta_kg: f64,
    pub initial_energy_j: f64,
    pub boundary_energy_delta_j: f64,

    // Cadence trackers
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
}

impl Simulation {
    pub fn new(config: ScenarioConfig) -> Result<Self, String> {
        config.validate().map_err(|e| e.to_string())?;
        let table = MaterialTable::builtin().map_err(|e| e.to_string())?;
        let streams = SeedStreams::new(config.seed);

        let mut world_rng = streams.stream(StreamDomain::WorldGen, 0);
        let weather_rng = streams.stream(StreamDomain::Weather, 0);
        let mut wildlife_rng = streams.stream(StreamDomain::Wildlife, 0);
        let plant_rng = streams.stream(StreamDomain::Plants, 0);
        let reaction_rng = streams.stream(StreamDomain::Reactions, 0);

        let planet = CoarsePlanet::generate(&mut world_rng);
        let region = FineRegion::generate(
            config.fine_grid_size,
            config.patch_size_m,
            config.climate,
            config.harshness.resource_richness,
            &mut world_rng,
        );
        let ecology = EcologyState::generate(
            &region,
            config.harshness.resource_richness,
            config.harshness.predator_density,
            &mut wildlife_rng,
        );

        let time = SimTime::new(config.start_day_of_year);
        let sky = compute_sky(&time, region.latitude_deg);

        // Drop 12 adults near the river valley center.
        let center_m = f64::from(config.fine_grid_size) * config.patch_size_m * 0.5;
        let mut humans = Vec::with_capacity(12);
        for i in 0..12u64 {
            let id = AgentId::new(i + 1);
            let sex = if (i as u8) < config.starting_females {
                HumanSex::Female
            } else {
                HumanSex::Male
            };
            let agent_rng = streams.stream(StreamDomain::Agent, id.raw());
            let angle = (i as f64) * (std::f64::consts::TAU / 12.0);
            let pos = WorldPos::new(
                center_m + angle.cos() * 14.0,
                center_m + angle.sin() * 14.0,
                0,
            );
            humans.push(HumanAgent::new_founder(id, pos, sex, agent_rng));
        }

        // Spawn natural raw stones/clay/wood/ore samples on the ground near drop site (only RAW materials!).
        let mut assemblies = Vec::new();
        let mut next_part_id = 1u64;
        let mut next_assembly_id = 1u64;

        let raw_ground_mats = [1u16, 2, 3, 5, 8, 16, 26, 29, 41, 61, 63, 64, 57, 73];
        for idx in 0..42u64 {
            let mat_id = raw_ground_mats[(idx as usize) % raw_ground_mats.len()];
            let x = center_m + world_rng.range_f64(-90.0, 90.0);
            let y = center_m + world_rng.range_f64(-90.0, 90.0);
            let mass = world_rng.range_f32(0.4, 2.5);
            let geom = PartGeometry::from_box_and_edge(0.14, 0.10, 0.06, mass, 4500.0, 1.3);
            let part = PhysicalPart::new(PartId(next_part_id), MaterialMix::pure(mat_id), geom, mass, 288.0);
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

        // Optional SmallCache start kit (OQ-10): 5 physical assemblies with ZERO leaked knowledge!
        if config.start_kit == StartKit::SmallCache {
            let cache_specs: [(u16, f32, f32, f32); 5] = [
                (1, 0.12, 0.4, 0.0),    // Chipped flint flake
                (26, 0.85, 2500.0, 0.0), // Hardwood branch
                (41, 0.15, 2000.0, 0.0), // Bast fiber cord
                (38, 1.10, 3000.0, 0.0), // Raw animal hide
                (18, 1.50, 3000.0, 0.002), // Hollow soapstone bowl
            ];
            for (k, (mat_id, mass, edge_um, hollow)) in cache_specs.into_iter().enumerate() {
                let mut geom = PartGeometry::from_box_and_edge(0.16, 0.08, 0.02, mass, edge_um, 0.35);
                geom.hollow_vol_m3 = hollow;
                let part = PhysicalPart::new(PartId(next_part_id), MaterialMix::pure(mat_id), geom, mass, 288.0);
                next_part_id += 1;
                assemblies.push(AssemblyInstance::single_part(
                    AssemblyId(next_assembly_id),
                    WorldPos::new(center_m + (k as f64) * 1.5, center_m, 0),
                    part,
                    None,
                    0,
                ));
                next_assembly_id += 1;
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
            next_agent_id: 13,
            next_part_id,
            next_assembly_id,
            next_causal_event_id: 1,
            weather_rng,
            wildlife_rng,
            plant_rng,
            reaction_rng,
            initial_mass_kg: 0.0,
            boundary_mass_delta_kg: 0.0,
            initial_energy_j: 0.0,
            boundary_energy_delta_j: 0.0,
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
        };

        sim.initial_mass_kg = sim.total_world_mass_kg();
        sim.initial_energy_j = sim.total_world_energy_j(table);
        Ok(sim)
    }

    pub fn set_threads(&mut self, threads: usize) {
        self.threads = threads.max(1);
    }

    pub fn living_count(&self) -> u32 {
        self.humans.iter().filter(|h| h.alive).count() as u32
    }

    pub fn total_world_mass_kg(&self) -> f64 {
        let mut m = self.region.total_mass_kg();
        for a in &self.assemblies {
            m += a.total_mass_kg();
        }
        for h in &self.humans {
            if h.alive {
                m += f64::from(h.carried_food_kg) + f64::from(h.carried_water_l);
            }
        }
        m
    }

    pub fn total_world_energy_j(&self, table: &MaterialTable) -> f64 {
        let mut e = 0.0f64;
        for a in &self.assemblies {
            e += a.total_thermal_energy_j(table) + a.total_chemical_energy_j(table);
        }
        e
    }

    /// Canonical BLAKE3 state hash (INV-04).
    pub fn state_hash(&self) -> [u8; 32] {
        let mut h = CanonicalHasher::new();
        h.write_u64(self.config.seed);
        h.write_u64(self.time.tick);
        h.write_f64(self.time.elapsed_s);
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
        h.write_u64(self.weather_rng.state());
        h.write_u64(self.wildlife_rng.state());
        h.write_u64(self.plant_rng.state());
        h.write_u64(self.reaction_rng.state());
        h.write_u32(self.births_cum);
        for d in self.deaths_by_cause {
            h.write_u32(d);
        }
        self.capabilities.hash_into(&mut h);
        self.stall_detector.hash_into(&mut h);
        h.finalize()
    }

    /// Deterministic variable time step chosen strictly from world state (never wall-clock, PRD 3.2).
    pub fn choose_cadence(&self) -> CadenceTier {
        let any_critical_body = self
            .humans
            .iter()
            .any(|h| h.alive && (h.drives.fear > 0.85 || h.body_temp_k < 301.5));
        if any_critical_body {
            CadenceTier::Body
        } else {
            CadenceTier::Macro
        }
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
        self.sky = compute_sky(&self.time, self.region.latitude_deg);

        // === STAGE 2: Environment (air, heat, weather, water, condition & decay) ===
        let mass_before_env = self.region.total_mass_kg();
        self.region.step_environment(
            &self.sky,
            dt_s,
            self.config.constants.airflow_heat_boost,
            &mut self.weather_rng,
        );
        self.boundary_mass_delta_kg += self.region.total_mass_kg() - mass_before_env;

        // Update condition & decay of every object (Subsystem E)
        let energy_before_cond = self.total_world_energy_j(table);
        for asm in &mut self.assemblies {
            let patch = self.region.patch_at_pos(asm.pos.x_m, asm.pos.y_m);
            let in_enc = asm.enclosure.is_some() || patch.enclosure_insulation_r > 0.2;
            let amb_t = if patch.active_fire_temp_k > patch.air.temp_k {
                patch.active_fire_temp_k
            } else {
                patch.air.temp_k
            };
            let o2_frac = (patch.air.o2_kg / (patch.air.o2_kg + patch.air.co2_kg + 1.0)).clamp(0.0, 0.3);
            for part in &mut asm.parts {
                update_part_condition(
                    part,
                    amb_t,
                    patch.air.humidity_0_1,
                    o2_frac,
                    in_enc,
                    dt_s as f32,
                    self.config.constants.decay_rate_scale,
                    table,
                );
            }
        }
        self.boundary_energy_delta_j += self.total_world_energy_j(table) - energy_before_cond;

        // === STAGE 3: Bodies & senses ===
        self.stage3_bodies_and_senses(dt_s, &catalog);

        // === STAGE 4: Minds (parallelizable per-index buffer, writes intentions ONLY!) ===
        let intents = self.stage4_minds_parallel();

        // === STAGE 5: Resolve & act (strictly ascending AgentId order) ===
        self.stage5_resolve_and_act(&intents, dt_s, table, &catalog);

        // === STAGE 6: Life, structures, enclosures, caches, summarized settlements ===
        self.stage6_life_and_structures(dt_s, table);

        // === STAGE 7: Checks, telemetry, state hash ===
        let (sampled, violation) = self.stage7_checks_and_commit(table);

        StepResult {
            dt_s,
            tier,
            sampled,
            violation,
        }
    }

    fn stage3_bodies_and_senses(&mut self, dt_s: f64, catalog: &SpeciesCatalog) {
        let dt_days = (dt_s / 86_400.0) as f32;
        let living_ids: Vec<(AgentId, WorldPos)> = self
            .humans
            .iter()
            .filter(|h| h.alive)
            .map(|h| (h.id, h.pos))
            .collect();

        // Compute global stored food & water in enclosures for survival surplus.
        let stored_food_assemblies: f32 = self
            .assemblies
            .iter()
            .filter(|a| a.enclosure.is_some())
            .map(|a| a.parts.len() as f32 * 0.5)
            .sum();

        for h in &mut self.humans {
            if !h.alive {
                continue;
            }
            h.age_days += dt_days;

            let patch = self.region.patch_at_pos(h.pos.x_m, h.pos.y_m);
            let is_sheltered = patch.enclosure_insulation_r > 0.2;
            let near_fire = patch.active_fire_temp_k > 450.0;

            // Real human basal metabolic burn (~1950 kcal/day adults, less for infants).
            let age_scale = if h.is_adult() { 1.0 } else { 0.45 };
            let burn_kcal = 1950.0 * age_scale * dt_days * (1.0 + 0.15 * h.fatigue_0_1);
            let burn_water = 2.4 * age_scale * dt_days;

            // Consume carried food & water automatically when hungry/thirsty.
            if h.energy_kcal < 17_500.0 && h.carried_food_kg > 0.01 {
                let eat_kg = (1.15 * dt_days).min(h.carried_food_kg);
                let before = h.carried_food_kg;
                h.carried_food_kg -= eat_kg;
                self.boundary_mass_delta_kg += f64::from(h.carried_food_kg) - f64::from(before);
                let cook_bonus = if near_fire { 1.25 } else { 1.0 };
                h.energy_kcal = (h.energy_kcal + eat_kg * 2650.0 * cook_bonus).min(24_000.0);
                if self.sky.season_factor < -0.45 && h.carried_food_kg > 1.0 && self.capabilities.first_winter_stored_food_day.is_none() {
                    self.capabilities.survived_lean_season_with_store = true;
                    self.capabilities.first_winter_stored_food_day = Some(self.time.total_days());
                }
            }
            if h.water_liters < 3.5 && h.carried_water_l > 0.05 {
                let drink_l = (2.6 * dt_days).min(h.carried_water_l);
                let before = h.carried_water_l;
                h.carried_water_l -= drink_l;
                self.boundary_mass_delta_kg += f64::from(h.carried_water_l) - f64::from(before);
                h.water_liters = (h.water_liters + drink_l).min(5.0);
            }

            h.energy_kcal = (h.energy_kcal - burn_kcal).max(0.0);
            h.water_liters = (h.water_liters - burn_water).max(0.0);

            // Thermoregulation: wind + rain + cold air pull body_temp down; fire + enclosure shelter stabilize it.
            let wind_chill = patch.air.wind_speed_m_s() * 0.6 + patch.air.rain_mm_hr * 0.4;
            let effective_amb_k = patch.air.temp_k
                - if is_sheltered { wind_chill * 0.15 } else { wind_chill }
                + if near_fire { 16.0 } else { 0.0 }
                + if is_sheltered { 7.0 * patch.enclosure_insulation_r.min(1.5) } else { 0.0 };

            let thermal_stress = if effective_amb_k < 284.0 {
                (284.0 - effective_amb_k) * 0.06 * dt_days
            } else if effective_amb_k > 312.0 {
                (effective_amb_k - 312.0) * 0.05 * dt_days
            } else {
                0.0
            };
            if effective_amb_k < 284.0 {
                h.body_temp_k = (h.body_temp_k - thermal_stress).max(296.0);
            } else if effective_amb_k > 312.0 {
                h.body_temp_k = (h.body_temp_k + thermal_stress).min(318.0);
            } else {
                h.body_temp_k += (310.15 - h.body_temp_k) * (0.4 * dt_days).clamp(0.0, 0.8);
            }

            // Illness progression & acquired immunity (Subsystem J): fed/warm bodies fight infection.
            if let Some(g_idx) = h.active_germ_idx {
                let germ = &catalog.germs[(g_idx as usize).min(catalog.germs.len() - 1)];
                let nutrition_factor = (0.4 + 0.6 * (h.energy_kcal / 18_000.0)).clamp(0.3, 1.0);
                let resist = (h.traits.disease_resistance + h.immunity[g_idx as usize]) * nutrition_factor;
                let delta = (germ.virulence_0_1 * self.config.harshness.disease_strength - resist * 0.95) * 0.16 * dt_days;
                h.illness_load_0_1 = (h.illness_load_0_1 + delta).clamp(0.0, 1.0);
                if h.illness_load_0_1 < 0.04 {
                    h.active_germ_idx = None;
                    h.illness_load_0_1 = 0.0;
                    // Survivors gain lasting resistance!
                    h.immunity[g_idx as usize] = (h.immunity[g_idx as usize] + 0.35).min(0.95);
                } else {
                    h.health_0_1 = (h.health_0_1 - h.illness_load_0_1 * 0.06 * dt_days).clamp(0.0, 1.0);
                }
            } else {
                // Natural healing when fed & warm.
                if h.energy_kcal > 8000.0 && h.water_liters > 1.5 {
                    h.injury_0_1 = (h.injury_0_1 - 0.08 * dt_days).max(0.0);
                    h.health_0_1 = (h.health_0_1 + 0.05 * dt_days).min(1.0);
                }
            }

            // Wildlife predator proximity check -> fear drive or wildlife attack!
            let mut predator_fear = 0.0f32;
            for animal in &self.ecology.animals {
                let sp = catalog.animal(animal.species_id);
                if sp.is_predator && animal.habituated_0_1 < 0.5 {
                    let dist = h.pos.distance_2d_m(animal.pos);
                    if dist < 24.0 {
                        predator_fear = predator_fear.max((1.0 - (dist as f32 / 24.0)).clamp(0.0, 1.0));
                        if dist < 6.0 && !is_sheltered && !near_fire && h.rng.next_f32() < 0.06 * self.config.harshness.predator_density * dt_days {
                            let dmg = 0.30 * animal.traits.aggression_0_1;
                            h.injury_0_1 = (h.injury_0_1 + dmg).min(1.0);
                            h.health_0_1 = (h.health_0_1 - dmg).max(0.0);
                            if h.health_0_1 <= 0.0 {
                                h.death_cause = Some(DeathCause::Wildlife);
                            }
                        }
                    }
                }
            }

            // Pregnancy gestation (real 270-day human timing).
            if let Some(days) = h.pregnant_days.as_mut() {
                *days += dt_days;
            }

            // Update drives & survival surplus [0.0..1.0].
            let hunger = (1.0 - (h.energy_kcal / 18_000.0)).clamp(0.0, 1.0);
            let thirst = (1.0 - (h.water_liters / 4.0)).clamp(0.0, 1.0);
            let cold = ((309.5 - h.body_temp_k) / 4.5).clamp(0.0, 1.0);
            let heat = ((h.body_temp_k - 311.5) / 3.5).clamp(0.0, 1.0);

            let food_sec = ((h.energy_kcal / 16_000.0) * 0.5 + (h.carried_food_kg / 4.0).min(0.5) + (stored_food_assemblies / 20.0).min(0.25)).clamp(0.0, 1.0);
            let water_sec = (h.water_liters / 3.5).clamp(0.0, 1.0);
            let shelter_sec = if is_sheltered || near_fire { 1.0 } else { 0.45 };
            let surplus = (food_sec * 0.45 + water_sec * 0.30 + shelter_sec * 0.25)
                * (1.0 - predator_fear * 0.7)
                * (1.0 - h.illness_load_0_1 * 0.6);

            h.drives = th_mind::BodyDrives {
                hunger,
                thirst,
                cold,
                heat,
                injury: h.injury_0_1,
                fear: predator_fear,
                fatigue: h.fatigue_0_1,
                survival_surplus: surplus.clamp(0.0, 1.0),
            };

            // Track social proximity familiarity.
            for &(other_id, other_pos) in &living_ids {
                if other_id != h.id && h.pos.distance_2d_m(other_pos) < 30.0 {
                    h.mind.social.upsert(other_id, 0.0, 0.002 * dt_days, 0.0, 0.0, self.time.tick);
                }
            }
        }
    }

    fn stage4_minds_parallel(&mut self) -> Vec<Option<IntendedAction>> {
        let constants = self.config.constants;
        let living_positions: Vec<(AgentId, WorldPos)> = self
            .humans
            .iter()
            .filter(|h| h.alive)
            .map(|h| (h.id, h.pos))
            .collect();
        let record_positions: Vec<WorldPos> = self
            .assemblies
            .iter()
            .filter(|a| !a.marks.is_empty())
            .map(|a| a.pos)
            .collect();
        let now_s = self.time.elapsed_s;

        // Parallel per-index thinking; deterministic because each agent uses ONLY its own isolated RNG!
        let compute_intent = |h: &mut HumanAgent| -> Option<IntendedAction> {
            if !h.alive {
                return None;
            }
            // Event-driven thinking ceiling: at most 4 Hz simulated time (OQ-18).
            if now_s - h.mind.last_think_s < 0.25 {
                return None;
            }
            h.mind.last_think_s = now_s;
            let has_peers = living_positions
                .iter()
                .any(|&(oid, opos)| oid != h.id && h.pos.distance_2d_m(opos) < 40.0);
            let has_records = record_positions
                .iter()
                .any(|&rpos| h.pos.distance_2d_m(rpos) < 40.0);
            Some(h.mind.decide_next_action(
                &h.drives,
                &constants,
                has_peers,
                has_records,
                &mut h.rng,
            ))
        };

        if self.threads > 1 && self.humans.len() >= 8 {
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(self.threads)
                .build()
                .ok();
            if let Some(p) = pool {
                return p.install(|| self.humans.par_iter_mut().map(compute_intent).collect());
            }
        }
        self.humans.iter_mut().map(compute_intent).collect()
    }

    fn stage5_resolve_and_act(
        &mut self,
        intents: &[Option<IntendedAction>],
        dt_s: f64,
        table: &MaterialTable,
        catalog: &SpeciesCatalog,
    ) {
        let dt_days = (dt_s / 86_400.0) as f32;
        let world_span = f64::from(self.region.size) * self.region.patch_size_m;

        // Strictly ascending index (= ascending AgentId) resolution!
        for idx in 0..self.humans.len() {
            let Some(intent) = intents.get(idx).copied().flatten() else {
                continue;
            };
            if !self.humans[idx].alive {
                continue;
            }

            // Dependent children (< 12 years) stay with a living parent (carried into shelter/hearth) and are fed by them.
            if self.humans[idx].age_days < 12.0 * 365.0 {
                let pa = self.humans[idx].parent_a;
                let pb = self.humans[idx].parent_b;
                let caregiver_pos = self
                    .humans
                    .iter()
                    .find(|p| p.alive && (Some(p.id) == pa || Some(p.id) == pb))
                    .map(|p| p.pos);
                if let Some(cpos) = caregiver_pos {
                    self.humans[idx].pos = cpos;
                    self.humans[idx].energy_kcal = (self.humans[idx].energy_kcal + 1100.0 * dt_days).min(14_000.0);
                    self.humans[idx].water_liters = (self.humans[idx].water_liters + 1.6 * dt_days).min(3.5);
                }
                continue;
            }

            let agent_id = self.humans[idx].id;
            let agent_pos = self.humans[idx].pos;

            // Observe a nearby physical assembly (if any) through masked senses (INV-05).
            let nearby_asm_idx = self
                .assemblies
                .iter()
                .enumerate()
                .filter(|(_, a)| a.pos.distance_2d_m(agent_pos) < 80.0)
                .min_by(|(_, a), (_, b)| {
                    a.pos
                        .distance_2d_m(agent_pos)
                        .total_cmp(&b.pos.distance_2d_m(agent_pos))
                })
                .map(|(i, _)| i);

            let obs_a = if let Some(ai) = nearby_asm_idx {
                let p = &self.assemblies[ai].parts[0];
                let props = p.effective_props(table);
                // Check if handling magnetic or conductive matter wakes hidden senses!
                if props.magnetic_index_0_9 >= 1.5 || props.log10_elec_cond_s_m >= 2.0 {
                    self.capabilities.handled_em_matter = true;
                }
                let wake_thresh = self.config.constants.hidden_sense_wake_threshold;
                if props.thermal_cond_w_mk > 20.0
                    && p.temp_k > 330.0
                    && self.humans[idx]
                        .mind
                        .senses
                        .try_wake_hidden(ObsVec::THERMAL_K, 0.3, wake_thresh)
                {
                    self.humans[idx].mind.recently_woken_channel = Some(ObsVec::THERMAL_K as u8);
                }
                if props.magnetic_index_0_9 >= 2.0
                    && self.humans[idx]
                        .mind
                        .senses
                        .try_wake_hidden(ObsVec::MAGNETIC, props.magnetic_index_0_9 / 9.0, wake_thresh)
                {
                    self.humans[idx].mind.recently_woken_channel = Some(ObsVec::MAGNETIC as u8);
                }
                let inst_bonus = self.workspace_instrument_bonus(agent_pos);
                let agent = &mut self.humans[idx];
                agent.mind.senses.observe(&props, p.temp_k, inst_bonus, &mut agent.rng)
            } else {
                ObsVec::default()
            };

            let patch_temp = self.region.patch_at_pos(agent_pos.x_m, agent_pos.y_m).air.temp_k;
            let patch_press = self.region.patch_at_pos(agent_pos.x_m, agent_pos.y_m).air.pressure_pa;
            let patch_vent = self.region.patch_at_pos(agent_pos.x_m, agent_pos.y_m).forced_airflow_m_s;
            let env_vals = [
                patch_temp,
                patch_press,
                patch_vent,
                0.0,
                self.capabilities.max_controlled_voltage_v,
                self.sky.solar_irradiance_w_m2,
            ];

            let op_ctx = OperatorContext {
                idx,
                agent_id,
                agent_pos,
                nearby_asm_idx,
                dt_days,
                world_span,
            };
            let outcome = execute_operator(self, intent.op, op_ctx, &obs_a, table, catalog);

            // Update agent's causal rule memory from this experience (mind_spec.md).
            if intent.strategy != ExperimentStrategy::SurvivalReflex || outcome.pain_incurred > 0.0 || outcome.utility_magnitude() > 0.0 {
                self.humans[idx].mind.learn_from_outcome(
                    intent.op,
                    &obs_a,
                    env_vals,
                    outcome,
                    self.time.tick as u32,
                );
            }
        }
    }

    fn stage6_life_and_structures(&mut self, dt_s: f64, table: &MaterialTable) {
        let dt_days = (dt_s / 86_400.0) as f32;

        // 1. Macro ecology growth & breeding.
        if self.time.elapsed_s - self.last_macro_s >= 3600.0 {
            let macro_dt = self.time.elapsed_s - self.last_macro_s;
            self.last_macro_s = self.time.elapsed_s;
            self.ecology.step_ecology(
                &mut self.region,
                macro_dt,
                &mut self.plant_rng,
                &mut self.wildlife_rng,
            );
            // Step summarized settlements (M4).
            for s in &mut self.settlements {
                s.step_macro((macro_dt / 86_400.0) as f32, self.sky.season_factor, &mut self.wildlife_rng);
            }
        }

        // 2. Reproduction (real 270-day pregnancy, 2-parent inheritance, inbreeding check).
        let male_candidates: Vec<(AgentId, WorldPos, InheritedTraits)> = self
            .humans
            .iter()
            .filter(|h| h.alive && h.sex == HumanSex::Male && h.is_adult() && h.energy_kcal > 7_500.0)
            .map(|h| (h.id, h.pos, h.traits))
            .collect();

        let mut newborn_queue = Vec::new();
        for idx in 0..self.humans.len() {
            if !self.humans[idx].alive {
                continue;
            }
            // Check second-generation adulthood physical first!
            if self.humans[idx].generation >= 1
                && self.humans[idx].is_adult()
                && self.capabilities.first_second_gen_adult_day.is_none()
            {
                let aid = self.humans[idx].id;
                self.record_physical_first(
                    "First second-generation human reaching adulthood",
                    Some(aid),
                    |c, d| c.first_second_gen_adult_day = Some(d),
                );
            }

            if self.humans[idx].sex == HumanSex::Female
                && self.humans[idx].is_adult()
                && self.humans[idx].age_days < 45.0 * 365.0
            {
                if let Some(p_days) = self.humans[idx].pregnant_days {
                    if p_days >= 270.0 {
                        // Birth!
                        self.humans[idx].pregnant_days = None;
                        let mother_id = self.humans[idx].id;
                        let father_id = self.humans[idx].partner_id.unwrap_or(mother_id);
                        let mother_traits = self.humans[idx].traits;
                        let father_traits = self
                            .humans
                            .iter()
                            .find(|h| h.id == father_id)
                            .map_or(mother_traits, |f| f.traits);
                        let relatedness = self.humans[idx]
                            .mind
                            .social
                            .get(father_id)
                            .map_or(0.0, |r| r.kinship);
                        let child_traits = InheritedTraits::inherit(
                            &mother_traits,
                            &father_traits,
                            relatedness,
                            self.config.harshness.inbreeding_harm,
                            &mut self.humans[idx].rng,
                        );
                        let child_sex = if self.humans[idx].rng.next_f32() < 0.5 {
                            HumanSex::Female
                        } else {
                            HumanSex::Male
                        };
                        let child_gen = self.humans[idx].generation.saturating_add(1);
                        newborn_queue.push((
                            self.humans[idx].pos,
                            child_sex,
                            mother_id,
                            father_id,
                            child_gen,
                            child_traits,
                        ));
                    }
                } else if self.humans[idx].energy_kcal > 8_000.0
                    && self.humans[idx].health_0_1 > 0.55
                    && self.living_count() < 120
                    && self.humans[idx].rng.next_f32() < 0.009 * dt_days
                {
                    // Conception with nearest healthy adult male within settlement proximity.
                    let m_pos = self.humans[idx].pos;
                    if let Some(&(fid, _, _)) = male_candidates
                        .iter()
                        .find(|(_, fpos, _)| fpos.distance_2d_m(m_pos) < 160.0)
                    {
                        self.humans[idx].pregnant_days = Some(0.0);
                        self.humans[idx].partner_id = Some(fid);
                    }
                }
            }
        }

        let streams = SeedStreams::new(self.config.seed);
        for (pos, sex, mom, dad, generation, traits) in newborn_queue {
            let cid = AgentId::new(self.next_agent_id);
            self.next_agent_id += 1;
            let child_rng = streams.stream(StreamDomain::Agent, cid.raw());
            let mut infant = HumanAgent::new_infant(cid, pos, sex, mom, dad, generation, traits, child_rng);
            infant.mind.social.upsert(mom, 0.5, 0.8, 0.0, 0.0, self.time.tick);
            infant.mind.social.upsert(dad, 0.5, 0.6, 0.0, 0.0, self.time.tick);
            self.humans.push(infant);
            self.births_cum += 1;
            self.flight_recorder.push(FlightEvent::Birth {
                tick: self.time.tick,
                child_id: cid,
                parent_a: mom,
                parent_b: dad,
            });
        }

        // 3. Deaths & knowledge loss tracking!
        for idx in 0..self.humans.len() {
            if !self.humans[idx].alive {
                continue;
            }
            let cause = if let Some(c) = self.humans[idx].death_cause {
                Some(c)
            } else if self.humans[idx].energy_kcal <= 0.0 {
                Some(DeathCause::Starvation)
            } else if self.humans[idx].water_liters <= 0.0 {
                Some(DeathCause::Dehydration)
            } else if self.humans[idx].body_temp_k <= 298.0 || self.humans[idx].body_temp_k >= 316.5 {
                Some(DeathCause::Thermal)
            } else if self.humans[idx].illness_load_0_1 >= 0.98
                || (self.humans[idx].health_0_1 <= 0.0 && self.humans[idx].active_germ_idx.is_some())
                || (self.humans[idx].age_days >= 78.0 * 365.0 && self.humans[idx].rng.next_f32() < 0.002 * dt_days)
            {
                Some(DeathCause::Illness)
            } else {
                None
            };

            if let Some(c) = cause {
                self.boundary_mass_delta_kg -=
                    f64::from(self.humans[idx].carried_food_kg) + f64::from(self.humans[idx].carried_water_l);
                self.humans[idx].carried_food_kg = 0.0;
                self.humans[idx].carried_water_l = 0.0;
                self.humans[idx].alive = false;
                self.humans[idx].death_cause = Some(c);
                self.humans[idx].death_tick = Some(self.time.tick);
                self.deaths_by_cause[c as usize] += 1;

                // Count unrecorded rules lost with this person!
                let unrecorded = self.humans[idx]
                    .mind
                    .rule_bank
                    .rules
                    .iter()
                    .filter(|r| r.occupied && !r.recorded_externally)
                    .count() as u32;
                self.capabilities.rules_lost_to_death_window = self
                    .capabilities
                    .rules_lost_to_death_window
                    .saturating_add(unrecorded);

                let aid = self.humans[idx].id;
                self.flight_recorder.push(FlightEvent::Death {
                    tick: self.time.tick,
                    agent_id: aid,
                    cause: format!("{c:?}"),
                });
                self.push_causal_event(
                    None,
                    Some(aid),
                    None,
                    format!("Agent {} died of {c:?} at age {:.1} yr", aid.raw(), self.humans[idx].age_days / 365.0),
                );
            }
        }

        // 4. Behavior cache invalidation check on all assemblies (Subsystem G).
        for asm in &mut self.assemblies {
            let p0_temp = asm.parts[0].temp_k;
            let p0_fat = asm.parts[0].fatigue_damage;
            let n_parts = asm.parts.len() as u16;
            if let Some(cache) = &mut asm.cache
                && !cache.check_valid(p0_temp, p0_fat, n_parts)
            {
                self.flight_recorder.push(FlightEvent::AssemblyFailure {
                    tick: self.time.tick,
                    assembly_id: asm.instance_id,
                    reason: "Behavior cache invalidated by physical disturbance".into(),
                });
            }
            // Refresh enclosure metrics if present.
            if asm.enclosure.is_some() {
                let patch = self.region.patch_at_pos(asm.pos.x_m, asm.pos.y_m);
                asm.enclosure = evaluate_enclosure(asm, patch.air.temp_k, patch.air.humidity_0_1, table);
            }
        }
    }

    fn stage7_checks_and_commit(&mut self, table: &MaterialTable) -> (bool, Option<InvariantViolation>) {
        // INV-03: Numeric validity EVERY step!
        if !self.region.is_valid()
            || !self.humans.iter().all(HumanAgent::is_valid)
            || !self.assemblies.iter().all(AssemblyInstance::is_valid)
        {
            return (
                false,
                Some(InvariantViolation {
                    kind: InvariantKind::Inv03NumericValidity,
                    tick: self.time.tick,
                    message: "NaN, infinity, negative mass, or out-of-bounds value detected".into(),
                }),
            );
        }

        // INV-01 & INV-02: Conservation cadence (every >= 60 s).
        if self.time.elapsed_s - self.last_conservation_check_s >= 60.0 {
            self.last_conservation_check_s = self.time.elapsed_s;
            let mass_err = (self.total_world_mass_kg() - self.initial_mass_kg - self.boundary_mass_delta_kg).abs();
            if mass_err > 1e-4 {
                return (
                    false,
                    Some(InvariantViolation {
                        kind: InvariantKind::Inv01MassConservation,
                        tick: self.time.tick,
                        message: format!("Mass drift {mass_err:.6} kg exceeds 0.0001 kg tolerance"),
                    }),
                );
            }
            let cur_e = self.total_world_energy_j(table);
            let e_err = (cur_e - self.initial_energy_j - self.boundary_energy_delta_j).abs();
            let e_tol = (self.initial_energy_j.abs() * self.config.constants.energy_tolerance_rel).max(100.0);
            if e_err > e_tol {
                return (
                    false,
                    Some(InvariantViolation {
                        kind: InvariantKind::Inv02EnergyConservation,
                        tick: self.time.tick,
                        message: format!("Energy drift {e_err:.2} J exceeds tolerance {e_tol:.2} J"),
                    }),
                );
            }
        }

        // INV-05: No leaked knowledge audit cadence (every >= 240 s).
        if self.time.elapsed_s - self.last_audit_check_s >= 240.0 {
            self.last_audit_check_s = self.time.elapsed_s;
            for h in &self.humans {
                if h.alive && !h.mind.rule_bank.audit_no_leak(&h.mind.senses) {
                    return (
                        false,
                        Some(InvariantViolation {
                            kind: InvariantKind::Inv05NoLeakedKnowledge,
                            tick: self.time.tick,
                            message: format!("Agent {} holds a rule referencing an unwoken hidden sense", h.id.raw()),
                        }),
                    );
                }
            }
        }

        // Daily telemetry sample + stall detection.
        let mut sampled = false;
        if self.time.elapsed_s - self.last_sample_s >= 86_400.0 {
            self.last_sample_s = self.time.elapsed_s;
            let sample = self.build_telemetry_sample();
            let win = self.config.constants.stall_window_days as usize;
            let thresh = self.config.constants.stall_velocity_threshold;
            if let Some(sig) = self.stall_detector.push_sample(
                &sample,
                win,
                thresh,
                self.capabilities.handled_em_matter,
            ) {
                self.flight_recorder.push(FlightEvent::StallDetected {
                    tick: self.time.tick,
                    signature: sig,
                });
            }
            self.samples.push(sample);
            sampled = true;
        }

        (sampled, None)
    }

    pub fn build_telemetry_sample(&self) -> WorldEnvelopeSample {
        let living: Vec<&HumanAgent> = self.humans.iter().filter(|h| h.alive).collect();
        let n_living = living.len() as u32;
        let denom = n_living.max(1) as f32;

        let mean_surplus = living.iter().map(|h| h.drives.survival_surplus).sum::<f32>() / denom;
        let total_food_kg: f32 = living.iter().map(|h| h.carried_food_kg).sum();
        let total_water_l: f32 = living.iter().map(|h| h.carried_water_l + h.water_liters).sum();
        let caloric_buffer_days = (total_food_kg * 2600.0) / (denom * 1950.0);
        let clean_water_buffer_days = total_water_l / (denom * 2.4);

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

        let external_recorded_rules: u32 = self.assemblies.iter().map(|a| a.marks.len() as u32).sum();
        let max_assembly_part_count = self
            .assemblies
            .iter()
            .map(|a| a.parts.len() as u32)
            .max()
            .unwrap_or(1);
        let max_solid_purity = self
            .assemblies
            .iter()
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
        let end_s = self.time.elapsed_s + target_days * 86_400.0;
        while self.time.elapsed_s < end_s {
            let res = self.step();
            if let Some(v) = res.violation {
                return (RunOutcome::InvariantFailed(v.kind), Some(v));
            }
            if self.living_count() == 0 {
                return (RunOutcome::Extinction, None);
            }
            if stop_on_stall && let Some(sig) = self.stall_detector.diagnosis {
                return (RunOutcome::Stalled(sig), None);
            }
        }
        (RunOutcome::Completed, None)
    }

    fn workspace_instrument_bonus(&self, pos: WorldPos) -> [f32; 10] {
        let mut bonus = [0.0f32; 10];
        for a in &self.assemblies {
            if a.pos.distance_2d_m(pos) < 32.0 && a.parts.len() >= 2 {
                for b in &mut bonus {
                    *b = (*b + 0.08).min(0.45);
                }
            }
        }
        bonus
    }

    pub(crate) fn agent_best_edge_um(&self, pos: WorldPos) -> f32 {
        self.assemblies
            .iter()
            .filter(|a| a.pos.distance_2d_m(pos) < 40.0)
            .map(|a| a.parts[0].geom.edge_radius_um)
            .fold(5000.0f32, f32::min)
    }

    pub(crate) fn record_first_winter_store(&mut self, agent_id: AgentId) {
        if self.capabilities.first_winter_stored_food_day.is_none() {
            self.record_physical_first(
                "First food stored through a winter lean season",
                Some(agent_id),
                |c, d| c.first_winter_stored_food_day = Some(d),
            );
        }
    }

    pub(crate) fn record_physical_first<F: FnOnce(&mut CapabilityRecords, f64)>(
        &mut self,
        desc: &str,
        agent_id: Option<AgentId>,
        setter: F,
    ) {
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

    fn push_causal_event(
        &mut self,
        parent: Option<u64>,
        agent: Option<AgentId>,
        assembly: Option<AssemblyId>,
        summary: String,
    ) {
        if self.causal_log.len() >= 4096 {
            return;
        }
        let resolved_parent = parent.or_else(|| {
            self.causal_log
                .iter()
                .rev()
                .find(|ev| {
                    (agent.is_some() && ev.subject_agent == agent)
                        || (assembly.is_some() && ev.subject_assembly == assembly)
                })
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::save::SaveFile;
    use th_core::SettlementId;

    #[test]
    fn inv04_determinism_straight_vs_save_reload_vs_multithread() {
        let cfg = ScenarioConfig {
            seed: 42,
            fine_grid_size: 16,
            ..Default::default()
        };

        // Run 1: straight through, 1 thread
        let mut sim_straight = Simulation::new(cfg.clone()).unwrap();
        sim_straight.set_threads(1);
        for _ in 0..40 {
            let r = sim_straight.step();
            assert!(r.violation.is_none(), "violation: {:?}", r.violation);
        }
        let hash_straight = sim_straight.state_hash();

        // Run 2: save & reload at halfway point (step 20)
        let mut sim_half = Simulation::new(cfg.clone()).unwrap();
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

        // Run 3: multi-threaded (8 threads)
        let mut sim_mt = Simulation::new(cfg).unwrap();
        sim_mt.set_threads(8);
        for _ in 0..40 {
            sim_mt.step();
        }
        let hash_mt = sim_mt.state_hash();

        assert_eq!(hash_straight, hash_reloaded, "save/reload hash mismatch!");
        assert_eq!(hash_straight, hash_mt, "1-thread vs 8-thread hash mismatch!");
    }

    #[test]
    fn m4_summarized_settlement_conserves_people_and_goods() {
        let mut s = SummarizedSettlement::new(SettlementId(1), WorldPos::new(5000.0, 5000.0, 0), 20);
        let mut rng = SplitMix64::new(77);
        for _ in 0..365 {
            s.step_macro(1.0, 0.2, &mut rng);
        }
        assert!(s.population >= 18);
        assert!(s.stored_food_kg.is_finite() && s.stored_food_kg >= 0.0);
        assert!(s.distinct_rules >= 8);
    }
}
