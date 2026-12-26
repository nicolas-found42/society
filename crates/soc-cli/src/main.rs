use clap::{Parser, Subcommand};
use rayon::prelude::*;
use serde_json::json;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;
use soc_core::observability::{
    EventLevel, OpContext, QueryFilter, SearchStatus, default_log_dir, events, parse_timestamp_ms,
    query_evidence, record_event, record_op_completed, record_op_failed, record_op_started,
};
use soc_core::{
    AssemblyId, ClimatePreset, ComputeBackendKind, PartId, RunMode, ScenarioConfig, ScenarioPreset, SettlementId,
    SexDistribution, SplitMix64, StartKit, WorldPos,
};
use soc_matter::{MaterialMix, MaterialTable, battery_voltage_v};
use soc_objects::{
    AssemblyInstance, PartGeometry, PhysicalPart, evaluate_cut, evaluate_strike_fracture,
};
use soc_sim::{RunOutcome, SaveFile, Simulation};

#[derive(Parser)]
#[command(name = "society-cli", about = "Headless runner, fuzzer, determinism auditor, and benchmark for Society")]
struct Cli {
    /// Optional operation ID to correlate events across invocations (defaults to SOC_OP_ID or a fresh ID).
    #[arg(long, global = true)]
    op_id: Option<String>,
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Run a single simulation seed headlessly.
    Run {
        #[arg(long)]
        scenario: Option<PathBuf>,
        /// One-click preset slug (default, solo, two_bands, colony_100, harsh_winter, high_gravity, sandbox).
        #[arg(long)]
        preset: Option<String>,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// Override total founders in band 0 (1..=500+, ignored if --scenario is supplied without override).
        #[arg(long)]
        founders: Option<u16>,
        /// Override fine region grid size (16..=256).
        #[arg(long)]
        grid_size: Option<u16>,
        /// Override planetary gravity in m/s^2 (1.0..=30.0).
        #[arg(long)]
        gravity: Option<f32>,
        /// Override run mode: canonical or sandbox.
        #[arg(long)]
        run_mode: Option<String>,
        #[arg(long, default_value_t = 365.0)]
        days: f64,
        /// Worker threads, up to 4. The result is the same for any number.
        #[arg(long, default_value_t = soc_sim::default_threads())]
        threads: usize,
        #[arg(long)]
        save_out: Option<PathBuf>,
        #[arg(long)]
        telemetry_jsonl: Option<PathBuf>,
        /// Print recent causal events, including household, exchange, and inter-band history.
        #[arg(long)]
        chronicle: bool,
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
    /// Determinism, save/reload, multi-thread, CPU vs wgpu Metal 4, settlement round-trip, and i128 ledger audit (INV-04).
    DeterminismAudit {
        #[arg(long, default_value_t = 42)]
        seed: u64,
        #[arg(long, default_value_t = 120)]
        steps: u64,
        /// Worker threads to compare with one thread, up to 4.
        #[arg(long, default_value_t = soc_sim::MAX_THREADS)]
        threads: usize,
    },
    /// Deterministic Primitive Physics Lab verifying physical, chemical, thermal, hydraulic, biological, and electrical mechanisms.
    PhysicsLab,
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
    /// Hardware throughput benchmark asserting >= 1.0 sim-year/real-second on 64x64 across 12, 64, and 500 living humans.
    Benchmark {
        #[arg(long, default_value_t = 365.0)]
        days: f64,
        #[arg(long, default_value_t = 64)]
        grid_size: u16,
        /// Optional single founder count to benchmark; when omitted runs the full 12, 64, and 500 founder suite.
        #[arg(long)]
        founders: Option<u16>,
        /// Worker threads, up to 4 (defaults to one per core).
        #[arg(long)]
        threads: Option<usize>,
    },
    /// Validate the 200-material CSV table (PRD 12.1).
    ValidateMaterials,
    /// Query persisted structured evidence by time range, operation ID, or event filters.
    QueryEvidence {
        /// Directory containing events.jsonl (defaults to SOC_LOG_DIR or .soc-logs).
        #[arg(long)]
        log_dir: Option<PathBuf>,
        /// Filter by operation ID (matches both op_id and parent_op_id).
        #[arg(long)]
        op_id: Option<String>,
        /// Inclusive start time (UTC ISO-8601 e.g. 2026-12-08T00:00:00Z, or epoch milliseconds).
        #[arg(long)]
        since: Option<String>,
        /// Inclusive end time (UTC ISO-8601 e.g. 2026-12-08T01:00:00Z, or epoch milliseconds).
        #[arg(long)]
        until: Option<String>,
        /// Filter by event name prefix (e.g. "save." or "sim.invariant").
        #[arg(long)]
        event: Option<String>,
        /// Filter by severity level (info, warn, error).
        #[arg(long)]
        level: Option<String>,
        /// Filter by component name (e.g. "soc-cli", "soc-sim", "soc-viewer").
        #[arg(long)]
        component: Option<String>,
        /// Filter by environment tag (e.g. "local", "test").
        #[arg(long)]
        env: Option<String>,
        /// Maximum number of matching events to return.
        #[arg(long, default_value_t = 500)]
        limit: usize,
    },
}

fn load_scenario(
    path: Option<PathBuf>,
    preset: Option<&str>,
    seed: u64,
    founders: Option<u16>,
    grid_size: Option<u16>,
    gravity: Option<f32>,
    run_mode: Option<&str>,
) -> Result<ScenarioConfig, String> {
    let mut cfg = if let Some(p) = path {
        let src = std::fs::read_to_string(&p).map_err(|e| format!("read {}: {e}", p.display()))?;
        ScenarioConfig::from_toml(&src).map_err(|e| e.to_string())?
    } else if let Some(slug) = preset {
        let p = ScenarioPreset::parse_slug(slug)
            .ok_or_else(|| format!("unknown preset '{slug}' (expected default, solo, two_bands, colony_100, harsh_winter, high_gravity, sandbox)"))?;
        p.build(soc_core::SeedSpec::Fixed(seed))
    } else {
        ScenarioConfig {
            seed: soc_core::SeedSpec::Fixed(seed),
            ..Default::default()
        }
    };
    if let Some(n) = founders
        && let Some(first) = cfg.bands.first_mut()
    {
        first.count = n;
        first.sex_distribution = SexDistribution::ExactFemales { females: n / 2 };
    }
    if let Some(g) = grid_size {
        cfg.fine_grid_size = g;
    }
    if let Some(grav) = gravity {
        cfg.planet.gravity_m_s2 = grav;
    }
    if let Some(rm) = run_mode {
        cfg.run_mode = match rm.to_ascii_lowercase().as_str() {
            "canonical" | "canonical_observer" | "observer" => RunMode::CanonicalObserver,
            "sandbox" | "physics_sandbox" => RunMode::PhysicsSandbox,
            other => return Err(format!("unknown --run-mode '{other}' (expected canonical or sandbox)")),
        };
    }
    cfg.validate().map_err(|e| e.to_string())?;
    Ok(cfg)
}

fn format_hash(h: &[u8; 32]) -> String {
    h.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

fn format_full_hash(h: &[u8; 32]) -> String {
    h.iter().map(|b| format!("{b:02x}")).collect()
}

fn make_ctx(op_id: Option<String>) -> OpContext {
    let resolved = op_id
        .or_else(|| std::env::var("SOC_OP_ID").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    match resolved {
        Some(id) => OpContext::with_op_id("soc-cli", id),
        None => OpContext::new("soc-cli"),
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let ctx = make_ctx(cli.op_id);
    match cli.command {
        Commands::QueryEvidence {
            log_dir,
            op_id,
            since,
            until,
            event,
            level,
            component,
            env,
            limit,
        } => {
            let since_ms = match since {
                Some(ref s) => match parse_timestamp_ms(s) {
                    Ok(ms) => Some(ms),
                    Err(e) => {
                        eprintln!("Invalid --since timestamp: {e}");
                        return ExitCode::FAILURE;
                    }
                },
                None => None,
            };
            let until_ms = match until {
                Some(ref u) => match parse_timestamp_ms(u) {
                    Ok(ms) => Some(ms),
                    Err(e) => {
                        eprintln!("Invalid --until timestamp: {e}");
                        return ExitCode::FAILURE;
                    }
                },
                None => None,
            };
            let level_parsed = match level {
                Some(ref l) => match EventLevel::parse(l) {
                    Some(lv) => Some(lv),
                    None => {
                        eprintln!("Invalid --level '{l}' (expected info, warn, or error)");
                        return ExitCode::FAILURE;
                    }
                },
                None => None,
            };
            let filter = QueryFilter {
                log_dir: log_dir.unwrap_or_else(default_log_dir),
                op_id,
                since_ms,
                until_ms,
                event_prefix: event,
                level: level_parsed,
                component,
                env,
                limit,
            };
            let result = query_evidence(filter);
            match serde_json::to_string_pretty(&result) {
                Ok(out) => println!("{out}"),
                Err(e) => {
                    eprintln!("Failed to serialize query result: {e}");
                    return ExitCode::FAILURE;
                }
            }
            if result.search_metadata.status == SearchStatus::Unavailable {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
        Commands::ValidateMaterials => {
            let t0 = Instant::now();
            record_op_started(&ctx, "validate-materials", json!({}));
            match MaterialTable::builtin() {
                Ok(t) => {
                    let total = t.all().len();
                    let raw = t.raw_count();
                    let made = total - raw;
                    let fold_in = t.all().iter().filter(|r| r.fold_in_candidate).count();
                    record_op_completed(
                        &ctx,
                        "validate-materials",
                        t0.elapsed().as_millis() as u64,
                        json!({
                            "total": total,
                            "raw": raw,
                            "made": made,
                            "fold_in_candidates": fold_in,
                        }),
                    );
                    println!(
                        "PASS: validated {total} materials ({raw} raw, {made} made, {fold_in} fold-in candidates)."
                    );
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    record_op_failed(
                        &ctx,
                        "validate-materials",
                        t0.elapsed().as_millis() as u64,
                        "materials_csv",
                        "validation_error",
                        &e.to_string(),
                        json!({}),
                    );
                    eprintln!("FAIL: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        Commands::Run {
            scenario,
            preset,
            seed,
            founders,
            grid_size,
            gravity,
            run_mode,
            days,
            threads,
            save_out,
            telemetry_jsonl,
            chronicle,
            stop_on_stall,
        } => {
            let t0 = Instant::now();
            record_op_started(
                &ctx,
                "run",
                json!({
                    "scenario": scenario.as_ref().map(|p| p.display().to_string()),
                    "preset": preset,
                    "seed_arg": seed,
                    "founders": founders,
                    "grid_size": grid_size,
                    "gravity": gravity,
                    "run_mode": run_mode,
                    "days": days,
                    "threads": threads,
                    "stop_on_stall": stop_on_stall,
                    "has_save_out": save_out.is_some(),
                    "has_telemetry_jsonl": telemetry_jsonl.is_some(),
                }),
            );
            let cfg = match load_scenario(
                scenario,
                preset.as_deref(),
                seed,
                founders,
                grid_size,
                gravity,
                run_mode.as_deref(),
            ) {
                Ok(c) => c,
                Err(e) => {
                    record_op_failed(
                        &ctx,
                        "run",
                        t0.elapsed().as_millis() as u64,
                        "scenario_file",
                        "scenario_error",
                        &e,
                        json!({}),
                    );
                    eprintln!("Scenario error: {e}");
                    return ExitCode::FAILURE;
                }
            };
            let mut sim = match Simulation::new(cfg) {
                Ok(s) => s,
                Err(e) => {
                    record_op_failed(
                        &ctx,
                        "run",
                        t0.elapsed().as_millis() as u64,
                        "sim_init",
                        "init_error",
                        &e,
                        json!({}),
                    );
                    eprintln!("Init error: {e}");
                    return ExitCode::FAILURE;
                }
            };
            sim.set_threads(threads);
            sim.set_op_context(ctx.clone());

            let (outcome, violation) = sim.run_for_days_with(days, stop_on_stall, write_stall_repro);
            let elapsed = t0.elapsed().as_secs_f64();
            let duration_ms = t0.elapsed().as_millis() as u64;

            if let Some(v) = violation {
                let repro_name = format!("repro_{}_{}.bin", sim.config.seed, sim.time.tick);
                let repro_res = SaveFile::from_sim(&sim, None, Some(v.to_string()))
                    .save_to_path_with_ctx(std::path::Path::new(&repro_name), &ctx);
                let repro_written = repro_res.is_ok();
                if let Err(ref save_err) = repro_res {
                    eprintln!("INVARIANT FAILURE: {v} (failed to write {repro_name}: {save_err})");
                } else {
                    eprintln!("INVARIANT FAILURE: {v} (wrote {repro_name})");
                }
                record_op_failed(
                    &ctx,
                    "run",
                    duration_ms,
                    "simulation",
                    &format!("{:?}", v.kind),
                    &v.to_string(),
                    json!({
                        "seed": sim.seed(),
                        "tick": v.tick,
                        "elapsed_days": sim.time.total_days(),
                        "repro_path": repro_name,
                        "repro_written": repro_written,
                        "repro_error": repro_res.err().map(|e| e.to_string()),
                    }),
                );
                return ExitCode::FAILURE;
            }
            if let Some(path) = save_out
                && let Err(e) = SaveFile::from_sim(&sim, None, None).save_to_path_with_ctx(&path, &ctx)
            {
                record_op_failed(
                    &ctx,
                    "run",
                    t0.elapsed().as_millis() as u64,
                    "filesystem",
                    "save_error",
                    &e.to_string(),
                    json!({ "path": path.display().to_string() }),
                );
                eprintln!("Failed to save {}: {e}", path.display());
                return ExitCode::FAILURE;
            }
            if let Some(path) = telemetry_jsonl {
                let jsonl = match soc_sim::telemetry::try_telemetry_to_jsonl(&sim.samples) {
                    Ok(s) => s,
                    Err(e) => {
                        record_op_failed(
                            &ctx,
                            "run",
                            t0.elapsed().as_millis() as u64,
                            "telemetry_encoder",
                            "encode_error",
                            &e.to_string(),
                            json!({ "path": path.display().to_string() }),
                        );
                        eprintln!("Failed to encode telemetry {}: {e}", path.display());
                        return ExitCode::FAILURE;
                    }
                };
                if let Err(e) = std::fs::write(&path, jsonl) {
                    record_op_failed(
                        &ctx,
                        "run",
                        t0.elapsed().as_millis() as u64,
                        "filesystem",
                        "io_error",
                        &e.to_string(),
                        json!({ "path": path.display().to_string() }),
                    );
                    eprintln!("Failed to write telemetry {}: {e}", path.display());
                    return ExitCode::FAILURE;
                }
                // PRD 9.1: companion binary column file alongside the JSONL index.
                let bin_path = path.with_extension("cols.bin");
                let bin = match soc_sim::telemetry::try_telemetry_to_bin(&sim.samples) {
                    Ok(b) => b,
                    Err(e) => {
                        record_op_failed(
                            &ctx,
                            "run",
                            t0.elapsed().as_millis() as u64,
                            "telemetry_encoder",
                            "encode_error",
                            &e.to_string(),
                            json!({ "path": bin_path.display().to_string() }),
                        );
                        eprintln!("Failed to encode telemetry {}: {e}", bin_path.display());
                        return ExitCode::FAILURE;
                    }
                };
                if let Err(e) = std::fs::write(&bin_path, bin) {
                    record_op_failed(
                        &ctx,
                        "run",
                        t0.elapsed().as_millis() as u64,
                        "filesystem",
                        "io_error",
                        &e.to_string(),
                        json!({ "path": bin_path.display().to_string() }),
                    );
                    eprintln!("Failed to write telemetry {}: {e}", bin_path.display());
                    return ExitCode::FAILURE;
                }
            }
            let mut deaths = std::collections::BTreeMap::<String, u32>::new();
            for h in sim.humans.iter().filter(|h| !h.alive) {
                *deaths.entry(format!("{:?}", h.death_cause)).or_default() += 1;
            }
            let final_hash = sim.state_hash();
            record_op_completed(
                &ctx,
                "run",
                t0.elapsed().as_millis() as u64,
                json!({
                    "seed": sim.seed(),
                    "outcome": format!("{outcome:?}"),
                    "tick": sim.time.tick,
                    "elapsed_days": sim.time.total_days(),
                    "living": sim.living_count(),
                    "births": sim.births_cum,
                    "state_hash": format_full_hash(&final_hash),
                    "samples_collected": sim.samples.len(),
                }),
            );
            if chronicle {
                for ev in &sim.causal_log {
                    println!("#{} tick {} — {}", ev.event_id, ev.tick, ev.summary);
                }
            }
            for (&id, band) in &sim.civic.bands {
                println!("Band {id} at last census: {} people, {} occupied shelters, tier {}, Gini {:.3}, unrest {:.2}",
                    band.population, band.occupied_shelters, band.tier, band.wealth_gini, band.unrest);
            }
            println!("Exchanges {}, reused shelters {}, federations {:?}",
                sim.civic.market_exchanges, sim.civic.reused_shelters, sim.civic.federations());
            println!("Shore landings {}, active ports {}",
                sim.region.patches.iter().map(|p| u64::from(p.ground.landings)).sum::<u64>(),
                soc_sim::watercraft::ports(&sim));
            let wildlife = sim.ecology.wildlife_census();
            println!("Wildlife: {} large grazers, {} small game, {} predators, {} carcasses",
                wildlife.large_grazers, wildlife.small_game, wildlife.predators, wildlife.carcasses);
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
                format_hash(&final_hash),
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
            let t0 = Instant::now();
            record_op_started(
                &ctx,
                "sweep",
                json!({
                    "seeds": seeds,
                    "start_seed": start_seed,
                    "days": days,
                    "grid_size": grid_size,
                    "small_cache": small_cache,
                    "with_distant_settlement": with_distant_settlement,
                    "require_v1": require_v1,
                }),
            );
            if seeds == 0 || start_seed.checked_add(seeds - 1).is_none() || !days.is_finite() || days <= 0.0 {
                let msg = "A sweep needs a nonempty seed range and a positive, finite duration.";
                record_op_failed(&ctx, "sweep", 0, "cli_args", "invalid_args", msg, json!({}));
                eprintln!("{msg}");
                return ExitCode::FAILURE;
            }
            let base = ScenarioConfig { fine_grid_size: grid_size, ..Default::default() };
            if let Err(err) = base.validate() {
                record_op_failed(
                    &ctx,
                    "sweep",
                    0,
                    "scenario_config",
                    "invalid_config",
                    &err.to_string(),
                    json!({}),
                );
                eprintln!("Invalid sweep configuration: {err}");
                return ExitCode::FAILURE;
            }
            if require_v1 && (seeds < 30 || days < 16.0 * 365.0 || small_cache || with_distant_settlement) {
                let msg = "The v1 gate requires at least 30 mild, bare-hands seeds, at least 16 simulated years, and all founders in full simulation.";
                record_op_failed(&ctx, "sweep", 0, "cli_args", "invalid_v1_gate", msg, json!({}));
                eprintln!("{msg}");
                return ExitCode::FAILURE;
            }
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
                    let seed_ctx = ctx.child("soc-cli.sweep_seed");
                    let seed_t0 = Instant::now();
                    record_event(
                        &seed_ctx,
                        events::SWEEP_SEED_STARTED,
                        EventLevel::Info,
                        json!({ "seed": seed, "days": days, "grid_size": grid_size }),
                    );
                    let mut cfg = ScenarioConfig {
                        seed: soc_core::SeedSpec::Fixed(seed),
                        fine_grid_size: grid_size,
                        climate: ClimatePreset::Mild,
                        ..base.clone()
                    };
                    if let Some(first) = cfg.bands.first_mut() {
                        first.start_kit = if small_cache {
                            StartKit::SmallCache
                        } else {
                            StartKit::Nothing
                        };
                    }
                    let mut sim = Simulation::new(cfg).expect("valid sweep scenario");
                    sim.set_op_context(seed_ctx.clone());
                    if with_distant_settlement {
                        let group: Vec<soc_core::AgentId> = sim.humans.iter().rev().take(4).map(|h| h.id).collect();
                        sim.summarize_group(SettlementId(1), &group);
                    }
                    let (outcome, violation) = sim.run_for_days_with(days, false, write_stall_repro);
                    if let Some(v) = violation {
                        let repro = format!("repro_{}_{}.bin", seed, sim.time.tick);
                        let save_res = SaveFile::from_sim(&sim, None, Some(v.to_string()))
                            .save_to_path_with_ctx(std::path::Path::new(&repro), &seed_ctx);
                        let repro_written = save_res.is_ok();
                        if let Err(ref err) = save_res {
                            eprintln!("Seed {seed}: could not write {repro}: {err}");
                        }
                        record_event(
                            &seed_ctx,
                            events::SWEEP_SEED_FAILED,
                            EventLevel::Error,
                            json!({
                                "seed": seed,
                                "tick": v.tick,
                                "kind": format!("{:?}", v.kind),
                                "error": v.to_string(),
                                "repro_path": repro,
                                "repro_written": repro_written,
                                "duration_ms": seed_t0.elapsed().as_millis() as u64,
                            }),
                        );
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
                    record_event(
                        &seed_ctx,
                        events::SWEEP_SEED_COMPLETED,
                        EventLevel::Info,
                        json!({
                            "seed": result.seed,
                            "outcome": format!("{:?}", result.outcome),
                            "simulated_days": result.simulated_days,
                            "living": result.living,
                            "births": result.births,
                            "v1": result.v1,
                            "duration_ms": seed_t0.elapsed().as_millis() as u64,
                        }),
                    );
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
            let summary_payload = json!({
                "seeds": seeds,
                "start_seed": start_seed,
                "inv_failures": inv_failures,
                "extinctions": extinctions,
                "v1_passed": v1_passed,
                "require_v1": require_v1,
                "v1_pass": v1_pass,
            });
            if inv_failures > 0 || (require_v1 && !v1_pass) {
                record_op_failed(
                    &ctx,
                    "sweep",
                    t0.elapsed().as_millis() as u64,
                    "simulation",
                    if inv_failures > 0 { "invariant_failure" } else { "v1_gate_failed" },
                    "sweep failed gate or invariants",
                    summary_payload,
                );
                ExitCode::FAILURE
            } else {
                record_op_completed(&ctx, "sweep", t0.elapsed().as_millis() as u64, summary_payload);
                ExitCode::SUCCESS
            }
        }
        Commands::PhysicsLab => {
            let t0 = Instant::now();
            record_op_started(&ctx, "physics-lab", json!({}));
            let report = soc_sim::physics_lab::run_physics_lab();
            println!("=== Society Primitive Physics Lab ({}/{} passed) ===", report.passed_count(), report.cases.len());
            for case in &report.cases {
                let status = if case.passed { "PASS" } else { "FAIL" };
                println!("  [{status}] {}: {}", case.name, case.detail);
            }
            let payload = json!({
                "total": report.cases.len(),
                "passed": report.passed_count(),
                "all_passed": report.all_passed(),
            });
            if report.all_passed() {
                record_op_completed(&ctx, "physics-lab", t0.elapsed().as_millis() as u64, payload);
                println!("PASS: all primitive physics mechanisms verified without domain verbs.");
                ExitCode::SUCCESS
            } else {
                record_op_failed(
                    &ctx,
                    "physics-lab",
                    t0.elapsed().as_millis() as u64,
                    "physics_lab",
                    "mechanism_failed",
                    "one or more primitive physics lab cases failed",
                    payload,
                );
                eprintln!("FAIL: primitive physics lab detected failures.");
                ExitCode::FAILURE
            }
        }
        Commands::DeterminismAudit { seed, steps, threads } => {
            let threads = threads.clamp(1, soc_sim::MAX_THREADS);
            let t0 = Instant::now();
            record_op_started(
                &ctx,
                "determinism-audit",
                json!({ "seed": seed, "steps": steps, "threads": threads }),
            );
            let cfg = ScenarioConfig {
                seed: soc_core::SeedSpec::Fixed(seed),
                fine_grid_size: 32,
                ..Default::default()
            };

            let mut s1 = Simulation::new(cfg.clone()).unwrap();
            s1.set_threads(1);
            s1.set_compute_backend(ComputeBackendKind::CpuSimd);
            for _ in 0..steps {
                if let Some(v) = s1.step().violation {
                    record_op_failed(
                        &ctx,
                        "determinism-audit",
                        t0.elapsed().as_millis() as u64,
                        "simulation",
                        &format!("{:?}", v.kind),
                        &v.to_string(),
                        json!({ "branch": "straight_1t", "tick": v.tick }),
                    );
                    eprintln!("FAIL: invariant violation during audit: {v}");
                    return ExitCode::FAILURE;
                }
            }
            let h_straight = s1.state_hash();
            let h_incr = s1.state_hash_incremental();
            let mass_drift_ug = s1.mass_ledger.delta_drift_ug();
            let energy_drift_uj = s1.energy_ledger.delta_drift_uj();
            let ledger_ok = mass_drift_ug == 0 && energy_drift_uj == 0;
            let incr_ok = h_straight == h_incr;

            let half = steps / 2;
            let mut s2 = Simulation::new(cfg.clone()).unwrap();
            s2.set_threads(1);
            s2.set_compute_backend(ComputeBackendKind::CpuSimd);
            for _ in 0..half {
                s2.step();
            }
            let bytes = SaveFile::from_sim(&s2, None, None).to_bytes().unwrap();
            let mut s2_reloaded = SaveFile::from_bytes(&bytes).unwrap().sim;
            s2_reloaded.set_threads(1);
            s2_reloaded.set_compute_backend(ComputeBackendKind::CpuSimd);
            for _ in half..steps {
                s2_reloaded.step();
            }
            let h_reload = s2_reloaded.state_hash();

            let mut s3 = Simulation::new(cfg.clone()).unwrap();
            s3.set_threads(threads);
            s3.set_compute_backend(ComputeBackendKind::CpuSimd);
            for _ in 0..steps {
                s3.step();
            }
            let h_mt = s3.state_hash();

            let mut s4 = Simulation::new(cfg.clone()).unwrap();
            s4.set_threads(threads);
            s4.set_compute_backend(ComputeBackendKind::WgpuMetal4);
            let gpu_active = s4.active_compute_backend();
            for _ in 0..steps {
                s4.step();
            }
            let h_wgpu = s4.state_hash();

            // Settlement summarize / expand conservation & deterministic round-trip audit.
            let mut s5a = Simulation::new(cfg.clone()).unwrap();
            s5a.set_threads(1);
            let mut s5b = Simulation::new(cfg).unwrap();
            s5b.set_threads(threads);
            let group: Vec<soc_core::AgentId> = s5a.humans.iter().take(4).map(|h| h.id).collect();
            let sidx_a = s5a.summarize_group(SettlementId(900), &group);
            let sidx_b = s5b.summarize_group(SettlementId(900), &group);
            for _ in 0..half {
                s5a.step();
                s5b.step();
            }
            s5a.expand_settlement(sidx_a);
            s5b.expand_settlement(sidx_b);
            let mut settlement_viol = None;
            for _ in half..steps {
                if let Some(v) = s5a.step().violation {
                    settlement_viol = Some(v);
                    break;
                }
                if let Some(v) = s5b.step().violation {
                    settlement_viol = Some(v);
                    break;
                }
            }
            let h_settle_1t = s5a.state_hash();
            let h_settle_mt = s5b.state_hash();
            let settlement_ok = settlement_viol.is_none()
                && h_settle_1t == h_settle_mt
                && s5a.mass_ledger.delta_drift_ug() == 0
                && s5a.energy_ledger.delta_drift_uj() == 0;

            let reload_ok = h_straight == h_reload;
            let mt_ok = h_straight == h_mt;
            let wgpu_ok = h_straight == h_wgpu;
            let passed = reload_ok && mt_ok && wgpu_ok && incr_ok && ledger_ok && settlement_ok;
            let audit_payload = json!({
                "seed": seed,
                "steps": steps,
                "threads": threads,
                "wgpu_active_backend": format!("{gpu_active:?}"),
                "straight_1t_hash": format_full_hash(&h_straight),
                "incremental_hash": format_full_hash(&h_incr),
                "save_reload_hash": format_full_hash(&h_reload),
                "parallel_mt_hash": format_full_hash(&h_mt),
                "wgpu_hash": format_full_hash(&h_wgpu),
                "settlement_1t_hash": format_full_hash(&h_settle_1t),
                "settlement_mt_hash": format_full_hash(&h_settle_mt),
                "mass_delta_drift_ug": mass_drift_ug,
                "energy_delta_drift_uj": energy_drift_uj,
                "save_reload_matches": reload_ok,
                "parallel_matches": mt_ok,
                "wgpu_matches": wgpu_ok,
                "incremental_matches": incr_ok,
                "settlement_ok": settlement_ok,
                "ledger_ok": ledger_ok,
                "passed": passed,
            });
            record_event(
                &ctx,
                events::AUDIT_DETERMINISM_RESULT,
                if passed { EventLevel::Info } else { EventLevel::Error },
                audit_payload.clone(),
            );

            println!("Straight (1T CPU):   {}", format_hash(&h_straight));
            println!("Incremental Merkle:  {}", format_hash(&h_incr));
            println!("Save/Reload (1T):    {}", format_hash(&h_reload));
            println!("Parallel ({threads}T CPU):  {}", format_hash(&h_mt));
            println!("wgpu ({gpu_active:?}): {}", format_hash(&h_wgpu));
            println!(
                "Settlement (1T/{threads}T): {} / {} (ok={settlement_ok})",
                format_hash(&h_settle_1t),
                format_hash(&h_settle_mt)
            );
            println!("i128 Ledger Drift:   mass={mass_drift_ug} ug, energy={energy_drift_uj} uJ");

            if passed {
                record_op_completed(&ctx, "determinism-audit", t0.elapsed().as_millis() as u64, audit_payload);
                println!("PASS: INV-04 bit-identical across 1T, {threads}T, wgpu, save/reload, incremental Merkle, and settlement summarize/expand with 0 i128 drift.");
                ExitCode::SUCCESS
            } else {
                record_op_failed(
                    &ctx,
                    "determinism-audit",
                    t0.elapsed().as_millis() as u64,
                    "simulation",
                    "inv04_divergence",
                    "INV-04 hash divergence or conservation drift detected",
                    audit_payload,
                );
                eprintln!("FAIL: INV-04 determinism or conservation audit failed!");
                ExitCode::FAILURE
            }
        }
        Commands::FuzzTools { trials, seed } => {
            let t0 = Instant::now();
            record_op_started(&ctx, "fuzz-tools", json!({ "trials": trials, "seed": seed }));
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
            let mut logged_failures = 0usize;
            const MAX_LOGGED_FUZZ_FAILURES: usize = 50;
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
                    if logged_failures < MAX_LOGGED_FUZZ_FAILURES {
                        logged_failures += 1;
                        record_event(
                            &ctx,
                            events::FUZZ_TRIAL_FAILED,
                            EventLevel::Error,
                            json!({
                                "trial": i,
                                "seed": seed,
                                "mat_id": mat_id,
                                "domain": "cutting",
                                "sharp_r": sharp_r,
                                "blunt_r": blunt_r,
                            }),
                        );
                    }
                }
                // 2. Heating: higher temperature raises thermal energy monotonically.
                let cold_p = PhysicalPart::new(PartId(10), MaterialMix::pure(mat_id), a.parts[0].geom.clone(), light_m, 290.0);
                let hot_p = PhysicalPart::new(PartId(11), MaterialMix::pure(mat_id), a.parts[0].geom.clone(), light_m, 650.0);
                if hot_p.thermal_energy_j(table) <= cold_p.thermal_energy_j(table) {
                    failures += 1;
                    if logged_failures < MAX_LOGGED_FUZZ_FAILURES {
                        logged_failures += 1;
                        record_event(
                            &ctx,
                            events::FUZZ_TRIAL_FAILED,
                            EventLevel::Error,
                            json!({ "trial": i, "seed": seed, "mat_id": mat_id, "domain": "heating" }),
                        );
                    }
                }
                // 3. Bending vs brittle fracture: brittle (B > 0.9) fractures; ductile (B < 0.15) work-hardens.
                let striker = PhysicalPart::new(PartId(12), MaterialMix::pure(3), PartGeometry::from_box_and_edge(0.1, 0.1, 0.08, 0.8, 4000.0, 1.2), 0.8, 293.0);
                let mut brittle = PhysicalPart::new(PartId(13), MaterialMix::pure(1), PartGeometry::from_box_and_edge(0.12, 0.08, 0.06, 0.6, 4000.0, 1.2), 0.6, 293.0);
                let mut ductile = PhysicalPart::new(PartId(14), MaterialMix::pure(81), PartGeometry::from_box_and_edge(0.12, 0.08, 0.06, 0.6, 4000.0, 1.2), 0.6, 293.0);
                let f_brittle = evaluate_strike_fracture(&striker, &mut brittle, 18.0, PartId(15), table);
                let f_ductile = evaluate_strike_fracture(&striker, &mut ductile, 18.0, PartId(16), table);
                if !(f_brittle.fractured && !f_ductile.fractured && ductile.matter.work_hardening > 0.0) {
                    failures += 1;
                    if logged_failures < MAX_LOGGED_FUZZ_FAILURES {
                        logged_failures += 1;
                        record_event(
                            &ctx,
                            events::FUZZ_TRIAL_FAILED,
                            EventLevel::Error,
                            json!({ "trial": i, "seed": seed, "mat_id": mat_id, "domain": "fracture" }),
                        );
                    }
                }
                // 4. Conducting: larger Rx gap between conductors in electrolyte yields higher voltage.
                let v_small = battery_voltage_v(&table.get(81).props, &table.get(82).props, &table.get(121).props);
                let v_large = battery_voltage_v(&table.get(94).props, &table.get(81).props, &table.get(121).props);
                if !(v_large > v_small && v_small > 0.0) {
                    failures += 1;
                    if logged_failures < MAX_LOGGED_FUZZ_FAILURES {
                        logged_failures += 1;
                        record_event(
                            &ctx,
                            events::FUZZ_TRIAL_FAILED,
                            EventLevel::Error,
                            json!({ "trial": i, "seed": seed, "mat_id": mat_id, "domain": "conducting" }),
                        );
                    }
                }
            }
            if failures == 0 {
                record_op_completed(
                    &ctx,
                    "fuzz-tools",
                    t0.elapsed().as_millis() as u64,
                    json!({ "trials": trials, "seed": seed, "failures": 0 }),
                );
                println!("PASS: INV-06 tool-behavior fuzzer passed {trials}/{trials} random trials across cutting, heating, bending/fracture, and conducting.");
                ExitCode::SUCCESS
            } else {
                record_op_failed(
                    &ctx,
                    "fuzz-tools",
                    t0.elapsed().as_millis() as u64,
                    "tool_math",
                    "inv06_violation",
                    &format!("INV-06 violated in {failures}/{trials} pairs"),
                    json!({ "trials": trials, "seed": seed, "failures": failures, "logged_failures": logged_failures }),
                );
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
            let t0 = Instant::now();
            record_op_started(
                &ctx,
                "fork-replay",
                json!({
                    "save": save.display().to_string(),
                    "days": days,
                    "curiosity_w_max": curiosity_w_max,
                    "airflow_heat_boost": airflow_heat_boost,
                    "decay_rate_scale": decay_rate_scale,
                }),
            );
            let loaded = match SaveFile::load_from_path_with_ctx(&save, &ctx) {
                Ok(s) => s,
                Err(e) => {
                    record_op_failed(
                        &ctx,
                        "fork-replay",
                        t0.elapsed().as_millis() as u64,
                        "save_file",
                        "load_error",
                        &e.to_string(),
                        json!({ "save": save.display().to_string() }),
                    );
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
            let forked_save = loaded.fork_with_constants_with_ctx(new_c, "CLI fork-replay".into(), &ctx);
            if let Err(err) = forked_save.sim.config.validate() {
                record_op_failed(
                    &ctx,
                    "fork-replay",
                    t0.elapsed().as_millis() as u64,
                    "scenario_config",
                    "invalid_fork_settings",
                    &err.to_string(),
                    json!({}),
                );
                eprintln!("Invalid fork settings: {err}");
                return ExitCode::FAILURE;
            }
            let mut base_sim = loaded.sim;
            let mut fork_sim = forked_save.sim;
            base_sim.set_op_context(ctx.child("soc-sim.baseline"));
            fork_sim.set_op_context(ctx.child("soc-sim.fork"));
            for (name, sim) in [("baseline", &mut base_sim), ("fork", &mut fork_sim)] {
                let (_, violation) = sim.run_for_days_with(days, false, write_stall_repro);
                if let Some(v) = violation {
                    record_op_failed(
                        &ctx,
                        "fork-replay",
                        t0.elapsed().as_millis() as u64,
                        "simulation",
                        &format!("{:?}", v.kind),
                        &v.to_string(),
                        json!({ "branch": name, "tick": v.tick }),
                    );
                    eprintln!("{name} failed invariant: {v}");
                    return ExitCode::FAILURE;
                }
            }

            let base_hash = base_sim.state_hash();
            let fork_hash = fork_sim.state_hash();
            record_op_completed(
                &ctx,
                "fork-replay",
                t0.elapsed().as_millis() as u64,
                json!({
                    "baseline_hash": format_full_hash(&base_hash),
                    "fork_hash": format_full_hash(&fork_hash),
                    "baseline_living": base_sim.living_count(),
                    "fork_living": fork_sim.living_count(),
                }),
            );
            println!(
                "Baseline after +{days:.0}d: living={} maxT={:.0}K rules={} hash={}",
                base_sim.living_count(),
                base_sim.capabilities.max_controlled_temp_k,
                base_sim.samples.last().map_or(0, |s| s.total_unique_causal_rules),
                format_hash(&base_hash),
            );
            println!(
                "Forked   after +{days:.0}d: living={} maxT={:.0}K rules={} hash={}",
                fork_sim.living_count(),
                fork_sim.capabilities.max_controlled_temp_k,
                fork_sim.samples.last().map_or(0, |s| s.total_unique_causal_rules),
                format_hash(&fork_hash),
            );
            ExitCode::SUCCESS
        }
        Commands::Benchmark {
            days,
            grid_size,
            founders,
            threads,
        } => {
            let t0 = Instant::now();
            let worker_threads = threads.unwrap_or_else(soc_sim::default_threads).clamp(1, soc_sim::MAX_THREADS);
            let profiles: Vec<u16> = match founders {
                Some(n) => vec![n],
                None => vec![12, 64, 500],
            };
            record_op_started(
                &ctx,
                "benchmark",
                json!({
                    "days": days,
                    "grid_size": grid_size,
                    "profiles": profiles,
                    "threads": worker_threads,
                }),
            );
            let patches = (grid_size as usize) * (grid_size as usize);
            println!(
                "=== Society 1-Year-Per-Second Benchmark ({grid_size}x{grid_size} = {patches} patches, {worker_threads} threads, {days:.0} sim-days) ==="
            );
            let mut all_passed = true;
            let mut profile_reports = Vec::new();
            for &count in &profiles {
                let mut cfg = ScenarioConfig {
                    seed: soc_core::SeedSpec::Fixed(101),
                    fine_grid_size: grid_size,
                    ..Default::default()
                };
                if count >= 100 {
                    // Distribute large populations across 10 bands spanning a fertile subtropical
                    // river basin so the 64x64 (1 km^2) landscape physically carries ~450-500 LIVING
                    // humans across all four seasons under LIQSS sleep-island scheduling.
                    cfg.climate = soc_core::ClimatePreset::WarmSavanna;
                    cfg.custom_moisture_scale = 1.6;
                    cfg.ecology.flora_biomass_richness = 4.5;
                    cfg.ecology.predator_density = 0.25;
                    let num_bands = 10u16;
                    let base_per = count / num_bands;
                    let rem = count % num_bands;
                    let mut bands = Vec::with_capacity(num_bands as usize);
                    for b in 0..num_bands {
                        let bc = base_per + u16::from(b < rem);
                        let col = b % 2;
                        let row = b / 2;
                        let x_norm = if col == 0 { 0.30 } else { 0.70 };
                        let y_norm = 0.14 + f32::from(row) * 0.18;
                        bands.push(soc_core::FoundingBandConfig {
                            name: format!("Band {}", b + 1),
                            count: bc,
                            sex_distribution: SexDistribution::ExactFemales { females: bc / 2 },
                            drop_zone: soc_core::DropZoneSpec::NormalizedCoord { x: x_norm, y: y_norm },
                            ..Default::default()
                        });
                    }
                    cfg.bands = bands;
                } else if let Some(first) = cfg.bands.first_mut() {
                    first.count = count;
                    first.sex_distribution = SexDistribution::ExactFemales { females: count / 2 };
                }
                let mut sim = Simulation::new(cfg).unwrap();
                sim.set_threads(worker_threads);
                sim.set_op_context(ctx.clone());
                let initial_people = sim.living_count();

                let t_run = Instant::now();
                let (outcome, viol) = sim.run_for_days(days, false);
                let wall_s = t_run.elapsed().as_secs_f64();
                if let Some(v) = viol {
                    record_op_failed(
                        &ctx,
                        "benchmark",
                        t0.elapsed().as_millis() as u64,
                        "simulation",
                        &format!("{:?}", v.kind),
                        &v.to_string(),
                        json!({ "founders": count, "tick": v.tick }),
                    );
                    eprintln!("Benchmark ({count} founders) failed invariant: {v}");
                    return ExitCode::FAILURE;
                }

                let t_save = Instant::now();
                let bytes = SaveFile::from_sim(&sim, None, None).to_bytes().unwrap();
                let save_ms = t_save.elapsed().as_secs_f64() * 1000.0;
                let t_load = Instant::now();
                let _ = SaveFile::from_bytes(&bytes).unwrap();
                let load_ms = t_load.elapsed().as_secs_f64() * 1000.0;

                let sim_years = sim.time.total_years();
                let years_per_sec = if wall_s > 0.0 { sim_years / wall_s } else { 0.0 };
                let years_per_min = years_per_sec * 60.0;
                let us_per_step = (wall_s * 1e6) / (sim.time.tick.max(1) as f64);
                let us_per_patch = us_per_step / (patches as f64);
                let us_per_founder = us_per_step / f64::from(initial_people.max(1));
                let alive_end = sim.living_count();
                let survived_full_year = outcome == RunOutcome::Completed && alive_end > 0;
                let met_1yps = years_per_sec >= 1.0 && survived_full_year;
                all_passed &= met_1yps;
                let tag = if met_1yps {
                    "PASS"
                } else if !survived_full_year {
                    "EXTINCT"
                } else {
                    "SLOW"
                };
                println!(
                    "[{tag}] founders={initial_people:>3} (alive={:>3}) | span={:.1}d ({} ticks) | wall={wall_s:.3}s | speed={years_per_sec:.2} sim-yr/s ({years_per_min:.1} sim-yr/min) | {us_per_step:.1} us/step ({us_per_patch:.3} us/patch, {us_per_founder:.2} us/human) | save={:.1}KB ({save_ms:.1}ms/{load_ms:.1}ms) | outcome={outcome:?}",
                    sim.living_count(),
                    sim.time.total_days(),
                    sim.time.tick,
                    bytes.len() as f64 / 1024.0,
                );
                profile_reports.push(json!({
                    "founders": initial_people,
                    "living_end": sim.living_count(),
                    "outcome": format!("{outcome:?}"),
                    "wall_s": wall_s,
                    "sim_years": sim_years,
                    "years_per_sec": years_per_sec,
                    "years_per_min": years_per_min,
                    "ticks": sim.time.tick,
                    "us_per_step": us_per_step,
                    "save_bytes": bytes.len(),
                    "save_ms": save_ms,
                    "load_ms": load_ms,
                    "met_1yps": met_1yps,
                }));
            }

            let summary = json!({
                "grid_size": grid_size,
                "threads": worker_threads,
                "all_met_1yps": all_passed,
                "profiles": profile_reports,
            });
            if all_passed {
                record_op_completed(&ctx, "benchmark", t0.elapsed().as_millis() as u64, summary);
                println!("PASS: all benchmark profiles achieved >= 1.0 simulated year per real second.");
                ExitCode::SUCCESS
            } else {
                record_op_failed(
                    &ctx,
                    "benchmark",
                    t0.elapsed().as_millis() as u64,
                    "benchmark",
                    "below_1yps_target",
                    "one or more benchmark profiles fell below 1.0 sim-year/sec",
                    summary,
                );
                eprintln!("FAIL: one or more benchmark profiles fell below 1.0 sim-year/real-second.");
                ExitCode::FAILURE
            }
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
