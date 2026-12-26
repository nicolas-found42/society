use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use soc_core::observability::{EventLevel, OpContext, events, record_event, record_state_transition};
use soc_core::{AssemblyId, SandboxKitItem, WorldPos};
use soc_sim::{SaveFile, Simulation};

/// Read-only observer commands (plus strictly sandbox-gated testbench commands) sent from the UI
/// thread to the background simulation thread. In `CanonicalObserver` mode, zero intervention is enforced.
#[derive(Debug, Clone)]
pub enum ObserverCommand {
    SetPaused(bool),
    SetSpeed(usize),
    /// Step as fast as the engine allows, ignoring `SetSpeed` until turned off.
    SetMaxSpeed(bool),
    StepOnce,
    RunDays(f64),
    Save(PathBuf),
    Load(PathBuf),
    ForkCuriosity(f32),
    SetAutoPause {
        firsts: bool,
        stall: bool,
        extinction: bool,
    },
    /// Non-canonical Physics Sandbox only: spawn a physical part at `pos`.
    SandboxSpawnItem {
        item: SandboxKitItem,
        pos: WorldPos,
    },
    /// Non-canonical Physics Sandbox only: add thermal energy to an assembly.
    SandboxHeatAssembly {
        assembly_id: AssemblyId,
        delta_j: f64,
    },
    Shutdown,
}

/// Immutable snapshot published from the background simulation thread to the viewer UI thread.
#[derive(Debug, Clone)]
pub struct SnapshotFrame {
    pub sim: Arc<Simulation>,
    pub paused: bool,
    pub status_msg: String,
}

/// Owns the dedicated background simulation thread and exposes a non-blocking immutable snapshot channel.
pub struct SimController {
    cmd_tx: Sender<ObserverCommand>,
    snap_rx: Receiver<SnapshotFrame>,
    worker: Option<JoinHandle<()>>,
    session_ctx: OpContext,
}

impl SimController {
    pub fn spawn(initial_sim: Simulation) -> (Self, SnapshotFrame) {
        let session_ctx = initial_sim
            .op_ctx
            .clone()
            .unwrap_or_else(|| OpContext::new("soc-viewer"));
        let initial_frame = SnapshotFrame {
            sim: Arc::new(initial_sim.clone()),
            paused: true,
            status_msg: "Observer mode active — zero intervention enforced.".into(),
        };
        let (cmd_tx, cmd_rx) = mpsc::channel::<ObserverCommand>();
        let (snap_tx, snap_rx) = mpsc::channel::<SnapshotFrame>();

        let worker_ctx = session_ctx.for_component("soc-viewer.worker");
        let worker = thread::spawn(move || {
            run_worker(initial_sim, cmd_rx, snap_tx, worker_ctx);
        });

        (
            Self {
                cmd_tx,
                snap_rx,
                worker: Some(worker),
                session_ctx,
            },
            initial_frame,
        )
    }

    pub fn send(&self, cmd: ObserverCommand) {
        let cmd_name = command_name(&cmd);
        if let Err(err) = self.cmd_tx.send(cmd) {
            record_event(
                &self.session_ctx,
                events::VIEWER_CHANNEL_ERROR,
                EventLevel::Error,
                json!({
                    "direction": "ui_to_worker",
                    "command": cmd_name,
                    "error": err.to_string(),
                }),
            );
        }
    }

    /// Non-blocking drain returning the most recent immutable snapshot frame, if any arrived.
    pub fn poll_latest(&self) -> Option<SnapshotFrame> {
        let mut latest = None;
        while let Ok(frame) = self.snap_rx.try_recv() {
            latest = Some(frame);
        }
        latest
    }
}

impl Drop for SimController {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(ObserverCommand::Shutdown);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn command_name(cmd: &ObserverCommand) -> &'static str {
    match cmd {
        ObserverCommand::SetPaused(_) => "set_paused",
        ObserverCommand::SetMaxSpeed(_) => "set_max_speed",
        ObserverCommand::SetSpeed(_) => "set_speed",
        ObserverCommand::StepOnce => "step_once",
        ObserverCommand::RunDays(_) => "run_days",
        ObserverCommand::Save(_) => "save",
        ObserverCommand::Load(_) => "load",
        ObserverCommand::ForkCuriosity(_) => "fork_curiosity",
        ObserverCommand::SetAutoPause { .. } => "set_auto_pause",
        ObserverCommand::SandboxSpawnItem { .. } => "sandbox_spawn_item",
        ObserverCommand::SandboxHeatAssembly { .. } => "sandbox_heat_assembly",
        ObserverCommand::Shutdown => "shutdown",
    }
}

/// Time between step batches at a fixed playback speed, and the longest uninterrupted stretch of
/// stepping at maximum speed (so commands stay responsive).
const BATCH_PERIOD: Duration = Duration::from_millis(8);
/// Minimum time between world snapshots while playing (~60 Hz).
const PUBLISH_PERIOD: Duration = Duration::from_millis(16);

fn run_worker(
    mut sim: Simulation,
    cmd_rx: Receiver<ObserverCommand>,
    snap_tx: Sender<SnapshotFrame>,
    worker_ctx: OpContext,
) {
    sim.set_op_context(worker_ctx.clone());
    sim.set_threads(soc_sim::default_threads());
    let mut paused = true;
    let mut steps_per_batch: usize = 2;
    let mut max_speed = false;
    let mut next_batch = Instant::now();
    let mut last_publish = Instant::now();
    let mut auto_pause_firsts = true;
    let mut auto_pause_stall = true;
    let mut auto_pause_extinction = true;
    let mut last_first_count = sim.next_causal_event_id;
    let mut status_msg = "Observer mode active — zero intervention enforced.".to_string();

    let publish = |sim: &Simulation, paused: bool, status_msg: &str| {
        if let Err(err) = snap_tx.send(SnapshotFrame {
            sim: Arc::new(sim.clone()),
            paused,
            status_msg: status_msg.to_string(),
        }) {
            record_event(
                &worker_ctx,
                events::VIEWER_CHANNEL_ERROR,
                EventLevel::Warn,
                json!({
                    "direction": "worker_to_ui",
                    "tick": sim.time.tick,
                    "error": err.to_string(),
                }),
            );
        }
    };

    loop {
        let cmd_opt = if paused {
            match cmd_rx.recv() {
                Ok(c) => Some(c),
                Err(_) => break,
            }
        } else {
            let wait = if max_speed {
                Duration::ZERO
            } else {
                next_batch.saturating_duration_since(Instant::now())
            };
            match cmd_rx.recv_timeout(wait) {
                Ok(c) => Some(c),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        };

        if let Some(cmd) = cmd_opt {
            match cmd {
                ObserverCommand::SetPaused(p) => {
                    if paused != p {
                        record_state_transition(
                            &worker_ctx,
                            "viewer.playback",
                            if paused { "paused" } else { "running" },
                            if p { "paused" } else { "running" },
                            "user_toggle",
                            json!({ "tick": sim.time.tick }),
                        );
                    }
                    paused = p;
                    publish(&sim, paused, &status_msg);
                }
                ObserverCommand::SetSpeed(s) => {
                    steps_per_batch = s.clamp(1, 60);
                }
                ObserverCommand::SetMaxSpeed(on) => {
                    max_speed = on;
                }
                ObserverCommand::SetAutoPause {
                    firsts,
                    stall,
                    extinction,
                } => {
                    auto_pause_firsts = firsts;
                    auto_pause_stall = stall;
                    auto_pause_extinction = extinction;
                }
                ObserverCommand::StepOnce => {
                    paused = true;
                    advance_steps(
                        &mut sim,
                        1,
                        None,
                        &mut paused,
                        &mut status_msg,
                        &mut last_first_count,
                        auto_pause_firsts,
                        auto_pause_stall,
                        auto_pause_extinction,
                        &worker_ctx,
                    );
                    publish(&sim, paused, &status_msg);
                }
                ObserverCommand::RunDays(days) => {
                    let cmd_ctx = worker_ctx.child("soc-viewer.run_days");
                    paused = true;
                    record_event(
                        &cmd_ctx,
                        events::VIEWER_COMMAND,
                        EventLevel::Info,
                        json!({ "command": "run_days", "days": days, "start_tick": sim.time.tick }),
                    );
                    let (outcome, viol) = sim.run_for_days(days, false);
                    last_first_count = sim.next_causal_event_id;
                    if let Some(v) = viol {
                        status_msg = format!("Paused: invariant violation {v}");
                        record_state_transition(
                            &cmd_ctx,
                            "viewer.playback",
                            "running",
                            "paused",
                            "invariant_violation",
                            json!({ "tick": v.tick, "kind": format!("{:?}", v.kind), "error": v.to_string() }),
                        );
                    } else {
                        status_msg = format!("Advanced +{days:.0}d ({outcome:?}).");
                    }
                    publish(&sim, paused, &status_msg);
                }
                ObserverCommand::Save(path) => {
                    let cmd_ctx = worker_ctx.child("soc-viewer.save");
                    match SaveFile::from_sim(&sim, None, None).save_to_path_with_ctx(&path, &cmd_ctx) {
                        Ok(()) => status_msg = format!("Saved snapshot to {}", path.display()),
                        Err(e) => status_msg = format!("Save failed: {e}"),
                    }
                    publish(&sim, paused, &status_msg);
                }
                ObserverCommand::Load(path) => {
                    let cmd_ctx = worker_ctx.child("soc-viewer.load");
                    match SaveFile::load_from_path_with_ctx(&path, &cmd_ctx) {
                        Ok(loaded) => {
                            let prev_seed = sim.seed();
                            let prev_tick = sim.time.tick;
                            sim = loaded.sim;
                            sim.set_op_context(worker_ctx.clone());
                            sim.set_threads(soc_sim::default_threads());
                            paused = true;
                            last_first_count = sim.next_causal_event_id;
                            status_msg = format!("Loaded snapshot from {}", path.display());
                            record_state_transition(
                                &cmd_ctx,
                                "viewer.world",
                                &format!("seed:{prev_seed}@tick:{prev_tick}"),
                                &format!("seed:{}@tick:{}", sim.seed(), sim.time.tick),
                                "user_load",
                                json!({ "path": path.display().to_string() }),
                            );
                        }
                        Err(e) => status_msg = format!("Load failed: {e}"),
                    }
                    publish(&sim, paused, &status_msg);
                }
                ObserverCommand::ForkCuriosity(scale) => {
                    let cmd_ctx = worker_ctx.child("soc-viewer.fork");
                    let mut c = sim.config.constants;
                    c.curiosity_w_max *= scale;
                    let forked = SaveFile::from_sim(&sim, None, None).fork_with_constants_with_ctx(
                        c,
                        format!("Viewer fork: curiosity x{scale:.2}"),
                        &cmd_ctx,
                    );
                    sim = forked.sim;
                    sim.set_op_context(worker_ctx.clone());
                    sim.set_threads(soc_sim::default_threads());
                    last_first_count = sim.next_causal_event_id;
                    status_msg = format!("Forked run with curiosity x{scale:.2}.");
                    publish(&sim, paused, &status_msg);
                }
                ObserverCommand::SandboxSpawnItem { item, pos } => {
                    match sim.sandbox_spawn_item(&item, pos) {
                        Ok(aid) => {
                            status_msg = format!("[SANDBOX] Spawned assembly #{} at ({:.0}, {:.0}).", aid.raw(), pos.x_m, pos.y_m);
                        }
                        Err(e) => {
                            status_msg = format!("Blocked: {e}");
                        }
                    }
                    publish(&sim, paused, &status_msg);
                }
                ObserverCommand::SandboxHeatAssembly { assembly_id, delta_j } => {
                    match sim.sandbox_heat_assembly(assembly_id, delta_j) {
                        Ok(()) => {
                            status_msg = format!("[SANDBOX] Injected {delta_j:.0} J into assembly #{}.", assembly_id.raw());
                        }
                        Err(e) => {
                            status_msg = format!("Blocked: {e}");
                        }
                    }
                    publish(&sim, paused, &status_msg);
                }
                ObserverCommand::Shutdown => {
                    record_event(
                        &worker_ctx,
                        events::VIEWER_COMMAND,
                        EventLevel::Info,
                        json!({ "command": "shutdown", "tick": sim.time.tick }),
                    );
                    break;
                }
            }
            continue;
        }

        if !paused {
            let now = Instant::now();
            let (steps, deadline) = if max_speed {
                (usize::MAX, Some(now + BATCH_PERIOD))
            } else {
                // Schedule from the previous due time so step cost does not slow playback; if the
                // engine cannot keep up, drop the backlog instead of trying to catch up.
                next_batch = (next_batch + BATCH_PERIOD).max(now);
                (steps_per_batch, None)
            };
            advance_steps(
                &mut sim,
                steps,
                deadline,
                &mut paused,
                &mut status_msg,
                &mut last_first_count,
                auto_pause_firsts,
                auto_pause_stall,
                auto_pause_extinction,
                &worker_ctx,
            );
            // A snapshot clones the whole world, so publish at display rate, plus on every auto-pause.
            if paused || last_publish.elapsed() >= PUBLISH_PERIOD {
                last_publish = Instant::now();
                publish(&sim, paused, &status_msg);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn advance_steps(
    sim: &mut Simulation,
    n: usize,
    deadline: Option<Instant>,
    paused: &mut bool,
    status_msg: &mut String,
    last_first_count: &mut u64,
    auto_pause_firsts: bool,
    auto_pause_stall: bool,
    auto_pause_extinction: bool,
    worker_ctx: &OpContext,
) {
    sim.step_batch(n, |sim, res| {
        if let Some(v) = &res.violation {
            *paused = true;
            *status_msg = format!("Paused: invariant violation {v}");
            record_state_transition(
                worker_ctx,
                "viewer.playback",
                "running",
                "paused",
                "invariant_violation",
                json!({ "tick": v.tick, "kind": format!("{:?}", v.kind), "error": v.to_string() }),
            );
            return false;
        }
        if auto_pause_extinction && sim.living_count() == 0 {
            *paused = true;
            *status_msg = "Auto-paused: last human died (extinction).".into();
            record_state_transition(
                worker_ctx,
                "viewer.playback",
                "running",
                "paused",
                "auto_pause_extinction",
                json!({ "tick": sim.time.tick }),
            );
            return false;
        }
        if auto_pause_stall && sim.stall_detector.stalled {
            *paused = true;
            *status_msg = format!(
                "Auto-paused: stall detected ({:?}).",
                sim.stall_detector.diagnosis
            );
            record_state_transition(
                worker_ctx,
                "viewer.playback",
                "running",
                "paused",
                "auto_pause_stall",
                json!({ "tick": sim.time.tick, "diagnosis": format!("{:?}", sim.stall_detector.diagnosis) }),
            );
            return false;
        }
        let firsts = sim.next_causal_event_id;
        if auto_pause_firsts && firsts > *last_first_count {
            *last_first_count = firsts;
            *paused = true;
            if let Some(ev) = sim.causal_log.back() {
                *status_msg = format!("Auto-paused on event: {}", ev.summary);
                record_state_transition(
                    worker_ctx,
                    "viewer.playback",
                    "running",
                    "paused",
                    "auto_pause_first",
                    json!({ "tick": ev.tick, "summary": ev.summary }),
                );
            }
            return false;
        }
        deadline.is_none_or(|d| Instant::now() < d)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use soc_core::ScenarioConfig;

    #[test]
    fn background_controller_publishes_immutable_snapshots_and_handles_fork() {
        let cfg = ScenarioConfig {
            seed: soc_core::SeedSpec::Fixed(9),
            fine_grid_size: 16,
            ..Default::default()
        };
        let sim = Simulation::new(cfg).unwrap();
        let (ctrl, init_frame) = SimController::spawn(sim);
        assert_eq!(init_frame.sim.time.tick, 0);
        assert!(init_frame.paused);

        ctrl.send(ObserverCommand::StepOnce);
        let mut stepped = None;
        for _ in 0..50 {
            if let Some(f) = ctrl.poll_latest() {
                stepped = Some(f);
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        let frame1 = stepped.expect("received stepped snapshot");
        assert_eq!(frame1.sim.time.tick, 1);

        let base_w = frame1.sim.config.constants.curiosity_w_max;
        ctrl.send(ObserverCommand::ForkCuriosity(1.5));
        let mut forked = None;
        for _ in 0..50 {
            if let Some(f) = ctrl.poll_latest() {
                forked = Some(f);
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        let frame2 = forked.expect("received forked snapshot");
        assert!((frame2.sim.config.constants.curiosity_w_max - base_w * 1.5).abs() < 1e-5);
    }

    #[test]
    fn max_speed_plays_until_paused_and_matches_headless_state() {
        let cfg = ScenarioConfig {
            seed: soc_core::SeedSpec::Fixed(9),
            fine_grid_size: 16,
            ..Default::default()
        };
        let mut headless = Simulation::new(cfg).unwrap();
        let (ctrl, _) = SimController::spawn(headless.clone());
        ctrl.send(ObserverCommand::SetAutoPause { firsts: false, stall: false, extinction: false });
        ctrl.send(ObserverCommand::SetMaxSpeed(true));
        ctrl.send(ObserverCommand::SetPaused(false));
        thread::sleep(Duration::from_millis(100));
        ctrl.send(ObserverCommand::SetPaused(true));

        let mut paused_frame = None;
        for _ in 0..400 {
            if let Some(f) = ctrl.poll_latest().filter(|f| f.paused) {
                paused_frame = Some(f);
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        let frame = paused_frame.expect("pause must interrupt maximum-speed playback");
        assert!(frame.sim.time.tick > 0);
        for _ in 0..frame.sim.time.tick {
            headless.step();
        }
        assert_eq!(headless.state_hash(), frame.sim.state_hash());
    }
}
