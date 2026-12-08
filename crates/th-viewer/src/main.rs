mod controller;
mod render;

use clap::Parser;
use controller::{ObserverCommand, SimController};
use eframe::egui;
use render::{OverlayMode, patch_rgb, render_offscreen_png};
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use th_core::observability::{
    EventLevel, OpContext, events, record_event, record_op_completed, record_op_failed,
    record_op_started,
};
use th_core::{AgentId, AssemblyId, ScenarioConfig};
use th_materials::MaterialTable;
use th_objects::describe_assembly;
use th_sim::{SaveFile, Simulation};

#[derive(Parser)]
#[command(name = "twelve-humans-viewer", about = "Detailed 2D observer viewer for Twelve Humans")]
struct Args {
    #[arg(long, default_value_t = 1)]
    seed: u64,
    #[arg(long)]
    scenario: Option<PathBuf>,
    #[arg(long)]
    load_save: Option<PathBuf>,
    /// Render an offscreen reference PNG after running `--offscreen-days` and exit (PRD 11.1).
    #[arg(long)]
    render_offscreen: Option<PathBuf>,
    #[arg(long, default_value_t = 10.0)]
    offscreen_days: f64,
    /// Overlay for offscreen render: terrain, temperature, moisture, smoke, light, fertility, condition, sickness, knowledge.
    #[arg(long, default_value = "terrain")]
    overlay: String,
    /// Vertical layer for offscreen render (-2..=2).
    #[arg(long, default_value_t = 0, allow_hyphen_values = true)]
    layer: i8,
    /// Optional operation ID to correlate events (defaults to TH_OP_ID or a fresh ID).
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

/// Strictly decoupled UI state: reads immutable `Arc<Simulation>` snapshots only (PRD 8.1).
struct ViewerApp {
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
    status_msg: String,
}

impl ViewerApp {
    fn new(initial_sim: Simulation) -> Self {
        let (controller, initial_frame) = SimController::spawn(initial_sim);
        let first_agent = initial_frame.sim.humans.first().map(|h| h.id);
        let first_asm = initial_frame.sim.assemblies.first().map(|a| a.instance_id);
        let center = initial_frame.sim.region.size / 2;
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
            status_msg: initial_frame.status_msg,
        }
    }

    fn sync_auto_pause(&self) {
        self.controller.send(ObserverCommand::SetAutoPause {
            firsts: self.auto_pause_firsts,
            stall: self.auto_pause_stall,
            extinction: self.auto_pause_extinction,
        });
    }
}

impl eframe::App for ViewerApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if let Some(frame) = self.controller.poll_latest() {
            self.sim = frame.sim;
            self.paused = frame.paused;
            self.status_msg = frame.status_msg;
        }
        if !self.paused {
            ctx.request_repaint();
        }

        let table = MaterialTable::builtin().expect("builtin table");

        // Top controls bar (PRD 8.4: pause, step, jump, speed, save, load, fork, auto-pause)
        egui::TopBottomPanel::top("controls").show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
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
                    "Day {:.1} (Yr {:.2}) | Tick {} | Living: {} | Births: {} | Max T: {:.0} K | Min Edge: {:.2} um | Max V: {:.1} V",
                    self.sim.time.total_days(),
                    self.sim.time.total_years(),
                    self.sim.time.tick,
                    self.sim.living_count(),
                    self.sim.births_cum,
                    self.sim.capabilities.max_controlled_temp_k,
                    self.sim.capabilities.min_edge_radius_um,
                    self.sim.capabilities.max_controlled_voltage_v,
                ));
            });
        });

        // Right inspector panel (PRD 8.3: all 5 tools)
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
                    ui.label(format!("Living: {} | Births: {}", self.sim.living_count(), self.sim.births_cum));
                    ui.label(format!("Deaths [S/D/T/I/W/H/A]: {:?}", self.sim.deaths_by_cause));
                    ui.separator();
                    ui.label(format!("Max Controlled Temp: {:.1} K", c.max_controlled_temp_k));
                    ui.label(format!("Sharpest Made Edge: {:.2} um", c.min_edge_radius_um));
                    ui.label(format!("Max Non-Muscle Power: {:.1} W", c.max_mechanical_power_w));
                    ui.label(format!("Max Voltage / Current: {:.2} V / {:.2} A", c.max_controlled_voltage_v, c.max_controlled_current_a));
                    ui.label(format!("Peak Switching Freq: {:.0} Hz", c.max_switching_freq_hz));
                    ui.label(format!("Max Signal Range / Bitrate: {:.0} m / {:.0} bps", c.max_signal_range_m, c.max_channel_bitrate_bps));
                    ui.label(format!("Cultivated Harvests: {} | Tamed Births: {}", self.sim.ecology.cultivated_harvests, self.sim.ecology.tamed_births));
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
                        ui.label(format!("Agent #{} ({:?}) | Gen {} | Age {:.1} yr | Alive: {}", h.id.raw(), h.sex, h.generation, h.age_days / 365.0, h.alive));
                        ui.label(format!("Energy: {:.0} kcal | Water: {:.2} L | Body T: {:.2} K", h.energy_kcal, h.water_liters, h.body_temp_k));
                        ui.label(format!("Health: {:.2} | Injury: {:.2} | Illness: {:.2} | Surplus: {:.2}", h.health_0_1, h.injury_0_1, h.illness_load_0_1, h.drives.survival_surplus));
                        ui.label(format!("Strategy: {:?} | Last Action: {:?}", h.mind.last_strategy, h.mind.last_action));
                        ui.label(format!("Learned Rules: {} / 256 | Lexicon: {} words ({} shared)", h.mind.rule_bank.active_count(), h.mind.lexicon.entries.len(), h.mind.lexicon.shared_word_count()));
                        ui.separator();
                        ui.label("Sensory Precision (6 bare + 4 hidden):");
                        ui.label(format!("{:.2?}", h.mind.senses.precision));
                        ui.separator();
                        ui.label("Known Words (villager speech):");
                        for w in h.mind.lexicon.entries.iter().take(12) {
                            ui.label(format!("  \"{}\" (agree {:.2}, uses {})", w.phonetic_str(), w.shared_agreement, w.usage_count));
                        }
                    }
                }
                InspectorTab::Object => {
                    ui.heading("Object Inspector");
                    if let Some(oid) = self.selected_assembly
                        && let Some(a) = self.sim.assemblies.iter().find(|a| a.instance_id == oid)
                    {
                        ui.label(format!("Assembly #{} — {}", a.instance_id.raw(), describe_assembly(a, table)));
                        ui.label(format!("Parts: {} | Joints: {} | Mass: {:.3} kg | Marks: {}", a.parts.len(), a.joints.len(), a.total_mass_kg(), a.marks.len()));
                        if let Some(p) = a.primary_part() {
                            if self.show_dev_names {
                                ui.label(format!("[DEV] Primary material: {}", table.get(p.mix.primary_id()).dev_name));
                            }
                            ui.label(format!("Edge: {:.2} um | Temp: {:.1} K | Moisture: {:.2} | Microbes: {:.2} | Chem: {:.2}", p.geom.edge_radius_um, p.temp_k, p.moisture, p.microbe_load, p.chem_change));
                        }
                        if let Some(enc) = &a.enclosure {
                            ui.label(format!("Enclosure: vol {:.2} m3, R={:.2}, shield={:.2}", enc.interior_vol_m3, enc.insulation_r, enc.rain_shield_0_1));
                        }
                        if let Some(cache) = &a.cache {
                            ui.label(format!("Behavior Cache: {} ({:?})", cache.functional_tag, cache.status));
                        }
                    }
                }
                InspectorTab::Patch => {
                    let (gx, gy) = self.selected_patch;
                    let p = &self.sim.region.patches[self.sim.region.patch_index(gx, gy)];
                    ui.heading(format!("Patch ({gx}, {gy})"));
                    ui.label(format!("Elevation: {:.1} m | Temp: {:.1} K | Pressure: {:.0} Pa", p.ground.elevation_m, p.air.temp_k, p.air.pressure_pa));
                    ui.label(format!("Humidity: {:.2} | Rain: {:.1} mm/h | Snow: {:.1} mm/h | Smoke: {:.2} kg", p.air.humidity_0_1, p.air.rain_mm_hr, p.air.snow_mm_hr, p.air.smoke_kg));
                    ui.label(format!("Soil Moisture: {:.2} | Fertility: {:.2} | Water: {:.0} kg (foul {:.2})", p.ground.soil_moisture_0_1, p.ground.soil_fertility_0_1, p.ground.total_water_kg(), p.ground.water_foulness_0_1));
                    ui.label(format!("Fire: {:.0} K (fuel {:.2} kg) | Airflow: {:.2} m/s | Enclosure R: {:.2}", p.active_fire_temp_k, p.active_fire_fuel_kg, p.forced_airflow_m_s, p.enclosure_insulation_r));
                    if self.show_dev_names {
                        ui.label(format!("[DEV] Surface: {} | Subsoil: {} | Deep Ore: {}", table.get(p.ground.surface_mat_id).dev_name, table.get(p.ground.subsoil_mat_id).dev_name, table.get(p.ground.deep_ore_mat_id).dev_name));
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

        // Left overlay & layer selector
        egui::SidePanel::left("overlays").min_width(180.0).show(ctx, |ui| {
            ui.heading("Overlays");
            for mode in OverlayMode::ALL {
                ui.selectable_value(&mut self.overlay, mode, mode.label());
            }
            ui.separator();
            ui.heading("Vertical Layer");
            for (l, name) in [(-2, "-2 Deep Ore"), (-1, "-1 Subsoil"), (0, "0 Surface"), (1, "+1 Interior/Air"), (2, "+2 Canopy/Roof")] {
                ui.selectable_value(&mut self.layer, l, name);
            }
            ui.separator();
            ui.add(egui::Slider::new(&mut self.zoom, 0.5..=4.0).text("Zoom"));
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
                let col = if asm.enclosure.is_some() {
                    egui::Color32::from_rgb(235, 195, 110)
                } else {
                    egui::Color32::from_rgb(200, 200, 210)
                };
                painter.circle_filled(p, (base_cell * 0.28).max(2.5), col);
            }

            // Draw living humans
            for h in &self.sim.humans {
                if !h.alive {
                    continue;
                }
                let p = to_screen(h.pos.x_m, h.pos.y_m);
                let col = if self.selected_agent == Some(h.id) {
                    egui::Color32::from_rgb(255, 90, 90)
                } else {
                    egui::Color32::from_rgb(255, 242, 95)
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
                let click_pos = th_core::WorldPos::new(click_xm, click_ym, 0);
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
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let t0 = Instant::now();
    let ctx = args
        .op_id
        .clone()
        .or_else(|| std::env::var("TH_OP_ID").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(|id| OpContext::with_op_id("th-viewer", id))
        .unwrap_or_else(|| OpContext::new("th-viewer"));
    let mode = if args.render_offscreen.is_some() {
        "offscreen"
    } else {
        "interactive"
    };
    record_op_started(
        &ctx,
        "viewer",
        json!({
            "mode": mode,
            "seed": args.seed,
            "scenario": args.scenario.as_ref().map(|p| p.display().to_string()),
            "load_save": args.load_save.as_ref().map(|p| p.display().to_string()),
            "offscreen_days": args.offscreen_days,
            "overlay": args.overlay,
            "layer": args.layer,
        }),
    );

    let sim_res: Result<Simulation, Box<dyn std::error::Error>> = (|| {
        if let Some(save_path) = &args.load_save {
            Ok(SaveFile::load_from_path_with_ctx(save_path, &ctx)?.sim)
        } else if let Some(scen_path) = &args.scenario {
            let src = std::fs::read_to_string(scen_path)?;
            Ok(Simulation::new(ScenarioConfig::from_toml(&src)?)?)
        } else {
            let cfg = ScenarioConfig {
                seed: th_core::SeedSpec::Fixed(args.seed),
                ..Default::default()
            };
            Ok(Simulation::new(cfg)?)
        }
    })();

    let mut sim = match sim_res {
        Ok(s) => s,
        Err(e) => {
            record_op_failed(
                &ctx,
                "viewer",
                t0.elapsed().as_millis() as u64,
                "viewer_init",
                "init_error",
                &e.to_string(),
                json!({ "mode": mode }),
            );
            return Err(e);
        }
    };
    sim.set_op_context(ctx.clone());

    if let Some(png_path) = args.render_offscreen {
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
        if let Err(e) = img.save(&png_path) {
            record_op_failed(
                &ctx,
                "viewer",
                t0.elapsed().as_millis() as u64,
                "filesystem",
                "png_save_error",
                &e.to_string(),
                json!({ "path": png_path.display().to_string() }),
            );
            return Err(Box::new(e));
        }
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

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1360.0, 860.0])
            .with_title("Twelve Humans — Deep Simulator Observer"),
        ..Default::default()
    };
    let run_res = eframe::run_native(
        "Twelve Humans",
        options,
        Box::new(move |_cc| Ok(Box::new(ViewerApp::new(sim)))),
    );
    match run_res {
        Ok(()) => {
            record_op_completed(
                &ctx,
                "viewer",
                t0.elapsed().as_millis() as u64,
                json!({ "mode": "interactive" }),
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
                json!({ "mode": "interactive" }),
            );
            Err(Box::new(e))
        }
    }
}
