mod air_view;
mod controller;
mod fauna_gen;
mod flora_sprites;
mod render;
mod schematics;
mod setup;
mod sprites;

use clap::Parser;
use controller::{ObserverCommand, SimController};
use eframe::egui;
use render::{Camera2D, OverlayMode, RenderHighlights, ZoomTier, render_offscreen_png, render_viewport_rgb};
use serde_json::json;
use setup::{SetupAction, SetupDraft};
use soc_core::observability::{
    EventLevel, OpContext, events, record_event, record_op_completed, record_op_failed, record_op_started,
};
use soc_core::{AgentId, AssemblyId, RunMode, SandboxKitItem, ScenarioConfig, ScenarioPreset, SeedSpec, WorldPos};
use soc_matter::MaterialTable;
use soc_mind::formant_phonetic_label;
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
    /// Launch directly into the running 2D simulation canvas (bypassing the World Setup Screen).
    #[arg(long, default_value_t = false)]
    start_running: bool,
    /// When combined with `--start-running`, advance this many simulated days before opening the window.
    #[arg(long, default_value_t = 0.0)]
    warmup_days: f64,
    /// Launch directly in Non-Canonical Physics Sandbox mode.
    #[arg(long, default_value_t = false)]
    sandbox: bool,
    /// Render an offscreen reference PNG after running `--offscreen-days` and exit.
    #[arg(long)]
    render_offscreen: Option<PathBuf>,
    /// Render the World Setup Screen's procedural 2D preview map to PNG and exit.
    #[arg(long)]
    render_setup_preview: Option<PathBuf>,
    /// Export crisp nearest-neighbor Method B sprite & 5-animal generator showcase PNG plates to a directory and exit.
    #[arg(long)]
    export_method_b_plates: Option<PathBuf>,
    /// Launch the live GUI window, capture an exact framebuffer screenshot after rendering, save to PNG, and close.
    #[arg(long)]
    screenshot_and_exit: Option<PathBuf>,
    /// Initial inspector tab when launching directly into a running simulation: how_far, person, air, object, patch, causes.
    #[arg(long)]
    tab: Option<String>,
    /// Initial semantic zoom tier (`1` Regional, `2` Settlement Cutaway, `3` Close-Up Articulated).
    #[arg(long)]
    zoom_tier: Option<u8>,
    /// Initial explicit camera scale in `px/patch` (`4.0..=180.0`).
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
    Air,
    Object,
    Patch,
    CauseTracer,
    HowFarReport,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RenderKey {
    tick: u64,
    rw: u32,
    rh: u32,
    cx10: i32,
    cy10: i32,
    px10: i32,
    overlay: u8,
    layer: i8,
    sel_agent: Option<u64>,
    sel_asm: Option<u64>,
    sel_patch: (u16, u16),
}

/// Active running simulation view (decoupled from World Setup lifecycle).
struct RunningView {
    controller: SimController,
    sim: Arc<Simulation>,
    paused: bool,
    steps_per_frame: usize,
    max_speed: bool,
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
    camera: Camera2D,
    viewport_tex: Option<egui::TextureHandle>,
    air_view: air_view::AirView,
    last_render_key: Option<RenderKey>,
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
        let first_agent = initial_frame.sim.humans.iter().find(|h| h.alive).map(|h| h.id);
        // Prefer an interesting assembly (marked, multi-part, or sharp) for initial inspection!
        let first_asm = initial_frame
            .sim
            .assemblies
            .iter()
            .max_by_key(|a| {
                (a.surface_marks.is_some() as u32) * 100
                    + (a.parts.len() as u32) * 20
                    + u32::from(a.cavity.is_some_and(|c| c.can_shelter_person())) * 50
            })
            .map(|a| a.instance_id);
        let center_patch = if let Some(h) = initial_frame.sim.humans.iter().find(|h| h.alive) {
            let ps = initial_frame.sim.region.patch_size_m;
            let n = initial_frame.sim.region.size;
            (
                ((h.pos.x_m / ps) as u16).min(n - 1),
                ((h.pos.y_m / ps) as u16).min(n - 1),
            )
        } else {
            let c = initial_frame.sim.region.size / 2;
            (c, c)
        };
        let camera = Camera2D::centered_on_living(&initial_frame.sim, 10.5);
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
            max_speed: false,
            overlay: OverlayMode::Terrain,
            layer: 0,
            show_dev_names: false,
            auto_pause_firsts: true,
            auto_pause_stall: true,
            auto_pause_extinction: true,
            selected_agent: first_agent,
            selected_assembly: first_asm,
            selected_patch: center_patch,
            tab: InspectorTab::HowFarReport,
            camera,
            viewport_tex: None,
            air_view: air_view::AirView::default(),
            last_render_key: None,
            save_path_input: "save_checkpoint.bin".into(),
            fork_curiosity_scale: 1.25,
            sandbox_mat_id: 61,
            sandbox_mass_kg: 1.5,
            sandbox_temp_k: 295.0,
            sandbox_heat_j: 50_000.0,
            status_msg,
        }
    }

    fn set_zoom_tier(&mut self, tier: u8) {
        let px = match tier {
            1 => {
                self.camera = Camera2D::centered_on_world(&self.sim, 9.5);
                return;
            }
            2 => 36.0,
            _ => 96.0,
        };
        if let Some(aid) = self.selected_agent
            && let Some(h) = self.sim.humans.iter().find(|h| h.id == aid && h.alive)
        {
            self.camera = Camera2D {
                center_x_m: h.pos.x_m,
                center_y_m: h.pos.y_m,
                px_per_patch: px,
            };
        } else {
            self.camera = Camera2D::centered_on_living(&self.sim, px);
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
                let speed_slider = egui::Slider::new(&mut self.steps_per_frame, 1..=60).text("Speed");
                if ui.add_enabled(!self.max_speed, speed_slider).changed() {
                    self.controller.send(ObserverCommand::SetSpeed(self.steps_per_frame));
                }
                if ui.checkbox(&mut self.max_speed, "Max").changed() {
                    self.controller.send(ObserverCommand::SetMaxSpeed(self.max_speed));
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
        egui::SidePanel::right("inspector").min_width(340.0).show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut self.tab, InspectorTab::HowFarReport, "How Far");
                ui.selectable_value(&mut self.tab, InspectorTab::Person, "Person");
                ui.selectable_value(&mut self.tab, InspectorTab::Air, "Air");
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
                    ui.heading("Person Anatomy & Mind");
                    if let Some(aid) = self.selected_agent
                        && let Some(h) = self.sim.humans.iter().find(|h| h.id == aid)
                    {
                        schematics::draw_person_schematic(ui, &self.sim, h);
                    } else {
                        ui.label("Click any human on the 2D map to inspect their 8-compartment anatomy and CPC mind.");
                    }
                }
                InspectorTab::Air => self.air_view.show(ui, &self.sim, self.selected_agent),
                InspectorTab::Object => {
                    ui.heading("Object Exploded Blueprint");
                    if let Some(oid) = self.selected_assembly
                        && let Some(a) = self.sim.assemblies.iter().find(|a| a.instance_id == oid)
                    {
                        schematics::draw_object_schematic(ui, a, table, self.show_dev_names);
                    } else {
                        ui.label("Click any object or shelter on the 2D map to inspect its exploded 2D schematic.");
                    }
                }
                InspectorTab::Patch => {
                    let (gx, gy) = self.selected_patch;
                    ui.heading("Patch 6-Strata Cross-Section");
                    schematics::draw_patch_cross_section(ui, &self.sim, gx, gy, table, self.show_dev_names);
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
            ui.heading("Semantic 2D Zoom");
            ui.add(
                egui::Slider::new(&mut self.camera.px_per_patch, 4.0..=160.0)
                    .logarithmic(true)
                    .text("px/patch"),
            );
            ui.horizontal_wrapped(|ui| {
                if ui.small_button("Tier 1 Map").clicked() {
                    self.set_zoom_tier(1);
                }
                if ui.small_button("Tier 2 Cutaway").clicked() {
                    self.set_zoom_tier(2);
                }
                if ui.small_button("Tier 3 Humans").clicked() {
                    self.set_zoom_tier(3);
                }
            });
            ui.label(
                egui::RichText::new(self.camera.zoom_tier().label())
                    .size(11.0)
                    .color(egui::Color32::from_rgb(138, 214, 248)),
            );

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

        // Center Strictly-2D Multi-Scale Semantic Zoom Canvas
        egui::CentralPanel::default().show(ctx, |ui| {
            let avail = ui.available_size();
            let (rect, response) = ui.allocate_exact_size(avail, egui::Sense::click_and_drag());
            let patch_m = self.sim.region.patch_size_m;
            let world_span = f64::from(self.sim.region.size) * patch_m;

            // Drag panning in world meters
            if response.dragged() {
                let delta = response.drag_delta();
                let px_per_m = self.camera.px_per_m(patch_m);
                self.camera.center_x_m = (self.camera.center_x_m - f64::from(delta.x) / px_per_m).clamp(0.0, world_span);
                self.camera.center_y_m = (self.camera.center_y_m - f64::from(delta.y) / px_per_m).clamp(0.0, world_span);
            }

            // Smooth mouse-wheel semantic zoom across all 3 tiers!
            if response.hovered() {
                let scroll_y = ctx.input(|i| i.smooth_scroll_delta.y);
                if scroll_y.abs() > 0.1 {
                    let factor = (1.0 + scroll_y * 0.0025).clamp(0.75, 1.35);
                    self.camera.px_per_patch = (self.camera.px_per_patch * factor).clamp(4.0, 180.0);
                }
            }

            // Software-rasterize the deterministic multi-scale 2D viewport into a cached GPU texture
            let rw = (rect.width().round() as u32).clamp(64, 1280);
            let rh = (rect.height().round() as u32).clamp(64, 960);
            let render_key = RenderKey {
                tick: self.sim.time.tick,
                rw,
                rh,
                cx10: (self.camera.center_x_m * 10.0).round() as i32,
                cy10: (self.camera.center_y_m * 10.0).round() as i32,
                px10: (self.camera.px_per_patch * 10.0).round() as i32,
                overlay: self.overlay as u8,
                layer: self.layer,
                sel_agent: self.selected_agent.map(AgentId::raw),
                sel_asm: self.selected_assembly.map(AssemblyId::raw),
                sel_patch: self.selected_patch,
            };
            if self.viewport_tex.is_none() || self.last_render_key != Some(render_key) {
                let highlights = RenderHighlights {
                    selected_agent: self.selected_agent,
                    selected_assembly: self.selected_assembly,
                    selected_patch: Some(self.selected_patch),
                };
                let rgb = render_viewport_rgb(&self.sim, self.camera, self.overlay, self.layer, rw, rh, highlights);
                let color_img = egui::ColorImage::from_rgb([rw as usize, rh as usize], rgb.as_raw());
                match &mut self.viewport_tex {
                    Some(tex) => tex.set(color_img, egui::TextureOptions::LINEAR),
                    None => {
                        self.viewport_tex = Some(ctx.load_texture(
                            "society_2d_canvas",
                            color_img,
                            egui::TextureOptions::LINEAR,
                        ));
                    }
                }
                self.last_render_key = Some(render_key);
            }

            let painter = ui.painter_at(rect);
            if let Some(tex) = &self.viewport_tex {
                painter.image(
                    tex.id(),
                    rect,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    egui::Color32::WHITE,
                );
            }

            // Crisp vector HUD overlay: IPA-like CPC phonetic tokens above active acoustic rings!
            let tier = self.camera.zoom_tier();
            if tier != ZoomTier::RegionalCartographic {
                let sx_scale = rect.width() / (rw as f32);
                let sy_scale = rect.height() / (rh as f32);
                for h in &self.sim.humans {
                    if !h.alive {
                        continue;
                    }
                    if let Some((u, emitted_s)) = h.mind.last_emitted_acoustic {
                        let age = self.sim.time.elapsed_s - emitted_s;
                        if (0.0..=3600.0).contains(&age) {
                            let (px, py) = self.camera.world_to_px(h.pos.x_m, h.pos.y_m, patch_m, rw, rh);
                            if px > 12.0 && py > 18.0 && px < (rw as f32) - 12.0 && py < (rh as f32) - 12.0 {
                                let screen_p = egui::pos2(rect.left() + px * sx_scale, rect.top() + py * sy_scale - 22.0);
                                let tok = format!("/{}/", formant_phonetic_label(u[0], [u[1], u[2], u[3], u[4]]));
                                let pill = egui::Rect::from_center_size(screen_p, egui::vec2(56.0, 15.0));
                                painter.rect_filled(pill, 4.0, egui::Color32::from_rgba_unmultiplied(18, 30, 44, 210));
                                painter.rect_stroke(pill, 4.0, egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(112, 224, 255)), egui::StrokeKind::Inside);
                                painter.text(
                                    screen_p,
                                    egui::Align2::CENTER_CENTER,
                                    tok,
                                    egui::FontId::monospace(10.0),
                                    egui::Color32::from_rgb(200, 244, 255),
                                );
                            }
                        }
                    }
                }
            }

            // Top-left Semantic Zoom Tier & Scale Bar HUD badge
            let badge_rect = egui::Rect::from_min_size(rect.min + egui::vec2(10.0, 10.0), egui::vec2(268.0, 24.0));
            painter.rect_filled(badge_rect, 4.0, egui::Color32::from_rgba_unmultiplied(16, 20, 28, 215));
            painter.rect_stroke(badge_rect, 4.0, egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(76, 98, 128)), egui::StrokeKind::Inside);
            painter.text(
                badge_rect.left_center() + egui::vec2(8.0, 0.0),
                egui::Align2::LEFT_CENTER,
                format!("{} ({:.0} px/patch)", tier.label(), self.camera.px_per_patch),
                egui::FontId::monospace(10.5),
                egui::Color32::from_rgb(220, 236, 252),
            );

            // Click hit-testing in world meters for patch / nearest human / nearest object
            if response.clicked()
                && let Some(click) = response.interact_pointer_pos()
            {
                let rel_x = ((click.x - rect.left()) / rect.width().max(1.0)) * (rw as f32);
                let rel_y = ((click.y - rect.top()) / rect.height().max(1.0)) * (rh as f32);
                let (click_xm, click_ym) = self.camera.px_to_world(rel_x, rel_y, patch_m, rw, rh);
                let n = i32::from(self.sim.region.size);
                let gx = ((click_xm / patch_m).floor() as i32).clamp(0, n - 1) as u16;
                let gy = ((click_ym / patch_m).floor() as i32).clamp(0, n - 1) as u16;
                self.selected_patch = (gx, gy);
                let click_pos = WorldPos::new(click_xm, click_ym, 0);
                let pick_rad_m = (28.0 / self.camera.px_per_m(patch_m)).clamp(3.0, 40.0);
                if let Some(h) = self
                    .sim
                    .humans
                    .iter()
                    .filter(|h| h.alive)
                    .min_by(|a, b| a.pos.distance_2d_m(click_pos).total_cmp(&b.pos.distance_2d_m(click_pos)))
                    && h.pos.distance_2d_m(click_pos) < pick_rad_m
                {
                    self.selected_agent = Some(h.id);
                    self.tab = InspectorTab::Person;
                } else if let Some(a) = self
                    .sim
                    .assemblies
                    .iter()
                    .min_by(|a, b| a.pos.distance_2d_m(click_pos).total_cmp(&b.pos.distance_2d_m(click_pos)))
                    && a.pos.distance_2d_m(click_pos) < pick_rad_m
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
        zoom_tier: Option<u8>,
        zoom: Option<f32>,
    ) -> Self {
        let mut view = RunningView::new(sim, None);
        if let Some(t) = tab {
            view.tab = t;
        }
        if let Some(tier) = zoom_tier {
            view.set_zoom_tier(tier);
        }
        if let Some(z) = zoom {
            view.camera.px_per_patch = z.clamp(4.0, 180.0);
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

    // Export Method B showcase PNG plates (32 humanbox fauna + verbatim people + 5 generated animals)
    if let Some(plates_dir) = args.export_method_b_plates {
        sprites::export_method_b_deck_plates(&plates_dir)?;
        println!("Exported Method B showcase plates to {}", plates_dir.display());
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
        "air" => Some(InspectorTab::Air),
        "object" => Some(InspectorTab::Object),
        "patch" => Some(InspectorTab::Patch),
        "causes" | "cause_tracer" => Some(InspectorTab::CauseTracer),
        "how_far" => Some(InspectorTab::HowFarReport),
        _ => None,
    });

    // Interactive Desktop GUI: World Setup Screen by default unless --scenario, --load-save, or --start-running is passed!
    let initial_app = if let Some(save_path) = &args.load_save {
        let mut sim = SaveFile::load_from_path_with_ctx(save_path, &ctx)?.sim;
        sim.set_op_context(ctx.clone());
        SocietyApp::new_running(sim, ctx.clone(), args.screenshot_and_exit.clone(), init_tab, args.zoom_tier, args.zoom)
    } else if let Some(scen_path) = &args.scenario {
        let src = std::fs::read_to_string(scen_path)?;
        let mut sim = Simulation::new(ScenarioConfig::from_toml(&src)?)?;
        sim.set_op_context(ctx.clone());
        if args.warmup_days > 0.0 {
            let _ = sim.run_for_days(args.warmup_days, false);
        }
        SocietyApp::new_running(sim, ctx.clone(), args.screenshot_and_exit.clone(), init_tab, args.zoom_tier, args.zoom)
    } else if args.start_running {
        let seed = SeedSpec::Fixed(args.seed.unwrap_or(42));
        let mut cfg = if let Some(slug) = args.preset.as_deref() {
            ScenarioPreset::parse_slug(slug)
                .ok_or_else(|| format!("unknown preset '{slug}'"))?
                .build(seed)
        } else {
            ScenarioPreset::DefaultTemperate12.build(seed)
        };
        if args.sandbox {
            cfg.run_mode = RunMode::PhysicsSandbox;
        }
        let mut sim = Simulation::new(cfg)?;
        sim.set_op_context(ctx.clone());
        if args.warmup_days > 0.0 {
            let _ = sim.run_for_days(args.warmup_days, false);
        }
        SocietyApp::new_running(sim, ctx.clone(), args.screenshot_and_exit.clone(), init_tab, args.zoom_tier, args.zoom)
    } else {
        let seed = SeedSpec::Fixed(args.seed.unwrap_or(42));
        let mut cfg = if let Some(slug) = args.preset.as_deref() {
            ScenarioPreset::parse_slug(slug)
                .ok_or_else(|| format!("unknown preset '{slug}'"))?
                .build(seed)
        } else {
            ScenarioPreset::DefaultTemperate12.build(seed)
        };
        if args.sandbox {
            cfg.run_mode = RunMode::PhysicsSandbox;
        }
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
