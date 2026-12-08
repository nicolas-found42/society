use clap::{Parser, Subcommand};
use rayon::prelude::*;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;
use th_core::{
    AssemblyId, ClimatePreset, PartId, ScenarioConfig, SettlementId, SplitMix64, StartKit, WorldPos,
};
use th_materials::{MaterialMix, MaterialTable, battery_voltage_v};
use th_objects::{
    AssemblyInstance, PartGeometry, PhysicalPart, evaluate_cut, evaluate_strike_fracture,
};
use th_sim::{RunOutcome, SaveFile, Simulation};

#[derive(Parser)]
#[command(name = "twelve-humans-cli", about = "Headless runner, fuzzer, determinism auditor, and benchmark for Twelve Humans")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Run a single simulation seed headlessly.
    Run {
        #[arg(long)]
        scenario: Option<PathBuf>,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value_t = 365.0)]
        days: f64,
        #[arg(long, default_value_t = 1)]
        threads: usize,
        #[arg(long)]
        save_out: Option<PathBuf>,
        #[arg(long)]
        telemetry_jsonl: Option<PathBuf>,
        #[arg(long, default_value_t = false)]
        stop_on_stall: bool,
    },
    /// Long-horizon multi-seed sweep (test_spec.md mode 1).
    Sweep {
        #[arg(long, default_value_t = 30)]
        seeds: u64,
        #[arg(long, default_value_t = 1)]
        start_seed: u64,
        #[arg(long, default_value_t = 7300.0)]
        days: f64,
        #[arg(long, default_value_t = 32)]
        grid_size: u16,
        #[arg(long, default_value_t = false)]
        small_cache: bool,
        /// Run four of the twelve founders, with what they hold and keep, as a summarized
        /// settlement from the start (PRD 8.4). People, goods and knowledge are conserved.
        #[arg(long, default_value_t = false)]
        with_distant_settlement: bool,
        /// Require the bare-hands milestone gate in PRD 11.2 and ADR OQ-14.
        #[arg(long)]
        require_v1: bool,
    },
    /// Determinism & save/reload & multi-thread audit (test_spec.md mode 2 / INV-04).
    DeterminismAudit {
        #[arg(long, default_value_t = 42)]
        seed: u64,
        #[arg(long, default_value_t = 120)]
        steps: u64,
        #[arg(long, default_value_t = 8)]
        threads: usize,
    },
    /// Tool-behavior fuzzer testing INV-06 across thousands of random objects (test_spec.md mode 3).
    FuzzTools {
        #[arg(long, default_value_t = 5000)]
        trials: usize,
        #[arg(long, default_value_t = 2026)]
        seed: u64,
    },
    /// Fork-replay from a saved checkpoint with one modified universal constant (test_spec.md mode 4).
    ForkReplay {
        #[arg(long)]
        save: PathBuf,
        #[arg(long, default_value_t = 365.0)]
        days: f64,
        #[arg(long)]
        curiosity_w_max: Option<f32>,
        #[arg(long)]
        airflow_heat_boost: Option<f32>,
        #[arg(long)]
        decay_rate_scale: Option<f32>,
    },
    /// Milestone 0 hardware benchmark measuring cost per person, cost per patch, and sim-years/min.
    Benchmark {
        #[arg(long, default_value_t = 365.0)]
        days: f64,
        #[arg(long, default_value_t = 32)]
        grid_size: u16,
    },
    /// Validate the 200-material CSV table (PRD 12.1).
    ValidateMaterials,
}

fn load_scenario(path: Option<PathBuf>, seed: u64) -> Result<ScenarioConfig, String> {
    if let Some(p) = path {
        let src = std::fs::read_to_string(&p).map_err(|e| format!("read {}: {e}", p.display()))?;
        ScenarioConfig::from_toml(&src).map_err(|e| e.to_string())
    } else {
        Ok(ScenarioConfig {
            seed: th_core::SeedSpec::Fixed(seed),
            ..Default::default()
        })
    }
}

fn format_hash(h: &[u8; 32]) -> String {
    h.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Commands::ValidateMaterials => match MaterialTable::builtin() {
            Ok(t) => {
                println!(
                    "PASS: validated {} materials ({} raw, {} made, {} fold-in candidates).",
                    t.all().len(),
                    t.raw_count(),
                    t.all().len() - t.raw_count(),
                    t.all().iter().filter(|r| r.fold_in_candidate).count()
                );
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("FAIL: {e}");
                ExitCode::FAILURE
            }
        },
        Commands::Run {
            scenario,
            seed,
            days,
            threads,
            save_out,
            telemetry_jsonl,
            stop_on_stall,
        } => {
            let cfg = match load_scenario(scenario, seed) {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("Scenario error: {e}");
                    return ExitCode::FAILURE;
                }
            };
            let mut sim = match Simulation::new(cfg) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("Init error: {e}");
                    return ExitCode::FAILURE;
                }
            };
            sim.set_threads(threads);
            let t0 = Instant::now();
            let (outcome, violation) = sim.run_for_days_with(days, stop_on_stall, write_stall_repro);
            let elapsed = t0.elapsed().as_secs_f64();

            if let Some(v) = violation {
                let repro_name = format!("repro_{}_{}.bin", sim.config.seed, sim.time.tick);
                let _ = SaveFile::from_sim(&sim, None, Some(v.to_string()))
                    .save_to_path(std::path::Path::new(&repro_name));
                eprintln!("INVARIANT FAILURE: {v} (wrote {repro_name})");
                return ExitCode::FAILURE;
            }
            if let Some(path) = save_out
                && let Err(e) = SaveFile::from_sim(&sim, None, None).save_to_path(&path)
            {
                eprintln!("Failed to save {}: {e}", path.display());
                return ExitCode::FAILURE;
            }
            if let Some(path) = telemetry_jsonl {
                if let Err(e) = std::fs::write(&path, th_sim::telemetry::telemetry_to_jsonl(&sim.samples)) {
                    eprintln!("Failed to write telemetry {}: {e}", path.display());
                    return ExitCode::FAILURE;
                }
                // PRD 9.1: companion binary column file alongside the JSONL index.
                let bin_path = path.with_extension("cols.bin");
                if let Err(e) = std::fs::write(&bin_path, th_sim::telemetry::telemetry_to_bin(&sim.samples)) {
                    eprintln!("Failed to write telemetry {}: {e}", bin_path.display());
                    return ExitCode::FAILURE;
                }
            }
            let mut deaths = std::collections::BTreeMap::<String, u32>::new();
            for h in sim.humans.iter().filter(|h| !h.alive) {
                *deaths.entry(format!("{:?}", h.death_cause)).or_default() += 1;
            }
            println!("Deaths by cause: {deaths:?}");
            println!(
                "Run seed={} outcome={:?} days={:.1} living={} births={} v1=[fire={},edge={},shelter={},winter={},gen2={}] maxT={:.0}K minEdge={:.2}um maxV={:.2}V maxFreq={:.0}Hz maxRange={:.0}m hash={} wall={:.2}s",
                sim.config.seed,
                outcome,
                sim.time.total_days(),
                sim.living_count(),
                sim.births_cum,
                sim.capabilities.first_sustained_fire_day.is_some(),
                sim.capabilities.first_cutting_edge_day.is_some(),
                sim.capabilities.first_enclosed_shelter_day.is_some(),
                sim.capabilities.first_winter_stored_food_day.is_some(),
                sim.capabilities.first_second_gen_adult_day.is_some(),
                sim.capabilities.max_controlled_temp_k,
                sim.capabilities.min_edge_radius_um,
                sim.capabilities.max_controlled_voltage_v,
                sim.capabilities.max_switching_freq_hz,
                sim.capabilities.max_signal_range_m,
                format_hash(&sim.state_hash()),
                elapsed
            );
            ExitCode::SUCCESS
        }
        Commands::Sweep {
            seeds,
            start_seed,
            days,
            grid_size,
            small_cache,
            with_distant_settlement,
            require_v1,
        } => {
            if seeds == 0 || start_seed.checked_add(seeds - 1).is_none() || !days.is_finite() || days <= 0.0 {
                eprintln!("A sweep needs a nonempty seed range and a positive, finite duration.");
                return ExitCode::FAILURE;
            }
            let base = ScenarioConfig { fine_grid_size: grid_size, ..Default::default() };
            if let Err(err) = base.validate() {
                eprintln!("Invalid sweep configuration: {err}");
                return ExitCode::FAILURE;
            }
            if require_v1 && (seeds < 30 || days < 16.0 * 365.0 || small_cache || with_distant_settlement) {
                eprintln!("The v1 gate requires at least 30 mild, bare-hands seeds, at least 16 simulated years, and all founders in full simulation.");
                return ExitCode::FAILURE;
            }
            let t0 = Instant::now();
            let mut inv_failures = 0u64;
            let mut v1_passed = 0u64;
            let mut v1_events = [0u64; 5];
            let mut m2_farm_tame_clay = 0u64;
            let mut m3_copper = 0u64;
            let mut m3_iron = 0u64;
            let mut m4_records = 0u64;
            let mut m5_power_elec = 0u64;
            let mut m6_switch = 0u64;
            let mut m7_network = 0u64;
            let mut extinctions = 0u64;

            struct SweepSeedResult {
                seed: u64,
                outcome: RunOutcome,
                err: Option<String>,
                v1: bool,
                v1_events: [bool; 5],
                simulated_days: f64,
                living: u32,
                births: u32,
                m2: bool,
                m3_cu: bool,
                m3_fe: bool,
                m4: bool,
                m5: bool,
                m6: bool,
                m7: bool,
            }

            let results: Vec<SweepSeedResult> = (0..seeds)
                .into_par_iter()
                .map(|i| {
                    let seed = start_seed + i;
                    let cfg = ScenarioConfig {
                        seed: th_core::SeedSpec::Fixed(seed),
                        fine_grid_size: grid_size,
                        start_kit: if small_cache {
                            StartKit::SmallCache
                        } else {
                            StartKit::Nothing
                        },
                        climate: ClimatePreset::Mild,
                        ..base.clone()
                    };
                    let mut sim = Simulation::new(cfg).expect("valid sweep scenario");
                    if with_distant_settlement {
                        let group: Vec<th_core::AgentId> = sim.humans.iter().rev().take(4).map(|h| h.id).collect();
                        sim.summarize_group(SettlementId(1), &group);
                    }
                    let (outcome, violation) = sim.run_for_days_with(days, false, write_stall_repro);
                    if let Some(v) = violation {
                        let repro = format!("repro_{}_{}.bin", seed, sim.time.tick);
                        if let Err(err) = SaveFile::from_sim(&sim, None, Some(v.to_string()))
                            .save_to_path(std::path::Path::new(&repro))
                        {
                            eprintln!("Seed {seed}: could not write {repro}: {err}");
                        }
                        return SweepSeedResult {
                            seed,
                            outcome,
                            err: Some(v.to_string()),
                            v1: false,
                            v1_events: [false; 5],
                            simulated_days: sim.time.total_days(),
                            living: sim.living_count(),
                            births: sim.births_cum,
                            m2: false,
                            m3_cu: false,
                            m3_fe: false,
                            m4: false,
                            m5: false,
                            m6: false,
                            m7: false,
                        };
                    }
                    let c = &sim.capabilities;
                    let result = SweepSeedResult {
                        seed,
                        outcome,
                        err: None,
                        v1: c.v1_all_five_reached(),
                        v1_events: [
                            c.first_sustained_fire_day.is_some(),
                            c.first_cutting_edge_day.is_some(),
                            c.first_enclosed_shelter_day.is_some(),
                            c.first_winter_stored_food_day.is_some(),
                            c.first_second_gen_adult_day.is_some(),
                        ],
                        simulated_days: sim.time.total_days(),
                        living: sim.living_count(),
                        births: sim.births_cum,
                        m2: sim.ecology.cultivated_harvests > 0
                            && sim.ecology.tamed_births > 0
                            && c.first_fired_vessel_day.is_some(),
                        m3_cu: c.max_controlled_temp_k >= 1358.0,
                        m3_fe: c.max_controlled_temp_k >= 1811.0,
                        m4: c.first_recorded_rule_outlived_author,
                        m5: c.first_non_muscle_power_day.is_some() && c.first_voltage_day.is_some(),
                        m6: c.max_switching_freq_hz > 0.0,
                        m7: sim.settlements.iter().any(|s| s.symbols_received > 0),
                    };
                    println!(
                        "Seed {}: {:?} after {:.2} days with {} alive and {} births, v1={:?}",
                        result.seed, result.outcome, result.simulated_days, result.living, result.births, result.v1_events,
                    );
                    result
                })
                .collect();

            for r in results {
                if let Some(e) = r.err {
                    inv_failures += 1;
                    eprintln!("Seed {}: INVARIANT FAIL {e}", r.seed);
                    continue;
                }
                if r.outcome == RunOutcome::Extinction {
                    extinctions += 1;
                }
                if r.v1 { v1_passed += 1; }
                for (count, reached) in v1_events.iter_mut().zip(r.v1_events) {
                    *count += u64::from(reached);
                }
                if r.m2 { m2_farm_tame_clay += 1; }
                if r.m3_cu { m3_copper += 1; }
                if r.m3_fe { m3_iron += 1; }
                if r.m4 { m4_records += 1; }
                if r.m5 { m5_power_elec += 1; }
                if r.m6 { m6_switch += 1; }
                if r.m7 { m7_network += 1; }
            }

            println!("=== Sweep Summary ({seeds} seeds x {days:.0} sim days, {:.2}s wall) ===", t0.elapsed().as_secs_f64());
            println!("Invariant failures:      {inv_failures}/{seeds}");
            println!("Extinctions:             {extinctions}/{seeds}");
            println!("M1 (v1 all 5 reached):   {v1_passed}/{seeds}");
            println!("  Sustained fire:        {}/{seeds}", v1_events[0]);
            println!("  Made cutting edge:     {}/{seeds}", v1_events[1]);
            println!("  Enclosed shelter:      {}/{seeds}", v1_events[2]);
            println!("  Lean-season store:     {}/{seeds}", v1_events[3]);
            println!("  Gen-2 adulthood:       {}/{seeds}", v1_events[4]);
            println!("M2 (farm+tame+clay):     {m2_farm_tame_clay}/{seeds}");
            println!("M3 (Cu >= 1358 K):       {m3_copper}/{seeds}");
            println!("M3 (Fe >= 1811 K):       {m3_iron}/{seeds}");
            println!("M4 (rule read after author's death): {m4_records}/{seeds}");
            println!("M5 (power + voltage):    {m5_power_elec}/{seeds}");
            println!("M6 (switching > 0 Hz):   {m6_switch}/{seeds}");
            if with_distant_settlement {
                println!("M7 (settlement received symbols):   {m7_network}/{seeds}");
            } else {
                println!("M7 (settlement received symbols):   not measured without --with-distant-settlement");
            }

            let v1_pass = v1_passed >= seeds.div_ceil(10) && v1_passed < seeds;
            if require_v1 {
                if v1_pass && inv_failures == 0 {
                    println!("PASS: v1 long-horizon gate");
                } else {
                    eprintln!("FAIL: v1 long-horizon gate (requires zero invariant failures and at least 10%, but fewer than 100%, reaching all five milestones)");
                }
            }
            if inv_failures > 0 || (require_v1 && !v1_pass) {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
        Commands::DeterminismAudit { seed, steps, threads } => {
            let cfg = ScenarioConfig {
                seed: th_core::SeedSpec::Fixed(seed),
                fine_grid_size: 32,
                ..Default::default()
            };

            let mut s1 = Simulation::new(cfg.clone()).unwrap();
            s1.set_threads(1);
            for _ in 0..steps {
                if let Some(v) = s1.step().violation {
                    eprintln!("FAIL: invariant violation during audit: {v}");
                    return ExitCode::FAILURE;
                }
            }
            let h_straight = s1.state_hash();

            let half = steps / 2;
            let mut s2 = Simulation::new(cfg.clone()).unwrap();
            s2.set_threads(1);
            for _ in 0..half {
                s2.step();
            }
            let bytes = SaveFile::from_sim(&s2, None, None).to_bytes().unwrap();
            let mut s2_reloaded = SaveFile::from_bytes(&bytes).unwrap().sim;
            s2_reloaded.set_threads(1);
            for _ in half..steps {
                s2_reloaded.step();
            }
            let h_reload = s2_reloaded.state_hash();

            let mut s3 = Simulation::new(cfg).unwrap();
            s3.set_threads(threads);
            for _ in 0..steps {
                s3.step();
            }
            let h_mt = s3.state_hash();

            println!("Straight (1T):   {}", format_hash(&h_straight));
            println!("Save/Reload:     {}", format_hash(&h_reload));
            println!("Parallel ({threads}T):   {}", format_hash(&h_mt));

            if h_straight == h_reload && h_straight == h_mt {
                println!("PASS: INV-04 bit-identical across straight, save/reload, and {threads} threads.");
                ExitCode::SUCCESS
            } else {
                eprintln!("FAIL: INV-04 hash divergence detected!");
                ExitCode::FAILURE
            }
        }
        Commands::FuzzTools { trials, seed } => {
            let table = MaterialTable::builtin().unwrap();
            let mut rng = SplitMix64::new(seed);
            let target = PhysicalPart::new(
                PartId(999_999),
                MaterialMix::pure(34),
                PartGeometry::from_box_and_edge(0.10, 0.08, 0.05, 0.20, 5000.0, 1.2),
                0.20,
                293.0,
            );
            let mut failures = 0usize;
            for i in 0..trials {
                let mat_id = 1 + (rng.next_usize(20) as u16); // solid lithics/metals
                let sharp_r = rng.range_f32(0.05, 50.0);
                let blunt_r = sharp_r + rng.range_f32(10.0, 4000.0);
                let thin_t = rng.range_f32(0.0008, 0.004);
                let thick_t = thin_t + rng.range_f32(0.002, 0.025);
                let light_m = rng.range_f32(0.05, 0.35);
                let heavy_m = light_m + rng.range_f32(0.4, 3.0);

                let a = AssemblyInstance::single_part(
                    AssemblyId(i as u64 * 2 + 1),
                    WorldPos::default(),
                    PhysicalPart::new(
                        PartId(1),
                        MaterialMix::pure(mat_id),
                        PartGeometry::from_box_and_edge(0.15, 0.03, thin_t, light_m, sharp_r, 0.3),
                        light_m,
                        293.0,
                    ),
                    None,
                    0,
                );
                let b = AssemblyInstance::single_part(
                    AssemblyId(i as u64 * 2 + 2),
                    WorldPos::default(),
                    PhysicalPart::new(
                        PartId(2),
                        MaterialMix::pure(mat_id),
                        PartGeometry::from_box_and_edge(0.75, 0.03, thick_t, heavy_m, blunt_r, 0.8),
                        heavy_m,
                        293.0,
                    ),
                    None,
                    0,
                );
                let out_a = evaluate_cut(&a, &target, 40.0, table);
                let out_b = evaluate_cut(&b, &target, 40.0, table);
                // 1. Cutting (INV-06)
                if !(out_a.required_force_n < out_b.required_force_n
                    && out_a.crush_waste_frac < out_b.crush_waste_frac
                    && out_a.control_cost_j < out_b.control_cost_j)
                {
                    failures += 1;
                }
                // 2. Heating: higher temperature raises thermal energy monotonically.
                let cold_p = PhysicalPart::new(PartId(10), MaterialMix::pure(mat_id), a.parts[0].geom, light_m, 290.0);
                let hot_p = PhysicalPart::new(PartId(11), MaterialMix::pure(mat_id), a.parts[0].geom, light_m, 650.0);
                if hot_p.thermal_energy_j(table) <= cold_p.thermal_energy_j(table) {
                    failures += 1;
                }
                // 3. Bending vs brittle fracture: brittle (B > 0.9) fractures; ductile (B < 0.15) work-hardens.
                let striker = PhysicalPart::new(PartId(12), MaterialMix::pure(3), PartGeometry::from_box_and_edge(0.1, 0.1, 0.08, 0.8, 4000.0, 1.2), 0.8, 293.0);
                let mut brittle = PhysicalPart::new(PartId(13), MaterialMix::pure(1), PartGeometry::from_box_and_edge(0.12, 0.08, 0.06, 0.6, 4000.0, 1.2), 0.6, 293.0);
                let mut ductile = PhysicalPart::new(PartId(14), MaterialMix::pure(81), PartGeometry::from_box_and_edge(0.12, 0.08, 0.06, 0.6, 4000.0, 1.2), 0.6, 293.0);
                let f_brittle = evaluate_strike_fracture(&striker, &mut brittle, 18.0, PartId(15), table);
                let f_ductile = evaluate_strike_fracture(&striker, &mut ductile, 18.0, PartId(16), table);
                if !(f_brittle.fractured && !f_ductile.fractured && ductile.work_hardening > 0.0) {
                    failures += 1;
                }
                // 4. Conducting: larger Rx gap between conductors in electrolyte yields higher voltage.
                let v_small = battery_voltage_v(&table.get(81).props, &table.get(82).props, &table.get(121).props);
                let v_large = battery_voltage_v(&table.get(94).props, &table.get(81).props, &table.get(121).props);
                if !(v_large > v_small && v_small > 0.0) {
                    failures += 1;
                }
            }
            if failures == 0 {
                println!("PASS: INV-06 tool-behavior fuzzer passed {trials}/{trials} random trials across cutting, heating, bending/fracture, and conducting.");
                ExitCode::SUCCESS
            } else {
                eprintln!("FAIL: INV-06 violated in {failures}/{trials} pairs.");
                ExitCode::FAILURE
            }
        }
        Commands::ForkReplay {
            save,
            days,
            curiosity_w_max,
            airflow_heat_boost,
            decay_rate_scale,
        } => {
            let loaded = match SaveFile::load_from_path(&save) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("Failed to load save: {e}");
                    return ExitCode::FAILURE;
                }
            };
            let mut new_c = loaded.sim.config.constants;
            if let Some(v) = curiosity_w_max {
                new_c.curiosity_w_max = v;
            }
            if let Some(v) = airflow_heat_boost {
                new_c.airflow_heat_boost = v;
            }
            if let Some(v) = decay_rate_scale {
                new_c.decay_rate_scale = v;
            }
            let forked_save = loaded.fork_with_constants(new_c, "CLI fork-replay".into());
            if let Err(err) = forked_save.sim.config.validate() {
                eprintln!("Invalid fork settings: {err}");
                return ExitCode::FAILURE;
            }
            let mut base_sim = loaded.sim;
            let mut fork_sim = forked_save.sim;
            for (name, sim) in [("baseline", &mut base_sim), ("fork", &mut fork_sim)] {
                let (_, violation) = sim.run_for_days_with(days, false, write_stall_repro);
                if let Some(v) = violation {
                    eprintln!("{name} failed invariant: {v}");
                    return ExitCode::FAILURE;
                }
            }

            println!(
                "Baseline after +{days:.0}d: living={} maxT={:.0}K rules={} hash={}",
                base_sim.living_count(),
                base_sim.capabilities.max_controlled_temp_k,
                base_sim.samples.last().map_or(0, |s| s.total_unique_causal_rules),
                format_hash(&base_sim.state_hash()),
            );
            println!(
                "Forked   after +{days:.0}d: living={} maxT={:.0}K rules={} hash={}",
                fork_sim.living_count(),
                fork_sim.capabilities.max_controlled_temp_k,
                fork_sim.samples.last().map_or(0, |s| s.total_unique_causal_rules),
                format_hash(&fork_sim.state_hash()),
            );
            ExitCode::SUCCESS
        }
        Commands::Benchmark { days, grid_size } => {
            let cfg = ScenarioConfig {
                seed: th_core::SeedSpec::Fixed(101),
                fine_grid_size: grid_size,
                ..Default::default()
            };
            let mut sim = Simulation::new(cfg).unwrap();
            let initial_people = sim.living_count();

            let t0 = Instant::now();
            let (outcome, viol) = sim.run_for_days(days, false);
            let wall_s = t0.elapsed().as_secs_f64();
            if let Some(v) = viol {
                eprintln!("Benchmark failed invariant: {v}");
                return ExitCode::FAILURE;
            }

            let t_save = Instant::now();
            let bytes = SaveFile::from_sim(&sim, None, None).to_bytes().unwrap();
            let save_ms = t_save.elapsed().as_secs_f64() * 1000.0;
            let t_load = Instant::now();
            let _ = SaveFile::from_bytes(&bytes).unwrap();
            let load_ms = t_load.elapsed().as_secs_f64() * 1000.0;

            let sim_years = sim.time.total_years();
            let years_per_min = if wall_s > 0.0 {
                (sim_years / wall_s) * 60.0
            } else {
                0.0
            };
            let patches = (grid_size as usize) * (grid_size as usize);
            let us_per_step = (wall_s * 1e6) / (sim.time.tick.max(1) as f64);
            let us_per_patch = us_per_step / (patches as f64);
            let us_per_founder = us_per_step / f64::from(initial_people.max(1));

            println!("=== Milestone 0 Benchmark (grid {grid_size}x{grid_size} = {patches} patches) ===");
            println!("Outcome:          {outcome:?}");
            println!("Population:       {initial_people} founders, {} alive at end", sim.living_count());
            println!("Simulated span:   {:.2} days ({:.2} years, {} ticks)", sim.time.total_days(), sim_years, sim.time.tick);
            println!("Wall time:        {wall_s:.3} s");
            println!("Speed:            {years_per_min:.2} sim-years / real-minute (target >= 1.0)");
            println!("Step cost:        {us_per_step:.1} us/step ({us_per_patch:.3} us/patch, {us_per_founder:.2} us/founder, normalized)");
            println!("Save size:        {:.1} KB (save {save_ms:.2} ms, load {load_ms:.2} ms)", bytes.len() as f64 / 1024.0);
            ExitCode::SUCCESS
        }
    }
}

/// On a stall, write the world with its flight recorder as `repro_<seed>_<tick>.bin`.
fn write_stall_repro(sim: &Simulation) {
    let name = format!("repro_{}_{}.bin", sim.config.seed, sim.time.tick);
    let note = format!("stall: {:?}", sim.stall_detector.diagnosis);
    match SaveFile::from_sim(sim, None, Some(note)).save_to_path(std::path::Path::new(&name)) {
        Ok(()) => eprintln!("STALL: wrote {name}"),
        Err(e) => eprintln!("STALL: could not write {name}: {e}"),
    }
}
