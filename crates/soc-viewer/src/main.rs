mod controller;
mod render;
mod setup;

use clap::Parser;
use controller::{ObserverCommand, SimController};
use eframe::egui;
use render::{OverlayMode, patch_rgb, render_offscreen_png};
use serde_json::json;
use setup::{SetupAction, SetupDraft};
use soc_core::observability::{
    EventLevel, OpContext, events, record_event, record_op_completed, record_op_failed, record_op_started,
};
use soc_core::{AgentId, AssemblyId, SandboxKitItem, ScenarioConfig, ScenarioPreset, SeedSpec, WorldPos};
use soc_matter::MaterialTable;
use soc_objects::describe_assembly;
use soc_sim::{SaveFile, Simulation};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

#[derive(Parser)]
#[command(name = "society-viewer", about = "Detailed 2D observer viewer and World Setup Screen for Society")]
struct Args {
    #[arg(long)]
    seed: Option<u64>,
    #[arg(long)]
    scenario: Option<PathBuf>,
    #[arg(long)]
    preset: Option<String>,
    #[arg(long)]
    load_save: Option<PathBuf>,
    /// Render an offscreen reference PNG after running `--offscreen-days` and exit.
    #[arg(long)]
    render_offscreen: Option<PathBuf>,
    /// Render the World Setup Screen's procedural 2D preview map to PNG and exit.
    #[arg(long)]
    render_setup_preview: Option<PathBuf>,
    /// Launch the live GUI window, capture an exact framebuffer screenshot after rendering, save to PNG, and close.
    #[arg(long)]
    screenshot_and_exit: Option<PathBuf>,
    /// Initial inspector tab when launching directly into a running simulation: how_far, person, object, patch, causes.
    #[arg(long)]
    tab: Option<String>,
    /// Initial zoom level when launching directly into a running simulation.
    #[arg(long)]
    zoom: Option<f32>,
    #[arg(long, default_value_t = 10.0)]
    offscreen_days: f64,
    /// Overlay for offscreen render: terrain, temperature, moisture, smoke, light, fertility, condition, sickness, knowledge.
    #[arg(long, default_value = "terrain")]
    overlay: String,
    /// Vertical layer for offscreen render (-2..=2).
    #[arg(long, default_value_t = 0, allow_hyphen_values = true)]
    layer: i8,
    /// Optional operation ID to correlate events (defaults to SOC_OP_ID or a fresh ID).
    #[arg(long)]
    op_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InspectorTab {
    Person,
    Object,
    Patch,
    CauseTracer,
    HowFarReport,
}

/// Active running simulation view (decoupled from World Setup lifecycle).
struct RunningView {
    controller: SimController,
    sim: Arc<Simulation>,
    paused: bool,
    steps_per_frame: usize,
    overlay: OverlayMode,
    layer: i8,
    show_dev_names: bool,
    auto_pause_firsts: bool,
    auto_pause_stall: bool,
    auto_pause_extinction: bool,
    selected_agent: Option<AgentId>,
    selected_assembly: Option<AssemblyId>,
    selected_patch: (u16, u16),
    tab: InspectorTab,
    zoom: f32,
    pan: egui::Vec2,
    save_path_input: String,
    fork_curiosity_scale: f32,
    sandbox_mat_id: u16,
    sandbox_mass_kg: f32,
    sandbox_temp_k: f32,
    sandbox_heat_j: f64,
    status_msg: String,
}

impl RunningView {
    fn new(initial_sim: Simulation, status_override: Option<String>) -> Self {
        let (controller, initial_frame) = SimController::spawn(initial_sim);
        let first_agent = initial_frame.sim.humans.first().map(|h| h.id);
        let first_asm = initial_frame.sim.assemblies.first().map(|a| a.instance_id);
        let center = initial_frame.sim.region.size / 2;
        let status_msg = status_override.unwrap_or_else(|| {
            if initial_frame.sim.config.run_mode.is_sandbox() {
                "NON-CANONICAL PHYSICS SANDBOX active — manual spawn & heat tools enabled.".into()
            } else {
                initial_frame.status_msg
            }
        });
        Self {
            controller,
            sim: initial_frame.sim,
            paused: initial_frame.paused,
            steps_per_frame: 2,
            overlay: OverlayMode::Terrain,
            layer: 0,
            show_dev_names: false,
            auto_pause_firsts: true,
            auto_pause_stall: true,
            auto_pause_extinction: true,
            selected_agent: first_agent,
            selected_assembly: first_asm,
            selected_patch: (center, center),
            tab: InspectorTab::HowFarReport,
            zoom: 1.0,
            pan: egui::Vec2::ZERO,
            save_path_input: "save_checkpoint.bin".into(),
            fork_curiosity_scale: 1.25,
            sandbox_mat_id: 61,
            sandbox_mass_kg: 1.5,
            sandbox_temp_k: 295.0,
            sandbox_heat_j: 50_000.0,
            status_msg,
        }
    }

    fn sync_auto_pause(&self) {
        self.controller.send(ObserverCommand::SetAutoPause {
            firsts: self.auto_pause_firsts,
            stall: self.auto_pause_stall,
            extinction: self.auto_pause_extinction,
        });
    }

    /// Returns `true` if the user clicked "New World" to return to the World Setup Screen.
    fn update(&mut self, ctx: &egui::Context) -> bool {
        let mut return_to_setup = false;
        if let Some(frame) = self.controller.poll_latest() {
            self.sim = frame.sim;
            self.paused = frame.paused;
            self.status_msg = frame.status_msg;
        }
        if !self.paused {
            ctx.request_repaint();
        }

        let table = MaterialTable::builtin().expect("builtin table");
        let is_sandbox = self.sim.config.run_mode.is_sandbox();

        // Non-Canonical Sandbox Watermark Banner
        if is_sandbox {
            egui::TopBottomPanel::top("sandbox_watermark")
                .frame(egui::Frame::NONE.fill(egui::Color32::from_rgb(168, 72, 16)).inner_margin(6.0))
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("⚠ NON-CANONICAL SANDBOX MODE — Manual physics testbench active (persisted in SaveFile & telemetry)")
                                .strong()
                                .color(egui::Color32::WHITE),
                        );
                    });
                });
        }

        // Top controls bar
        egui::TopBottomPanel::top("controls").show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("⬅ New World").clicked() {
                    return_to_setup = true;
                }
                ui.separator();
                if ui.button(if self.paused { "▶ Play" } else { "⏸ Pause" }).clicked() {
                    self.paused = !self.paused;
                    self.controller.send(ObserverCommand::SetPaused(self.paused));
                }
                if ui.button("Step").clicked() {
                    self.paused = true;
                    self.controller.send(ObserverCommand::StepOnce);
                }
                if ui.button("+30d").clicked() {
                    self.paused = true;
                    self.controller.send(ObserverCommand::RunDays(30.0));
                }
                if ui.button("+1yr").clicked() {
                    self.paused = true;
                    self.controller.send(ObserverCommand::RunDays(365.0));
                }
                if ui.add(egui::Slider::new(&mut self.steps_per_frame, 1..=60).text("Speed")).changed() {
                    self.controller.send(ObserverCommand::SetSpeed(self.steps_per_frame));
                }
                ui.separator();
                if ui.button("Save").clicked() {
                    let path = PathBuf::from(format!(
                        "save_seed_{}_tick_{}.bin",
                        self.sim.config.seed, self.sim.time.tick
                    ));
                    self.controller.send(ObserverCommand::Save(path));
                }
                if ui.button("Load").clicked() {
                    self.controller
                        .send(ObserverCommand::Load(PathBuf::from(&self.save_path_input)));
                }
                ui.add(egui::TextEdit::singleline(&mut self.save_path_input).desired_width(130.0));
                ui.add(egui::Slider::new(&mut self.fork_curiosity_scale, 0.5..=2.5).text("Fork W"));
                if ui.button("Fork").clicked() {
                    self.controller
                        .send(ObserverCommand::ForkCuriosity(self.fork_curiosity_scale));
                }
                ui.separator();
                ui.checkbox(&mut self.show_dev_names, "Dev names");
                let mut ap_changed = false;
                ap_changed |= ui.checkbox(&mut self.auto_pause_firsts, "Auto-pause firsts").changed();
                ap_changed |= ui.checkbox(&mut self.auto_pause_stall, "Stall").changed();
                ap_changed |= ui.checkbox(&mut self.auto_pause_extinction, "Extinction").changed();
                if ap_changed {
                    self.sync_auto_pause();
                }
            });
            ui.horizontal(|ui| {
                ui.label(format!(
                    "Day {:.1} (Yr {:.2}) | Tick {} | Living: {} ({} band(s)) | Births: {} | Max T: {:.0} K | Min Edge: {:.2} um | Max V: {:.1} V",
                    self.sim.time.total_days(),
                    self.sim.time.total_years(),
                    self.sim.time.tick,
                    self.sim.living_count(),
                    self.sim.config.bands.len(),
                    self.sim.births_cum,
                    self.sim.capabilities.max_controlled_temp_k,
                    self.sim.capabilities.min_edge_radius_um,
                    self.sim.capabilities.max_controlled_voltage_v,
                ));
            });
        });

        // Right inspector panel
        egui::SidePanel::right("inspector").min_width(320.0).show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut self.tab, InspectorTab::HowFarReport, "How Far");
                ui.selectable_value(&mut self.tab, InspectorTab::Person, "Person");
                ui.selectable_value(&mut self.tab, InspectorTab::Object, "Object");
                ui.selectable_value(&mut self.tab, InspectorTab::Patch, "Patch");
                ui.selectable_value(&mut self.tab, InspectorTab::CauseTracer, "Causes");
            });
            ui.separator();
            egui::ScrollArea::vertical().show(ui, |ui| match self.tab {
                InspectorTab::HowFarReport => {
                    ui.heading("How Far Did They Get");
                    let c = &self.sim.capabilities;
                    ui.label(format!(
                        "Mode: {:?} | Living: {} | Births: {}",
                        self.sim.config.run_mode,
                        self.sim.living_count(),
                        self.sim.births_cum
                    ));
                    ui.label(format!("Deaths [S/D/T/I/W/H/A]: {:?}", self.sim.deaths_by_cause));
                    ui.separator();
                    ui.label(format!("Max Controlled Temp: {:.1} K", c.max_controlled_temp_k));
                    ui.label(format!("Sharpest Made Edge: {:.2} um", c.min_edge_radius_um));
                    ui.label(format!("Max Non-Muscle Power: {:.1} W", c.max_mechanical_power_w));
                    ui.label(format!(
                        "Max Voltage / Current: {:.2} V / {:.2} A",
                        c.max_controlled_voltage_v, c.max_controlled_current_a
                    ));
                    ui.label(format!("Peak Switching Freq: {:.0} Hz", c.max_switching_freq_hz));
                    ui.label(format!(
                        "Max Signal Range / Bitrate: {:.0} m / {:.0} bps",
                        c.max_signal_range_m, c.max_channel_bitrate_bps
                    ));
                    ui.label(format!(
                        "Cultivated Harvests: {} | Tamed Births: {}",
                        self.sim.ecology.cultivated_harvests, self.sim.ecology.tamed_births
                    ));
                    ui.separator();
                    ui.heading("Physical Firsts (No Era Labels)");
                    for ev in &self.sim.causal_log {
                        ui.label(format!("t={}: {}", ev.tick, ev.summary));
                    }
                }
                InspectorTab::Person => {
                    ui.heading("Person Inspector");
                    if let Some(aid) = self.selected_agent
                        && let Some(h) = self.sim.humans.iter().find(|h| h.id == aid)
                    {
                        ui.label(format!(
                            "Agent #{} (Band #{}, {:?}) | Gen {} | Age {:.1} yr | Alive: {}",
                            h.id.raw(),
                            h.band_id + 1,
                            h.sex,
                            h.generation,
                            h.age_days / 365.0,
                            h.alive
                        ));
                        ui.label(format!(
                            "Energy: {:.0} kcal | Water: {:.2} L | Body T: {:.2} K",
                            h.energy_kcal, h.water_liters, h.body_temp_k
                        ));
                        ui.label(format!(
                            "Health: {:.2} | Injury: {:.2} | Illness: {:.2} | Surplus: {:.2}",
                            h.health_0_1, h.injury_0_1, h.illness_load_0_1, h.drives.survival_surplus
                        ));
                        let (cov_r, cov_f, w_blk, r_blk) = h.anatomy.effective_skin_protection();
                        ui.label(format!(
                            "Anatomy: Grip {:.0}% | Locomotion {:.0}% | Blood O2 {:.0}% | Antibodies {}",
                            h.anatomy.manipulator_grip_scale() * 100.0,
                            h.anatomy.locomotion_speed_scale() * 100.0,
                            h.anatomy.circulatory_immune.blood_o2_0_1 * 100.0,
                            h.anatomy.circulatory_immune.epitope_memory.len(),
                        ));
                        ui.label(format!(
                            "Worn Cover: R={cov_r:.2} ({:.0}% body, wind {:.0}%, rain {:.0}%)",
                            cov_f * 100.0,
                            w_blk * 100.0,
                            r_blk * 100.0,
                        ));
                        ui.label(format!("Strategy: {:?} | Last Action: {:?}", h.mind.last_strategy, h.mind.last_action));
                        ui.label(format!(
                            "Learned Rules: {} / 256 | Lexicon: {} words ({} shared)",
                            h.mind.rule_bank.active_count(),
                            h.mind.lexicon.entries.len(),
                            h.mind.lexicon.shared_word_count()
                        ));
                        ui.separator();
                        ui.label("Sensory Precision (6 bare + 4 hidden):");
                        ui.label(format!("{:.2?}", h.mind.senses.precision));
                        ui.separator();
                        ui.label("Known Words (villager speech):");
                        for w in h.mind.lexicon.entries.iter().take(12) {
                            ui.label(format!(
                                "  \"{}\" (agree {:.2}, uses {})",
                                w.phonetic_str(),
                                w.shared_agreement,
                                w.usage_count
                            ));
                        }
                    }
                }
                InspectorTab::Object => {
                    ui.heading("Object Inspector");
                    if let Some(oid) = self.selected_assembly
                        && let Some(a) = self.sim.assemblies.iter().find(|a| a.instance_id == oid)
                    {
                        ui.label(format!("Assembly #{} — {}", a.instance_id.raw(), describe_assembly(a, table)));
                        ui.label(format!(
                            "Parts: {} | Joints: {} | Mass: {:.3} kg | Marks: {}",
                            a.parts.len(),
                            a.joints.len(),
                            a.total_mass_kg(),
                            a.marks.len()
                        ));
                        if let Some(p) = a.primary_part() {
                            if self.show_dev_names {
                                ui.label(format!("[DEV] Material: {}", soc_matter::describe_material_props(&p.props())));
                            }
                            ui.label(format!(
                                "Edge: {:.2} um | Temp: {:.1} K | Moisture: {:.2} | Microbes: {:.2} | Chem: {:.2}",
                                p.geom.edge_radius_um, p.temp_k, p.moisture, p.microbe_load, p.chem_change
                            ));
                        }
                        if let Some(cav) = &a.cavity {
                            ui.label(format!(
                                "Cavity: vol {:.2} m3, R={:.2}, roof={:.2}, walls={:.2}, liq={:.2} L",
                                cav.interior_vol_m3,
                                cav.insulation_r,
                                cav.overhead_cover_0_1,
                                cav.lateral_enclosure_0_1,
                                cav.liquid_capacity_m3 * 1000.0
                            ));
                        }
                        if let Some(cache) = &a.cache {
                            ui.label(format!("Solver Memo: {:?} (stable {} steps)", cache.status, cache.stable_steps));
                        }
                    }
                }
                InspectorTab::Patch => {
                    let (gx, gy) = self.selected_patch;
                    let p = &self.sim.region.patches[self.sim.region.patch_index(gx, gy)];
                    ui.heading(format!("Patch ({gx}, {gy})"));
                    ui.label(format!(
                        "Elevation: {:.1} m | Temp: {:.1} K | Pressure: {:.0} Pa",
                        p.ground.elevation_m, p.air.temp_k, p.air.pressure_pa
                    ));
                    ui.label(format!(
                        "Humidity: {:.2} | Rain: {:.1} mm/h | Snow: {:.1} mm/h | Smoke: {:.2} kg",
                        p.air.humidity_0_1, p.air.rain_mm_hr, p.air.snow_mm_hr, p.air.smoke_kg
                    ));
                    ui.label(format!(
                        "Soil Moisture: {:.2} | Fertility: {:.2} | Water: {:.0} kg (microbes {:.2})",
                        p.ground.soil_moisture_0_1,
                        p.ground.soil_fertility_0_1,
                        p.ground.total_water_kg(),
                        p.ground.water_microbes.load_0_1
                    ));
                    ui.label(format!(
                        "Fire: {:.0} K (fuel {:.2} kg) | Airflow: {:.2} m/s | Enclosure R: {:.2}",
                        p.active_fire_temp_k, p.active_fire_fuel_kg, p.forced_airflow_m_s, p.enclosure_insulation_r
                    ));
                    if self.show_dev_names {
                        ui.label(format!(
                            "[DEV] Surface: {} | Subsoil: {} | Deep Ore: {}",
                            table.get(p.ground.surface_mat_id).dev_name,
                            table.get(p.ground.subsoil_mat_id).dev_name,
                            table.get(p.ground.deep_ore_mat_id).dev_name
                        ));
                    }
                }
                InspectorTab::CauseTracer => {
                    ui.heading("Cause Tracer (Backward Chain)");
                    for ev in self.sim.causal_log.iter().rev().take(25) {
                        let parent_tag = ev
                            .parent_event_id
                            .map_or_else(|| "root".into(), |pid| format!("<- ev#{pid}"));
                        ui.label(format!("ev#{} (t={}, {parent_tag}): {}", ev.event_id, ev.tick, ev.summary));
                    }
                    ui.separator();
                    ui.heading("Flight Recorder (Recent Events)");
                    for ev in self.sim.flight_recorder.recent(20) {
                        ui.label(format!("{ev:?}"));
                    }
                }
            });
        });

        // Left overlay, layer, and (if Sandbox) testbench controls
        egui::SidePanel::left("overlays").min_width(195.0).show(ctx, |ui| {
            ui.heading("Overlays");
            for mode in OverlayMode::ALL {
                ui.selectable_value(&mut self.overlay, mode, mode.label());
            }
            ui.separator();
            ui.heading("Vertical Layer");
            for (l, name) in [
                (-2, "-2 Deep Ore"),
                (-1, "-1 Subsoil"),
                (0, "0 Surface"),
                (1, "+1 Interior/Air"),
                (2, "+2 Canopy/Roof"),
            ] {
                ui.selectable_value(&mut self.layer, l, name);
            }
            ui.separator();
            ui.add(egui::Slider::new(&mut self.zoom, 0.5..=8.0).text("Zoom"));

            if is_sandbox {
                ui.separator();
                ui.colored_label(egui::Color32::from_rgb(255, 195, 95), "Physics Sandbox Tools");
                ui.add(egui::Slider::new(&mut self.sandbox_mat_id, 1..=200).text("Mat ID"));
                ui.add(egui::Slider::new(&mut self.sandbox_mass_kg, 0.1..=20.0).text("Mass kg"));
                ui.add(egui::Slider::new(&mut self.sandbox_temp_k, 200.0..=2000.0).text("Temp K"));
                if ui.button("Spawn at Selected Patch").clicked() {
                    let (gx, gy) = self.selected_patch;
                    let ps = self.sim.region.patch_size_m;
                    let pos = WorldPos::new((f64::from(gx) + 0.5) * ps, (f64::from(gy) + 0.5) * ps, 0);
                    self.controller.send(ObserverCommand::SandboxSpawnItem {
                        item: SandboxKitItem {
                            material_id: self.sandbox_mat_id,
                            mass_kg: self.sandbox_mass_kg,
                            edge_radius_um: 500.0,
                            cavity_vol_m3: 0.0,
                            temp_k: self.sandbox_temp_k,
                        },
                        pos,
                    });
                }
                ui.add(egui::Slider::new(&mut self.sandbox_heat_j, 1_000.0..=500_000.0).text("Heat J"));
                if let Some(aid) = self.selected_assembly
                    && ui.button("Heat Selected Assembly").clicked()
                {
                    self.controller.send(ObserverCommand::SandboxHeatAssembly {
                        assembly_id: aid,
                        delta_j: self.sandbox_heat_j,
                    });
                }
            }

            ui.separator();
            ui.label(&self.status_msg);
        });

        // Center 2D Map Canvas
        egui::CentralPanel::default().show(ctx, |ui| {
            let avail = ui.available_size();
            let (rect, response) = ui.allocate_exact_size(avail, egui::Sense::click_and_drag());
            if response.dragged() {
                self.pan += response.drag_delta();
            }
            let painter = ui.painter_at(rect);
            let n = self.sim.region.size;
            let base_cell = (rect.width().min(rect.height()) / f32::from(n)) * self.zoom;
            let origin = rect.min + self.pan;

            for gy in 0..n {
                for gx in 0..n {
                    let rgb = patch_rgb(&self.sim, gx, gy, self.overlay, self.layer);
                    let cell_rect = egui::Rect::from_min_size(
                        origin + egui::vec2(f32::from(gx) * base_cell, f32::from(gy) * base_cell),
                        egui::vec2(base_cell + 0.5, base_cell + 0.5),
                    );
                    painter.rect_filled(cell_rect, 0.0, egui::Color32::from_rgb(rgb[0], rgb[1], rgb[2]));
                }
            }

            let world_span = f64::from(n) * self.sim.region.patch_size_m;
            let map_px = f32::from(n) * base_cell;
            let to_screen = |x_m: f64, y_m: f64| -> egui::Pos2 {
                origin + egui::vec2(((x_m / world_span) as f32) * map_px, ((y_m / world_span) as f32) * map_px)
            };

            // Draw assemblies
            for asm in &self.sim.assemblies {
                let p = to_screen(asm.pos.x_m, asm.pos.y_m);
                let col = if asm.cavity.is_some_and(|c| c.can_shelter_person()) {
                    egui::Color32::from_rgb(235, 195, 110)
                } else {
                    egui::Color32::from_rgb(200, 200, 210)
                };
                painter.circle_filled(p, (base_cell * 0.28).max(2.5), col);
            }

            // Draw living humans colored by band
            for h in &self.sim.humans {
                if !h.alive {
                    continue;
                }
                let p = to_screen(h.pos.x_m, h.pos.y_m);
                let col = if self.selected_agent == Some(h.id) {
                    egui::Color32::from_rgb(255, 90, 90)
                } else {
                    let rgb = setup::BAND_PIN_COLORS[(h.band_id as usize) % setup::BAND_PIN_COLORS.len()];
                    egui::Color32::from_rgb(rgb[0], rgb[1], rgb[2])
                };
                painter.circle_filled(p, (base_cell * 0.4).max(3.5), col);
            }

            // Click selection for patch / nearest human / nearest object
            if response.clicked()
                && let Some(click) = response.interact_pointer_pos()
            {
                let rel = click - origin;
                let gx = ((rel.x / base_cell).floor() as i32).clamp(0, i32::from(n) - 1) as u16;
                let gy = ((rel.y / base_cell).floor() as i32).clamp(0, i32::from(n) - 1) as u16;
                self.selected_patch = (gx, gy);
                let click_xm = (f64::from(rel.x) / f64::from(map_px)) * world_span;
                let click_ym = (f64::from(rel.y) / f64::from(map_px)) * world_span;
                let click_pos = WorldPos::new(click_xm, click_ym, 0);
                if let Some(h) = self
                    .sim
                    .humans
                    .iter()
                    .filter(|h| h.alive)
                    .min_by(|a, b| a.pos.distance_2d_m(click_pos).total_cmp(&b.pos.distance_2d_m(click_pos)))
                    && h.pos.distance_2d_m(click_pos) < 35.0
                {
                    self.selected_agent = Some(h.id);
                    self.tab = InspectorTab::Person;
                } else if let Some(a) = self
                    .sim
                    .assemblies
                    .iter()
                    .min_by(|a, b| a.pos.distance_2d_m(click_pos).total_cmp(&b.pos.distance_2d_m(click_pos)))
                    && a.pos.distance_2d_m(click_pos) < 35.0
                {
                    self.selected_assembly = Some(a.instance_id);
                    self.tab = InspectorTab::Object;
                } else {
                    self.tab = InspectorTab::Patch;
                }
            }
        });

        return_to_setup
    }
}

/// Top-level application lifecycle state machine (Issue #52 §2).
enum AppState {
    WorldSetup(Box<SetupDraft>),
    Running(Box<RunningView>),
}

struct SocietyApp {
    state: AppState,
    ctx: OpContext,
    screenshot_out: Option<PathBuf>,
    screenshot_frame: u32,
    screenshot_requested: bool,
}

impl SocietyApp {
    fn new_setup(draft: SetupDraft, ctx: OpContext, screenshot_out: Option<PathBuf>) -> Self {
        Self {
            state: AppState::WorldSetup(Box::new(draft)),
            ctx,
            screenshot_out,
            screenshot_frame: 0,
            screenshot_requested: false,
        }
    }

    fn new_running(
        sim: Simulation,
        ctx: OpContext,
        screenshot_out: Option<PathBuf>,
        tab: Option<InspectorTab>,
        zoom: Option<f32>,
    ) -> Self {
        let mut view = RunningView::new(sim, None);
        if let Some(t) = tab {
            view.tab = t;
        }
        if let Some(z) = zoom {
            view.zoom = z.clamp(0.5, 16.0);
        }
        Self {
            state: AppState::Running(Box::new(view)),
            ctx,
            screenshot_out,
            screenshot_frame: 0,
            screenshot_requested: false,
        }
    }
}

impl eframe::App for SocietyApp {
    fn update(&mut self, egui_ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let mut next_state: Option<AppState> = None;
        match &mut self.state {
            AppState::WorldSetup(draft) => {
                if let Some(action) = draft.show(egui_ctx) {
                    match action {
                        SetupAction::StartSimulation(mut sim) => {
                            sim.set_op_context(self.ctx.clone());
                            next_state = Some(AppState::Running(Box::new(RunningView::new(*sim, None))));
                        }
                        SetupAction::LoadSave(mut sim, msg) => {
                            sim.set_op_context(self.ctx.clone());
                            next_state = Some(AppState::Running(Box::new(RunningView::new(*sim, Some(msg)))));
                        }
                    }
                }
            }
            AppState::Running(view) => {
                if view.update(egui_ctx) {
                    let prev_cfg = view.sim.config.clone();
                    next_state = Some(AppState::WorldSetup(Box::new(SetupDraft::from_config(prev_cfg))));
                }
            }
        }
        if let Some(st) = next_state {
            self.state = st;
        }

        // Capture exact live framebuffer screenshot when requested via --screenshot-and-exit
        if let Some(out_path) = self.screenshot_out.clone() {
            self.screenshot_frame += 1;
            let captured = egui_ctx.input(|i| {
                i.events.iter().find_map(|ev| match ev {
                    egui::Event::Screenshot { image, .. } => Some(Arc::clone(image)),
                    _ => None,
                })
            });
            if let Some(img) = captured {
                let w = img.size[0] as u32;
                let h = img.size[1] as u32;
                let mut rgb = image::RgbImage::new(w, h);
                for y in 0..h {
                    for x in 0..w {
                        let px = img.pixels[(y * w + x) as usize];
                        rgb.put_pixel(x, y, image::Rgb([px.r(), px.g(), px.b()]));
                    }
                }
                if let Err(e) = rgb.save(&out_path) {
                    eprintln!("Failed to save live GUI screenshot {}: {e}", out_path.display());
                } else {
                    println!("Captured live GUI screenshot {}x{} to {}", w, h, out_path.display());
                }
                self.screenshot_out = None;
                egui_ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else if self.screenshot_frame >= 4 && !self.screenshot_requested {
                self.screenshot_requested = true;
                egui_ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
                egui_ctx.request_repaint();
            } else {
                egui_ctx.request_repaint();
            }
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let t0 = Instant::now();
    let ctx = args
        .op_id
        .clone()
        .or_else(|| std::env::var("SOC_OP_ID").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(|id| OpContext::with_op_id("soc-viewer", id))
        .unwrap_or_else(|| OpContext::new("soc-viewer"));

    let mode = if args.render_offscreen.is_some() {
        "offscreen"
    } else if args.render_setup_preview.is_some() {
        "setup_preview"
    } else if args.scenario.is_some() || args.load_save.is_some() {
        "interactive_direct"
    } else {
        "interactive_setup"
    };
    record_op_started(
        &ctx,
        "viewer",
        json!({
            "mode": mode,
            "seed": args.seed,
            "scenario": args.scenario.as_ref().map(|p| p.display().to_string()),
            "preset": args.preset,
            "load_save": args.load_save.as_ref().map(|p| p.display().to_string()),
            "offscreen_days": args.offscreen_days,
            "overlay": args.overlay,
            "layer": args.layer,
        }),
    );

    // Optional headless setup-preview PNG render (verifies World Setup 2D preview deterministically)
    if let Some(preview_png) = args.render_setup_preview {
        let seed = SeedSpec::Fixed(args.seed.unwrap_or(42));
        let cfg = if let Some(slug) = args.preset.as_deref() {
            ScenarioPreset::parse_slug(slug)
                .ok_or_else(|| format!("unknown preset '{slug}'"))?
                .build(seed)
        } else if let Some(scen_path) = &args.scenario {
            let src = std::fs::read_to_string(scen_path)?;
            ScenarioConfig::from_toml(&src)?
        } else {
            ScenarioPreset::TwoRivalBands.build(seed)
        };
        let draft = SetupDraft::from_config(cfg);
        let img = draft.render_region_preview_image(512);
        img.save(&preview_png)?;
        record_op_completed(
            &ctx,
            "viewer",
            t0.elapsed().as_millis() as u64,
            json!({
                "mode": "setup_preview",
                "preview_gen_ms": draft.preview_gen_ms,
                "path": preview_png.display().to_string(),
            }),
        );
        println!(
            "Rendered World Setup 2D preview ({:.2} ms) {}x{} to {}",
            draft.preview_gen_ms,
            img.width(),
            img.height(),
            preview_png.display()
        );
        return Ok(());
    }

    // Offscreen simulation frame render
    if let Some(png_path) = args.render_offscreen {
        let mut sim: Simulation = if let Some(save_path) = &args.load_save {
            SaveFile::load_from_path_with_ctx(save_path, &ctx)?.sim
        } else if let Some(scen_path) = &args.scenario {
            let src = std::fs::read_to_string(scen_path)?;
            Simulation::new(ScenarioConfig::from_toml(&src)?)?
        } else {
            let seed = SeedSpec::Fixed(args.seed.unwrap_or(1));
            let cfg = if let Some(slug) = args.preset.as_deref() {
                ScenarioPreset::parse_slug(slug)
                    .ok_or_else(|| format!("unknown preset '{slug}'"))?
                    .build(seed)
            } else {
                ScenarioConfig { seed, ..Default::default() }
            };
            Simulation::new(cfg)?
        };
        sim.set_op_context(ctx.clone());
        let (outcome, violation) = sim.run_for_days(args.offscreen_days, false);
        if let Some(v) = violation {
            record_op_failed(
                &ctx,
                "viewer",
                t0.elapsed().as_millis() as u64,
                "simulation",
                &format!("{:?}", v.kind),
                &v.to_string(),
                json!({ "mode": "offscreen", "tick": v.tick, "seed": sim.seed() }),
            );
            return Err(Box::new(v));
        }
        let overlay = match args.overlay.as_str() {
            "temperature" => OverlayMode::Temperature,
            "moisture" => OverlayMode::Moisture,
            "smoke" => OverlayMode::AirSmoke,
            "light" => OverlayMode::Light,
            "fertility" => OverlayMode::SoilFertility,
            "condition" => OverlayMode::ObjectCondition,
            "sickness" => OverlayMode::Sickness,
            "knowledge" => OverlayMode::KnowledgeAndKinship,
            _ => OverlayMode::Terrain,
        };
        let layer = args.layer.clamp(-2, 2);
        let img = render_offscreen_png(&sim, overlay, layer, 8);
        img.save(&png_path)?;
        record_event(
            &ctx,
            events::VIEWER_OFFSCREEN_RENDERED,
            EventLevel::Info,
            json!({
                "outcome": format!("{outcome:?}"),
                "overlay": format!("{overlay:?}"),
                "layer": layer,
                "width": img.width(),
                "height": img.height(),
                "path": png_path.display().to_string(),
                "tick": sim.time.tick,
                "seed": sim.seed(),
            }),
        );
        record_op_completed(
            &ctx,
            "viewer",
            t0.elapsed().as_millis() as u64,
            json!({ "mode": "offscreen", "outcome": format!("{outcome:?}") }),
        );
        println!(
            "Rendered offscreen reference frame ({:?}, layer {}) {}x{} to {}",
            overlay,
            layer,
            img.width(),
            img.height(),
            png_path.display()
        );
        return Ok(());
    }

    let init_tab = args.tab.as_deref().and_then(|s| match s.to_ascii_lowercase().as_str() {
        "person" => Some(InspectorTab::Person),
        "object" => Some(InspectorTab::Object),
        "patch" => Some(InspectorTab::Patch),
        "causes" | "cause_tracer" => Some(InspectorTab::CauseTracer),
        "how_far" => Some(InspectorTab::HowFarReport),
        _ => None,
    });

    // Interactive Desktop GUI: World Setup Screen by default unless --scenario or --load-save is passed!
    let initial_app = if let Some(save_path) = &args.load_save {
        let mut sim = SaveFile::load_from_path_with_ctx(save_path, &ctx)?.sim;
        sim.set_op_context(ctx.clone());
        SocietyApp::new_running(sim, ctx.clone(), args.screenshot_and_exit.clone(), init_tab, args.zoom)
    } else if let Some(scen_path) = &args.scenario {
        let src = std::fs::read_to_string(scen_path)?;
        let mut sim = Simulation::new(ScenarioConfig::from_toml(&src)?)?;
        sim.set_op_context(ctx.clone());
        SocietyApp::new_running(sim, ctx.clone(), args.screenshot_and_exit.clone(), init_tab, args.zoom)
    } else {
        let seed = SeedSpec::Fixed(args.seed.unwrap_or(42));
        let cfg = if let Some(slug) = args.preset.as_deref() {
            ScenarioPreset::parse_slug(slug)
                .ok_or_else(|| format!("unknown preset '{slug}'"))?
                .build(seed)
        } else {
            ScenarioPreset::DefaultTemperate12.build(seed)
        };
        SocietyApp::new_setup(SetupDraft::from_config(cfg), ctx.clone(), args.screenshot_and_exit.clone())
    };

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1360.0, 860.0])
            .with_title("Society — Emergent World & Civilization Simulator"),
        ..Default::default()
    };
    let run_res = eframe::run_native(
        "Society",
        options,
        Box::new(move |_cc| Ok(Box::new(initial_app))),
    );
    match run_res {
        Ok(()) => {
            record_op_completed(
                &ctx,
                "viewer",
                t0.elapsed().as_millis() as u64,
                json!({ "mode": mode }),
            );
            Ok(())
        }
        Err(e) => {
            record_op_failed(
                &ctx,
                "viewer",
                t0.elapsed().as_millis() as u64,
                "eframe",
                "gui_error",
                &e.to_string(),
                json!({ "mode": mode }),
            );
            Err(Box::new(e))
        }
    }
}
