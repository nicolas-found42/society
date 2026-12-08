//! Interactive World Setup Screen (`AppState::WorldSetup`) and `< 30 ms` procedural 2D preview.

use eframe::egui;
use soc_core::{
    AgeProfile, ClimatePreset, DropZoneSpec, FoundingBandConfig, RunMode, SandboxKitItem, ScenarioConfig,
    ScenarioPreset, SeedSpec, SexDistribution, StartKit,
};
use soc_sim::{SaveFile, Simulation};
use soc_world::WorldPreviewData;
use std::path::PathBuf;
use std::time::Instant;

/// Distinct high-contrast colors for founding band drop pins on the preview map.
pub const BAND_PIN_COLORS: [[u8; 3]; 8] = [
    [255, 224, 66],  // amber gold
    [255, 96, 96],   // coral red
    [82, 226, 255],  // cyan
    [166, 245, 94],  // lime
    [232, 134, 255], // orchid
    [255, 158, 72],  // tangerine
    [118, 240, 194], // mint
    [245, 245, 250], // ivory
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupTab {
    Bands,
    Planet,
    Ecology,
    SavesAndToml,
}

/// Outcome returned by the World Setup Screen when the user starts or loads a simulation.
pub enum SetupAction {
    StartSimulation(Box<Simulation>),
    LoadSave(Box<Simulation>, String),
}

/// Editable draft backing the interactive World Setup Screen.
pub struct SetupDraft {
    pub config: ScenarioConfig,
    pub seed_input: String,
    pub preview_seed: u64,
    pub selected_band: usize,
    pub tab: SetupTab,
    pub preview: WorldPreviewData,
    pub preview_gen_ms: f64,
    pub region_texture: Option<egui::TextureHandle>,
    pub planet_texture: Option<egui::TextureHandle>,
    pub dirty_preview: bool,
    pub dirty_textures: bool,
    pub save_path_input: String,
    pub toml_path_input: String,
    pub discovered_saves: Vec<PathBuf>,
    pub discovered_scenarios: Vec<PathBuf>,
    pub status_msg: String,
    pub validation_err: Option<String>,
}

impl Default for SetupDraft {
    fn default() -> Self {
        Self::from_config(ScenarioPreset::DefaultTemperate12.build(SeedSpec::Fixed(42)))
    }
}

impl SetupDraft {
    pub fn from_config(config: ScenarioConfig) -> Self {
        let preview_seed = config.seed.fixed().unwrap_or(42);
        let seed_input = match config.seed {
            SeedSpec::Fixed(v) => v.to_string(),
            SeedSpec::Random => "random".to_string(),
        };
        let t0 = Instant::now();
        let preview = WorldPreviewData::generate(&config, preview_seed);
        let preview_gen_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let validation_err = config.validate().err().map(|e| e.to_string());
        let discovered_saves = discover_files_with_ext(".", "bin");
        let discovered_scenarios = discover_files_with_ext("scenarios", "toml");
        Self {
            config,
            seed_input,
            preview_seed,
            selected_band: 0,
            tab: SetupTab::Bands,
            preview,
            preview_gen_ms,
            region_texture: None,
            planet_texture: None,
            dirty_preview: false,
            dirty_textures: true,
            save_path_input: "save_checkpoint.bin".into(),
            toml_path_input: "scenarios/custom_world.toml".into(),
            discovered_saves,
            discovered_scenarios,
            status_msg: "Configure your world and click anywhere on the 2D preview map to place founding bands.".into(),
            validation_err,
        }
    }

    pub fn apply_preset(&mut self, preset: ScenarioPreset) {
        let seed = self.config.seed;
        self.config = preset.build(seed);
        self.selected_band = 0;
        self.mark_preview_dirty();
        self.status_msg = format!("Loaded preset: {}", preset.label());
    }

    pub fn mark_preview_dirty(&mut self) {
        self.dirty_preview = true;
        self.dirty_textures = true;
        self.validation_err = self.config.validate().err().map(|e| e.to_string());
    }

    pub fn refresh_preview_if_needed(&mut self) {
        if !self.dirty_preview {
            return;
        }
        let t0 = Instant::now();
        self.preview = WorldPreviewData::generate(&self.config, self.preview_seed);
        self.preview_gen_ms = t0.elapsed().as_secs_f64() * 1000.0;
        self.dirty_preview = false;
        self.dirty_textures = true;
        self.validation_err = self.config.validate().err().map(|e| e.to_string());
    }

    /// Place the selected founding band's drop pin at normalized `[0, 1]^2` map coordinates.
    pub fn set_band_drop_pin(&mut self, band_idx: usize, norm_x: f32, norm_y: f32) {
        if let Some(band) = self.config.bands.get_mut(band_idx) {
            band.drop_zone = DropZoneSpec::NormalizedCoord {
                x: norm_x.clamp(0.02, 0.98),
                y: norm_y.clamp(0.02, 0.98),
            };
            self.dirty_textures = true;
            self.validation_err = self.config.validate().err().map(|e| e.to_string());
        }
    }

    /// Build a live `Simulation` from the current draft (resolving random seeds cleanly).
    pub fn build_simulation(&self) -> Result<Simulation, String> {
        let mut cfg = self.config.clone();
        if cfg.seed == SeedSpec::Random {
            cfg.seed = SeedSpec::Fixed(self.preview_seed);
        }
        Simulation::new(cfg)
    }

    /// Render the current 2D preview map (with hillshading, contours, rivers, and optional pins)
    /// to an `image::RgbImage` for both live UI textures and deterministic offscreen verification.
    pub fn render_region_preview_image(&self, out_size: u32) -> image::RgbImage {
        render_region_preview_rgb(&self.preview, &self.config, self.selected_band, out_size, true)
    }

    pub fn render_region_preview_base_image(&self, out_size: u32) -> image::RgbImage {
        render_region_preview_rgb(&self.preview, &self.config, self.selected_band, out_size, false)
    }

    pub fn render_planet_preview_image(&self) -> image::RgbImage {
        render_planet_preview_rgb(&self.preview)
    }

    /// Render the complete interactive World Setup Screen UI.
    pub fn show(&mut self, ctx: &egui::Context) -> Option<SetupAction> {
        self.refresh_preview_if_needed();
        if self.dirty_textures {
            let reg_rgb = self.render_region_preview_base_image(320);
            let reg_img = egui::ColorImage::from_rgb(
                [reg_rgb.width() as usize, reg_rgb.height() as usize],
                reg_rgb.as_raw(),
            );
            self.region_texture = Some(ctx.load_texture(
                "setup_region_preview",
                reg_img,
                egui::TextureOptions::LINEAR,
            ));

            let pl_rgb = self.render_planet_preview_image();
            let pl_img = egui::ColorImage::from_rgb(
                [pl_rgb.width() as usize, pl_rgb.height() as usize],
                pl_rgb.as_raw(),
            );
            self.planet_texture = Some(ctx.load_texture(
                "setup_planet_preview",
                pl_img,
                egui::TextureOptions::LINEAR,
            ));
            self.dirty_textures = false;
        }

        let mut action: Option<SetupAction> = None;

        // Top Header & Launch Bar
        egui::TopBottomPanel::top("setup_header").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.heading(egui::RichText::new("SOCIETY — World Setup").strong().size(22.0));
                    ui.label(
                        egui::RichText::new(
                            "Configure founding bands (1–500+), planetary physics, and ecology before tick 0.",
                        )
                        .weak(),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let can_start = self.validation_err.is_none();
                    let start_btn = egui::Button::new(
                        egui::RichText::new("▶ Start Simulation")
                            .strong()
                            .size(16.0)
                            .color(egui::Color32::WHITE),
                    )
                    .fill(if can_start {
                        if self.config.run_mode.is_sandbox() {
                            egui::Color32::from_rgb(190, 96, 26)
                        } else {
                            egui::Color32::from_rgb(38, 128, 86)
                        }
                    } else {
                        egui::Color32::from_rgb(90, 90, 95)
                    })
                    .min_size(egui::vec2(175.0, 36.0));
                    if ui.add_enabled(can_start, start_btn).clicked() {
                        match self.build_simulation() {
                            Ok(sim) => action = Some(SetupAction::StartSimulation(Box::new(sim))),
                            Err(e) => self.status_msg = format!("Cannot start simulation: {e}"),
                        }
                    }

                    ui.add_space(10.0);
                    // Explicit Canonical vs Non-Canonical Sandbox toggle
                    let was_sandbox = self.config.run_mode.is_sandbox();
                    let mut mode_changed = false;
                    mode_changed |= ui
                        .selectable_value(
                            &mut self.config.run_mode,
                            RunMode::PhysicsSandbox,
                            egui::RichText::new("Physics Sandbox (Non-Canonical)").color(
                                if was_sandbox {
                                    egui::Color32::from_rgb(255, 195, 110)
                                } else {
                                    egui::Color32::LIGHT_GRAY
                                },
                            ),
                        )
                        .changed();
                    mode_changed |= ui
                        .selectable_value(
                            &mut self.config.run_mode,
                            RunMode::CanonicalObserver,
                            "Canonical Observer (Zero Intervention)",
                        )
                        .changed();
                    if mode_changed {
                        if !self.config.run_mode.is_sandbox() {
                            for b in &mut self.config.bands {
                                if matches!(b.start_kit, StartKit::CustomSandbox { .. }) {
                                    b.start_kit = StartKit::Nothing;
                                }
                            }
                        }
                        self.validation_err = self.config.validate().err().map(|e| e.to_string());
                    }
                });
            });
            ui.add_space(4.0);
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new("Presets:").strong());
                for preset in ScenarioPreset::ALL {
                    if ui.button(preset.label()).clicked() {
                        self.apply_preset(preset);
                    }
                }
            });
            ui.add_space(2.0);
        });

        // Bottom Status & Validation Bar
        egui::TopBottomPanel::bottom("setup_footer").show(ctx, |ui| {
            ui.horizontal(|ui| {
                if let Some(err) = &self.validation_err {
                    ui.colored_label(egui::Color32::from_rgb(255, 95, 95), format!("Validation Error: {err}"));
                } else {
                    ui.label(&self.status_msg);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(format!(
                        "Preview: {:.1} ms | Seed: {} | Grid: {}×{} ({:.0} m) | Founders: {} in {} band(s)",
                        self.preview_gen_ms,
                        self.preview_seed,
                        self.config.fine_grid_size,
                        self.config.fine_grid_size,
                        f64::from(self.config.fine_grid_size) * self.config.patch_size_m,
                        self.config.total_founders(),
                        self.config.bands.len(),
                    ));
                });
            });
        });

        // Left Configuration Panel
        egui::SidePanel::left("setup_controls")
            .min_width(450.0)
            .default_width(480.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.tab, SetupTab::Bands, "1. Founders & Bands");
                    ui.selectable_value(&mut self.tab, SetupTab::Planet, "2. Planet & Climate");
                    ui.selectable_value(&mut self.tab, SetupTab::Ecology, "3. Ecology & Hazards");
                    ui.selectable_value(&mut self.tab, SetupTab::SavesAndToml, "4. Saves & TOML");
                });
                ui.separator();
                egui::ScrollArea::vertical().show(ui, |ui| match self.tab {
                    SetupTab::Bands => self.show_bands_tab(ui),
                    SetupTab::Planet => self.show_planet_tab(ui),
                    SetupTab::Ecology => self.show_ecology_tab(ui),
                    SetupTab::SavesAndToml => {
                        if let Some(act) = self.show_saves_toml_tab(ui) {
                            action = Some(act);
                        }
                    }
                });
            });

        // Right/Center Live Interactive 2D Preview Panel
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    ui.heading("Live 2D Procedural World Preview");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.config.run_mode.is_sandbox() {
                            ui.colored_label(
                                egui::Color32::from_rgb(255, 185, 70),
                                "NON-CANONICAL SANDBOX MODE",
                            );
                        } else {
                            ui.colored_label(
                                egui::Color32::from_rgb(120, 220, 155),
                                "CANONICAL ZERO-INTERVENTION",
                            );
                        }
                    });
                });
                let band_label = self
                    .config
                    .bands
                    .get(self.selected_band)
                    .map(|b| b.name.as_str())
                    .unwrap_or("Band 1");
                ui.label(format!(
                    "Click anywhere on the regional map to place drop pin for [{}: {}].",
                    self.selected_band + 1,
                    band_label
                ));
                ui.add_space(4.0);

                // Coarse Planet Overview Strip
                if let Some(pl_tex) = &self.planet_texture {
                    let strip_w = (ui.available_width()).clamp(240.0, 560.0);
                    let strip_h = (strip_w * 0.28).clamp(70.0, 130.0);
                    ui.horizontal(|ui| {
                        ui.image(egui::load::SizedTexture::new(pl_tex.id(), egui::vec2(strip_w * 0.52, strip_h)));
                        ui.vertical(|ui| {
                            ui.label(egui::RichText::new("Coarse Planet (64×32)").strong());
                            ui.label(format!(
                                "g = {:.2} m/s² | P = {:.1} kPa | O₂ {:.1}% | CO₂ {:.3}%",
                                self.config.planet.gravity_m_s2,
                                self.config.planet.surface_pressure_pa / 1000.0,
                                self.config.planet.o2_mass_fraction * 100.0,
                                self.config.planet.co2_mass_fraction * 100.0,
                            ));
                            ui.label(format!(
                                "Solar: {:.0} W/m² | Tilt: {:.1}° | Day: {:.1} h | Year: {} d",
                                self.config.planet.solar_constant_w_m2,
                                self.config.planet.axial_tilt_deg,
                                self.config.planet.day_length_s / 3600.0,
                                self.config.planet.year_days,
                            ));
                            ui.label(format!(
                                "Climate: {} | Drop Day: {} | Flora {:.1}x | Predators {:.1}x",
                                self.config.climate.label(),
                                self.config.start_day_of_year,
                                self.config.ecology.flora_biomass_richness,
                                self.config.ecology.predator_density,
                            ));
                        });
                    });
                }

                ui.add_space(6.0);

                // Interactive FineRegion 2D Map
                let avail = ui.available_size();
                let side = avail.x.min(avail.y - 28.0).clamp(240.0, 560.0);
                let (rect, response) = ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::click());
                if let Some(tex) = &self.region_texture {
                    ui.painter().image(
                        tex.id(),
                        rect,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        egui::Color32::WHITE,
                    );
                }
                ui.painter().rect_stroke(
                    rect,
                    2.0_f32,
                    egui::Stroke::new(1.5_f32, egui::Color32::from_rgb(95, 110, 125)),
                    egui::StrokeKind::Outside,
                );

                // Draw crisp interactive pin labels over texture
                let auto_v = self.preview.auto_valley_norm;
                for (bi, band) in self.config.bands.iter().enumerate() {
                    let (nx, ny) = match band.drop_zone {
                        DropZoneSpec::AutoHabitableValley => auto_v,
                        DropZoneSpec::NormalizedCoord { x, y } => (x, y),
                    };
                    let p = egui::pos2(rect.min.x + nx * rect.width(), rect.min.y + ny * rect.height());
                    let rgb = BAND_PIN_COLORS[bi % BAND_PIN_COLORS.len()];
                    let c = egui::Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
                    let selected = bi == self.selected_band;
                    if selected {
                        ui.painter().circle_stroke(p, 12.0_f32, egui::Stroke::new(2.0_f32, egui::Color32::WHITE));
                    }
                    ui.painter().circle_filled(p, 8.5, egui::Color32::from_rgb(18, 22, 28));
                    ui.painter().circle_filled(p, 6.0, c);
                    let label = format!("#{} {} ({})", bi + 1, band.name, band.count);
                    let galley = ui.painter().layout_no_wrap(
                        label,
                        egui::FontId::proportional(11.5),
                        egui::Color32::WHITE,
                    );
                    let label_pos = p + egui::vec2(15.0, -galley.size().y * 0.5);
                    let bg_rect = egui::Rect::from_min_size(
                        label_pos - egui::vec2(4.0, 2.0),
                        galley.size() + egui::vec2(8.0, 4.0),
                    );
                    ui.painter().rect_filled(bg_rect, 3.0_f32, egui::Color32::from_rgba_unmultiplied(14, 18, 24, 210));
                    ui.painter().galley(label_pos, galley, egui::Color32::WHITE);
                }

                // Click-to-place drop pin
                if response.clicked()
                    && let Some(click) = response.interact_pointer_pos()
                {
                    let nx = ((click.x - rect.min.x) / rect.width()).clamp(0.02, 0.98);
                    let ny = ((click.y - rect.min.y) / rect.height()).clamp(0.02, 0.98);
                    self.set_band_drop_pin(self.selected_band, nx, ny);
                    self.status_msg = format!(
                        "Placed Band #{} drop pin at ({:.2}, {:.2}).",
                        self.selected_band + 1,
                        nx,
                        ny
                    );
                }

                // Hover terrain readout
                if let Some(hover) = response.hover_pos()
                    && rect.contains(hover)
                {
                    let nx = ((hover.x - rect.min.x) / rect.width()).clamp(0.0, 0.999);
                    let ny = ((hover.y - rect.min.y) / rect.height()).clamp(0.0, 0.999);
                    let n = self.preview.region_size as usize;
                    let gx = ((nx * n as f32) as usize).min(n.saturating_sub(1));
                    let gy = ((ny * n as f32) as usize).min(n.saturating_sub(1));
                    let idx = gy * n + gx;
                    if idx < self.preview.elevation_m.len() {
                        ui.label(format!(
                            "Cursor ({:.2}, {:.2}) | Elev {:.1} m | Temp {:.1} K ({:.1} °C) | Water {:.0} kg | Fertility {:.2}",
                            nx,
                            ny,
                            self.preview.elevation_m[idx],
                            self.preview.temp_k[idx],
                            self.preview.temp_k[idx] - 273.15,
                            self.preview.water_kg[idx],
                            self.preview.fertility_0_1[idx],
                        ));
                    }
                } else {
                    ui.label("Legend: Hillshaded relief & contours | Blue: dynamic river | Dots: mineral outcrops | Pins: founding bands");
                }
            });
        });

        action
    }

    fn show_bands_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading("Founding Population & Multi-Band Placement");
        let total = self.config.total_founders();
        let mut total_ui = total.clamp(1, 500) as u16;
        ui.horizontal(|ui| {
            ui.label("Total Founders (1–500):");
            let resp = ui.add(egui::Slider::new(&mut total_ui, 1..=500).logarithmic(false));
            if resp.changed() {
                if self.config.bands.len() == 1 {
                    let b = &mut self.config.bands[0];
                    b.count = total_ui;
                    if let SexDistribution::ExactFemales { females } = &mut b.sex_distribution {
                        *females = (*females).min(b.count);
                    }
                } else {
                    // Adjust selected band so total matches slider cleanly
                    let other_sum: u32 = self
                        .config
                        .bands
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| *i != self.selected_band)
                        .map(|(_, b)| u32::from(b.count))
                        .sum();
                    if let Some(b) = self.config.bands.get_mut(self.selected_band) {
                        b.count = u32::from(total_ui).saturating_sub(other_sum).max(1) as u16;
                        if let SexDistribution::ExactFemales { females } = &mut b.sex_distribution {
                            *females = (*females).min(b.count);
                        }
                    }
                }
                self.dirty_textures = true;
                self.validation_err = self.config.validate().err().map(|e| e.to_string());
            }
        });

        ui.horizontal(|ui| {
            if ui.button("+ Add Founding Band").clicked() && self.config.bands.len() < 16 {
                let idx = self.config.bands.len();
                let x = (0.22 + 0.16 * (idx as f32 % 4.0)).clamp(0.1, 0.9);
                let y = (0.25 + 0.22 * ((idx / 4) as f32)).clamp(0.1, 0.9);
                self.config.bands.push(FoundingBandConfig {
                    name: format!("Band {}", idx + 1),
                    count: 12,
                    sex_distribution: SexDistribution::ExactFemales { females: 6 },
                    age_profile: AgeProfile::YoungAdults,
                    trait_variance_scale: 1.0,
                    start_kit: StartKit::Nothing,
                    drop_zone: DropZoneSpec::NormalizedCoord { x, y },
                });
                self.selected_band = idx;
                self.dirty_textures = true;
                self.validation_err = self.config.validate().err().map(|e| e.to_string());
            }
            if self.config.bands.len() > 1 && ui.button("Remove Selected Band").clicked() {
                self.config.bands.remove(self.selected_band);
                self.selected_band = self.selected_band.min(self.config.bands.len() - 1);
                self.dirty_textures = true;
                self.validation_err = self.config.validate().err().map(|e| e.to_string());
            }
        });

        ui.separator();
        ui.label("Select a band to edit or click-place on the map:");
        let mut sel = self.selected_band;
        for (i, band) in self.config.bands.iter().enumerate() {
            let rgb = BAND_PIN_COLORS[i % BAND_PIN_COLORS.len()];
            let drop_desc = match band.drop_zone {
                DropZoneSpec::AutoHabitableValley => "Auto Valley".to_string(),
                DropZoneSpec::NormalizedCoord { x, y } => format!("({x:.2}, {y:.2})"),
            };
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                ui.painter().circle_filled(r.center(), 5.5, egui::Color32::from_rgb(rgb[0], rgb[1], rgb[2]));
                if ui
                    .selectable_label(sel == i, format!("#{} {} — {} people @ {}", i + 1, band.name, band.count, drop_desc))
                    .clicked()
                {
                    sel = i;
                }
            });
        }
        if sel != self.selected_band {
            self.selected_band = sel;
            self.dirty_textures = true;
        }

        ui.separator();
        let is_sandbox = self.config.run_mode.is_sandbox();
        let mut changed = false;
        if let Some(band) = self.config.bands.get_mut(self.selected_band) {
            ui.heading(format!("Editing Band #{}", self.selected_band + 1));
            ui.horizontal(|ui| {
                ui.label("Band Name:");
                changed |= ui.text_edit_singleline(&mut band.name).changed();
            });
            ui.horizontal(|ui| {
                ui.label("Band Count:");
                if ui.add(egui::Slider::new(&mut band.count, 1..=500)).changed() {
                    if let SexDistribution::ExactFemales { females } = &mut band.sex_distribution {
                        *females = (*females).min(band.count);
                    }
                    changed = true;
                }
            });

            // Sex Distribution
            let mut exact_mode = matches!(band.sex_distribution, SexDistribution::ExactFemales { .. });
            ui.horizontal(|ui| {
                ui.label("Sex Ratio:");
                if ui.selectable_label(exact_mode, "Exact Count").clicked() && !exact_mode {
                    band.sex_distribution = SexDistribution::ExactFemales { females: band.count / 2 };
                    exact_mode = true;
                    changed = true;
                }
                if ui.selectable_label(!exact_mode, "Random Binomial").clicked() && exact_mode {
                    band.sex_distribution = SexDistribution::Binomial { female_prob: 0.5 };
                    changed = true;
                }
            });
            match &mut band.sex_distribution {
                SexDistribution::ExactFemales { females } => {
                    changed |= ui
                        .add(egui::Slider::new(females, 0..=band.count).text("Females"))
                        .changed();
                }
                SexDistribution::Binomial { female_prob } => {
                    changed |= ui
                        .add(egui::Slider::new(female_prob, 0.0..=1.0).text("Female Probability"))
                        .changed();
                }
            }

            // Age Profile
            ui.horizontal(|ui| {
                ui.label("Age Profile:");
                if ui
                    .selectable_label(matches!(band.age_profile, AgeProfile::YoungAdults), "Young Adults")
                    .clicked()
                {
                    band.age_profile = AgeProfile::YoungAdults;
                    changed = true;
                }
                if ui
                    .selectable_label(matches!(band.age_profile, AgeProfile::MixedFamilies), "Mixed Families")
                    .clicked()
                {
                    band.age_profile = AgeProfile::MixedFamilies;
                    changed = true;
                }
                if ui
                    .selectable_label(matches!(band.age_profile, AgeProfile::CustomRange { .. }), "Custom")
                    .clicked()
                {
                    band.age_profile = AgeProfile::CustomRange {
                        min_years: 16.0,
                        max_years: 45.0,
                    };
                    changed = true;
                }
            });
            if let AgeProfile::CustomRange { min_years, max_years } = &mut band.age_profile {
                ui.horizontal(|ui| {
                    changed |= ui.add(egui::Slider::new(min_years, 0.0..=90.0).text("Min yr")).changed();
                    changed |= ui.add(egui::Slider::new(max_years, *min_years..=100.0).text("Max yr")).changed();
                });
            }

            changed |= ui
                .add(egui::Slider::new(&mut band.trait_variance_scale, 0.0..=3.0).text("Genetic / Trait Variance"))
                .changed();

            // Start Kit
            ui.horizontal(|ui| {
                ui.label("Start Kit:");
                if ui
                    .selectable_label(matches!(band.start_kit, StartKit::Nothing), "Bare Hands")
                    .clicked()
                {
                    band.start_kit = StartKit::Nothing;
                    changed = true;
                }
                if ui
                    .selectable_label(matches!(band.start_kit, StartKit::SmallCache), "Small Cache (5)")
                    .clicked()
                {
                    band.start_kit = StartKit::SmallCache;
                    changed = true;
                }
                if is_sandbox
                    && ui
                        .selectable_label(matches!(band.start_kit, StartKit::CustomSandbox { .. }), "Custom Sandbox")
                        .clicked()
                {
                    band.start_kit = StartKit::CustomSandbox {
                        items: vec![SandboxKitItem {
                            material_id: 61,
                            mass_kg: 1.5,
                            edge_radius_um: 500.0,
                            cavity_vol_m3: 0.0,
                            temp_k: 295.0,
                        }],
                    };
                    changed = true;
                }
            });

            // Drop Zone
            ui.horizontal(|ui| {
                ui.label("Drop Zone:");
                if ui.button("Auto Habitable Valley").clicked() {
                    band.drop_zone = DropZoneSpec::AutoHabitableValley;
                    changed = true;
                }
                match band.drop_zone {
                    DropZoneSpec::AutoHabitableValley => {
                        ui.label("(Auto valley — or click map to place pin)");
                    }
                    DropZoneSpec::NormalizedCoord { x, y } => {
                        ui.label(format!("Pinned at ({x:.2}, {y:.2})"));
                    }
                }
            });
        }
        if changed {
            self.dirty_textures = true;
            self.validation_err = self.config.validate().err().map(|e| e.to_string());
        }
    }

    fn show_planet_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading("World Seed, Geography & Planetary Physics");
        let mut changed = false;

        ui.horizontal(|ui| {
            ui.label("Seed:");
            if ui.add(egui::TextEdit::singleline(&mut self.seed_input).desired_width(130.0)).changed() {
                let s = self.seed_input.trim();
                if s.eq_ignore_ascii_case("random") {
                    self.config.seed = SeedSpec::Random;
                } else if let Ok(v) = s.parse::<u64>() {
                    self.config.seed = SeedSpec::Fixed(v);
                    self.preview_seed = v;
                    changed = true;
                }
            }
            if ui.button("🎲 Randomize").clicked() {
                let next = SeedSpec::Random.resolve() % 999_999 + 1;
                self.config.seed = SeedSpec::Fixed(next);
                self.preview_seed = next;
                self.seed_input = next.to_string();
                changed = true;
            }
        });

        ui.horizontal(|ui| {
            ui.label("Fine Grid:");
            for sz in [32u16, 48, 64, 96, 128] {
                if ui
                    .selectable_value(&mut self.config.fine_grid_size, sz, format!("{sz}×{sz}"))
                    .changed()
                {
                    changed = true;
                }
            }
        });
        changed |= ui
            .add(egui::Slider::new(&mut self.config.patch_size_m, 4.0..=64.0).text("Patch Size (m)"))
            .changed();

        ui.separator();
        ui.label(egui::RichText::new("Climate & Season").strong());
        ui.horizontal_wrapped(|ui| {
            for c in ClimatePreset::ALL {
                if ui.selectable_value(&mut self.config.climate, c, c.label()).changed() {
                    changed = true;
                }
            }
        });
        changed |= ui
            .add(egui::Slider::new(&mut self.config.custom_temp_offset_k, -30.0..=30.0).text("Temp Offset (K)"))
            .changed();
        changed |= ui
            .add(egui::Slider::new(&mut self.config.custom_moisture_scale, 0.2..=2.5).text("Moisture Scale"))
            .changed();
        let max_day = self.config.planet.year_days.saturating_sub(1);
        self.config.start_day_of_year = self.config.start_day_of_year.min(max_day);
        changed |= ui
            .add(egui::Slider::new(&mut self.config.start_day_of_year, 0..=max_day).text("Drop Day of Year"))
            .changed();

        ui.separator();
        ui.label(egui::RichText::new("Planetary Physics & Atmosphere").strong());
        let p = &mut self.config.planet;
        changed |= ui.add(egui::Slider::new(&mut p.gravity_m_s2, 1.5..=25.0).text("Gravity (m/s²)")).changed();
        let mut day_hr = (p.day_length_s / 3600.0) as f32;
        if ui.add(egui::Slider::new(&mut day_hr, 4.0..=120.0).text("Day Length (h)")).changed() {
            p.day_length_s = f64::from(day_hr) * 3600.0;
            changed = true;
        }
        changed |= ui.add(egui::Slider::new(&mut p.year_days, 60..=1000).text("Year Length (days)")).changed();
        changed |= ui.add(egui::Slider::new(&mut p.axial_tilt_deg, 0.0..=60.0).text("Axial Tilt (°)")).changed();
        changed |= ui
            .add(egui::Slider::new(&mut p.solar_constant_w_m2, 400.0..=3000.0).text("Solar Flux (W/m²)"))
            .changed();
        let mut kpa = p.surface_pressure_pa / 1000.0;
        if ui.add(egui::Slider::new(&mut kpa, 20.0..=350.0).text("Surface Pressure (kPa)")).changed() {
            p.surface_pressure_pa = kpa * 1000.0;
            changed = true;
        }
        changed |= ui
            .add(egui::Slider::new(&mut p.o2_mass_fraction, 0.10..=0.40).text("O₂ Mass Fraction"))
            .changed();
        changed |= ui
            .add(
                egui::Slider::new(&mut p.co2_mass_fraction, 0.0001..=0.05)
                    .logarithmic(true)
                    .text("CO₂ Mass Fraction"),
            )
            .changed();
        changed |= ui
            .add(egui::Slider::new(&mut p.tectonic_activity, 0.0..=3.0).text("Tectonic Ruggedness"))
            .changed();
        changed |= ui
            .add(egui::Slider::new(&mut p.mineral_richness, 0.2..=3.5).text("Mineral Vein Richness"))
            .changed();

        if changed {
            self.mark_preview_dirty();
        }
    }

    fn show_ecology_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading("Ecology, Pathogens & Geophysical Hazards");
        let mut changed = false;
        let e = &mut self.config.ecology;
        changed |= ui
            .add(egui::Slider::new(&mut e.flora_biomass_richness, 0.2..=3.0).text("Flora Biomass Density"))
            .changed();
        changed |= ui
            .add(egui::Slider::new(&mut e.predator_density, 0.0..=3.0).text("Predator Density"))
            .changed();
        changed |= ui
            .add(egui::Slider::new(&mut e.pathogen_diversity, 0.0..=3.0).text("Pathogen Diversity"))
            .changed();
        changed |= ui
            .add(egui::Slider::new(&mut e.pathogen_virulence, 0.0..=3.0).text("Pathogen Virulence"))
            .changed();
        changed |= ui.checkbox(&mut e.inbreeding_harm, "Inbreeding Depression Harm").changed();

        ui.separator();
        ui.heading("Long-Horizon Hazards");
        let h = &mut self.config.hazards;
        changed |= ui
            .checkbox(&mut h.volcanic_ash_events, "Volcanic Ash Injection Events")
            .changed();
        changed |= ui
            .checkbox(&mut h.climate_drift_enabled, "Multi-Decade Climate Drift (±2.5 K)")
            .changed();
        changed |= ui
            .add(egui::Slider::new(&mut h.novel_pathogen_mutation_rate, 0.0..=3.0).text("Pathogen Mutation Rate"))
            .changed();

        if changed {
            self.mark_preview_dirty();
        }
    }

    fn show_saves_toml_tab(&mut self, ui: &mut egui::Ui) -> Option<SetupAction> {
        let mut action = None;
        ui.heading("Load Saved Simulation (SaveFile v3)");
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.save_path_input).desired_width(240.0));
            if ui.button("Load Save").clicked() {
                let p = PathBuf::from(&self.save_path_input);
                match SaveFile::load_from_path(&p) {
                    Ok(sf) => {
                        action = Some(SetupAction::LoadSave(
                            Box::new(sf.sim),
                            format!("Loaded {}", p.display()),
                        ));
                    }
                    Err(e) => self.status_msg = format!("Load save failed: {e}"),
                }
            }
            if ui.button("Refresh").clicked() {
                self.discovered_saves = discover_files_with_ext(".", "bin");
                self.discovered_scenarios = discover_files_with_ext("scenarios", "toml");
            }
        });
        if self.discovered_saves.is_empty() {
            ui.label(egui::RichText::new("No .bin save files found in workspace directory.").weak());
        } else {
            for p in &self.discovered_saves.clone() {
                if ui.button(format!("📂 {}", p.display())).clicked() {
                    match SaveFile::load_from_path(p) {
                        Ok(sf) => {
                            action = Some(SetupAction::LoadSave(
                                Box::new(sf.sim),
                                format!("Loaded {}", p.display()),
                            ));
                        }
                        Err(e) => self.status_msg = format!("Load {} failed: {e}", p.display()),
                    }
                }
            }
        }

        ui.separator();
        ui.heading("ScenarioConfig v2 TOML Round-Trip");
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.toml_path_input).desired_width(240.0));
            if ui.button("Export TOML").clicked() {
                match self.config.to_toml_string() {
                    Ok(txt) => match std::fs::write(&self.toml_path_input, txt) {
                        Ok(()) => {
                            self.status_msg = format!("Exported ScenarioConfig v2 to {}", self.toml_path_input);
                            self.discovered_scenarios = discover_files_with_ext("scenarios", "toml");
                        }
                        Err(e) => self.status_msg = format!("Write TOML failed: {e}"),
                    },
                    Err(e) => self.status_msg = format!("Serialize TOML failed: {e}"),
                }
            }
            if ui.button("Import TOML").clicked() {
                match std::fs::read_to_string(&self.toml_path_input)
                    .map_err(|e| e.to_string())
                    .and_then(|s| ScenarioConfig::from_toml(&s).map_err(|e| e.to_string()))
                {
                    Ok(cfg) => {
                        self.preview_seed = cfg.seed.fixed().unwrap_or(self.preview_seed);
                        self.seed_input = cfg.seed.to_string();
                        self.config = cfg;
                        self.selected_band = 0;
                        self.mark_preview_dirty();
                        self.status_msg = format!("Imported {}", self.toml_path_input);
                    }
                    Err(e) => self.status_msg = format!("Import TOML failed: {e}"),
                }
            }
        });
        for p in &self.discovered_scenarios.clone() {
            if ui.button(format!("📄 {}", p.display())).clicked() {
                match std::fs::read_to_string(p)
                    .map_err(|e| e.to_string())
                    .and_then(|s| ScenarioConfig::from_toml(&s).map_err(|e| e.to_string()))
                {
                    Ok(cfg) => {
                        self.preview_seed = cfg.seed.fixed().unwrap_or(self.preview_seed);
                        self.seed_input = cfg.seed.to_string();
                        self.config = cfg;
                        self.selected_band = 0;
                        self.mark_preview_dirty();
                        self.status_msg = format!("Loaded scenario {}", p.display());
                    }
                    Err(e) => self.status_msg = format!("Load {} failed: {e}", p.display()),
                }
            }
        }
        action
    }
}

fn discover_files_with_ext(dir: &str, ext: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_file() && p.extension().and_then(|e| e.to_str()) == Some(ext) {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

/// Render the `FineRegion` setup preview with directional hillshading, elevation contours,
/// dynamic river coloration, mineral indicators, and founding band pins.
pub fn render_region_preview_rgb(
    preview: &WorldPreviewData,
    config: &ScenarioConfig,
    selected_band: usize,
    out_size: u32,
    draw_pins: bool,
) -> image::RgbImage {
    let n = preview.region_size as usize;
    let mut img = image::RgbImage::new(out_size, out_size);
    if n == 0 || preview.elevation_m.len() < n * n {
        return img;
    }

    let sample_f = |field: &[f32], fx: f32, fy: f32| -> f32 {
        let x0 = (fx.floor() as usize).min(n - 1);
        let y0 = (fy.floor() as usize).min(n - 1);
        let x1 = (x0 + 1).min(n - 1);
        let y1 = (y0 + 1).min(n - 1);
        let tx = (fx - x0 as f32).clamp(0.0, 1.0);
        let ty = (fy - y0 as f32).clamp(0.0, 1.0);
        let v00 = field[y0 * n + x0];
        let v10 = field[y0 * n + x1];
        let v01 = field[y1 * n + x0];
        let v11 = field[y1 * n + x1];
        let a = v00 + (v10 - v00) * tx;
        let b = v01 + (v11 - v01) * tx;
        a + (b - a) * ty
    };

    let scale = (n as f32 - 1.0).max(1.0) / (out_size.saturating_sub(1).max(1) as f32);
    for py in 0..out_size {
        let fy = py as f32 * scale;
        let gy = (fy.round() as usize).min(n - 1);
        for px in 0..out_size {
            let fx = px as f32 * scale;
            let gx = (fx.round() as usize).min(n - 1);
            let idx = gy * n + gx;

            let elev = sample_f(&preview.elevation_m, fx, fy);
            let water = sample_f(&preview.water_kg, fx, fy);
            let fert = sample_f(&preview.fertility_0_1, fx, fy).clamp(0.0, 1.0);
            let temp = preview.temp_k[idx];

            // Northwest directional hillshade
            let ex_l = sample_f(&preview.elevation_m, (fx - 0.8).max(0.0), fy);
            let ex_r = sample_f(&preview.elevation_m, (fx + 0.8).min((n - 1) as f32), fy);
            let ey_u = sample_f(&preview.elevation_m, fx, (fy - 0.8).max(0.0));
            let ey_d = sample_f(&preview.elevation_m, fx, (fy + 0.8).min((n - 1) as f32));
            let dzdx = (ex_r - ex_l) * 0.28;
            let dzdy = (ey_d - ey_u) * 0.28;
            let nx = -dzdx;
            let ny = -dzdy;
            let nz = 1.0f32;
            let inv_len = (nx * nx + ny * ny + nz * nz).sqrt().recip();
            let shade = ((nx * -0.58 + ny * -0.58 + nz * 0.57) * inv_len * 0.65 + 0.65).clamp(0.55, 1.32);

            let rgb = if water > 12_000.0 {
                // Deep flowing river ribbon with crisp cyan highlight
                let depth_t = ((water - 12_000.0) / 140_000.0).clamp(0.0, 1.0);
                let shimmer = if ((px + py * 2) % 13) == 0 { 16.0 } else { 0.0 };
                [
                    (32.0 + (1.0 - depth_t) * 26.0 + shimmer).clamp(0.0, 255.0) as u8,
                    (104.0 + (1.0 - depth_t) * 44.0 + shimmer).clamp(0.0, 255.0) as u8,
                    (176.0 + (1.0 - depth_t) * 32.0 + shimmer).clamp(0.0, 255.0) as u8,
                ]
            } else if water > 1_200.0 {
                // Shallow riparian bank / wetland
                [54, 128, 162]
            } else {
                // Hypsometric terrain + biome vegetation + snowline
                let elev_norm = ((elev - 10.0) / 95.0).clamp(0.0, 1.0);
                let mut r = 92.0 + elev_norm * 78.0 - fert * 32.0;
                let mut g = 86.0 + fert * 74.0 + elev_norm * 36.0;
                let mut b = 62.0 + elev_norm * 48.0 - fert * 12.0;

                if temp < 273.15 || elev > 85.0 {
                    let snow = ((274.5 - temp) * 0.25).clamp(0.0, 0.82).max(((elev - 85.0) / 40.0).clamp(0.0, 0.7));
                    r = r * (1.0 - snow) + 228.0 * snow;
                    g = g * (1.0 - snow) + 234.0 * snow;
                    b = b * (1.0 - snow) + 242.0 * snow;
                }

                // Subtle contour isolines every 10 m
                let contour_phase = (elev / 10.0).fract().abs();
                let contour = if contour_phase < 0.08 || contour_phase > 0.92 { 0.84 } else { 1.0 };

                [
                    (r * shade * contour).clamp(0.0, 255.0) as u8,
                    (g * shade * contour).clamp(0.0, 255.0) as u8,
                    (b * shade * contour).clamp(0.0, 255.0) as u8,
                ]
            };
            img.put_pixel(px, py, image::Rgb(rgb));
        }
    }

    // Subtle mineral province indicator markers
    for gy in (2..n).step_by(6) {
        for gx in (2..n).step_by(6) {
            let ore = preview.ore_mat_id[gy * n + gx];
            let col = match ore {
                61 => Some([78, 224, 178]),  // copper/malachite
                63 | 64 => Some([214, 108, 84]), // iron/magnetite
                57 => Some([42, 46, 54]),    // coal
                _ => None,
            };
            if let Some(c) = col {
                let cx = ((gx as f32 + 0.5) / n as f32 * out_size as f32) as i32;
                let cy = ((gy as f32 + 0.5) / n as f32 * out_size as f32) as i32;
                draw_filled_circle(&mut img, cx, cy, 2, c);
            }
        }
    }

    // Draw founding band drop pins into image (when rendering offscreen PNG)
    if draw_pins {
        let auto_v = preview.auto_valley_norm;
        for (bi, band) in config.bands.iter().enumerate() {
            let (nx, ny) = match band.drop_zone {
                DropZoneSpec::AutoHabitableValley => auto_v,
                DropZoneSpec::NormalizedCoord { x, y } => (x, y),
            };
            let cx = (nx * out_size as f32).round() as i32;
            let cy = (ny * out_size as f32).round() as i32;
            let pin = BAND_PIN_COLORS[bi % BAND_PIN_COLORS.len()];
            if bi == selected_band {
                draw_ring(&mut img, cx, cy, 10, [255, 255, 255]);
            }
            draw_filled_circle(&mut img, cx, cy, 7, [16, 20, 26]);
            draw_filled_circle(&mut img, cx, cy, 5, pin);
        }
    }

    img
}

/// Render the `64 × 32` `CoarsePlanet` cartographic overview strip.
pub fn render_planet_preview_rgb(preview: &WorldPreviewData) -> image::RgbImage {
    let pw = usize::from(preview.planet.width);
    let ph = usize::from(preview.planet.height);
    let scale = 4u32;
    let w = (pw as u32) * scale;
    let h = (ph as u32) * scale;
    let mut img = image::RgbImage::new(w, h);
    for cy in 0..ph {
        for cx in 0..pw {
            let cell = preview.planet.cells[cy * pw + cx];
            let rgb = if cell.elevation_m < 0.0 {
                let d = ((-cell.elevation_m) / 500.0).clamp(0.0, 1.0);
                [(24.0 + (1.0 - d) * 28.0) as u8, (64.0 + (1.0 - d) * 58.0) as u8, (124.0 + (1.0 - d) * 60.0) as u8]
            } else if cell.mean_temp_k < 268.0 {
                [215, 224, 236]
            } else {
                let elev = (cell.elevation_m / 2400.0).clamp(0.0, 1.0);
                let hum = cell.humidity_0_1.clamp(0.0, 1.0);
                [
                    (148.0 - hum * 70.0 + elev * 65.0).clamp(0.0, 255.0) as u8,
                    (118.0 + hum * 58.0 + elev * 28.0).clamp(0.0, 255.0) as u8,
                    (74.0 - hum * 12.0 + elev * 46.0).clamp(0.0, 255.0) as u8,
                ]
            };
            for dy in 0..scale {
                for dx in 0..scale {
                    img.put_pixel((cx as u32) * scale + dx, (cy as u32) * scale + dy, image::Rgb(rgb));
                }
            }
        }
    }
    img
}

fn draw_filled_circle(img: &mut image::RgbImage, cx: i32, cy: i32, r: i32, col: [u8; 3]) {
    let w = img.width() as i32;
    let h = img.height() as i32;
    for dy in -r..=r {
        for dx in -r..=r {
            if dx * dx + dy * dy <= r * r {
                let x = cx + dx;
                let y = cy + dy;
                if x >= 0 && x < w && y >= 0 && y < h {
                    img.put_pixel(x as u32, y as u32, image::Rgb(col));
                }
            }
        }
    }
}

fn draw_ring(img: &mut image::RgbImage, cx: i32, cy: i32, r: i32, col: [u8; 3]) {
    let w = img.width() as i32;
    let h = img.height() as i32;
    let r_in = (r - 1) * (r - 1);
    let r_out = r * r;
    for dy in -r..=r {
        for dx in -r..=r {
            let d2 = dx * dx + dy * dy;
            if d2 >= r_in && d2 <= r_out {
                let x = cx + dx;
                let y = cy + dy;
                if x >= 0 && x < w && y >= 0 && y < h {
                    img.put_pixel(x as u32, y as u32, image::Rgb(col));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_setup_draft_preview_latency_toml_roundtrip_and_multiband_handoff() {
        let mut draft = SetupDraft::default();
        draft.apply_preset(ScenarioPreset::TwoRivalBands);
        draft.config.planet.gravity_m_s2 = 11.4;
        draft.config.planet.surface_pressure_pa = 120_000.0;
        draft.set_band_drop_pin(0, 0.25, 0.30);
        draft.set_band_drop_pin(1, 0.78, 0.72);

        let t0 = Instant::now();
        draft.mark_preview_dirty();
        draft.refresh_preview_if_needed();
        let img = draft.render_region_preview_image(320);
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

        assert_eq!(img.dimensions(), (320, 320));
        // Enforce `< 30 ms` in release builds (debug builds are ~5-10x slower without opt-level=3)
        if !cfg!(debug_assertions) {
            assert!(elapsed_ms < 30.0, "preview latency {elapsed_ms:.2} ms exceeded 30 ms budget");
        }

        // TOML v2 round-trip fidelity
        let toml_text = draft.config.to_toml_string().unwrap();
        let parsed = ScenarioConfig::from_toml(&toml_text).unwrap();
        assert_eq!(parsed, draft.config);

        // Exact handoff into Simulation
        let sim = draft.build_simulation().unwrap();
        assert_eq!(sim.living_count(), 24);
        assert_eq!(sim.config.planet.gravity_m_s2, 11.4);
        assert_eq!(sim.config.run_mode, RunMode::CanonicalObserver);

        // 500-founder draft handoff
        let mut big = SetupDraft::default();
        big.config.fine_grid_size = 32;
        big.config.bands[0].count = 500;
        big.config.bands[0].sex_distribution = SexDistribution::Binomial { female_prob: 0.5 };
        let big_sim = big.build_simulation().unwrap();
        assert_eq!(big_sim.living_count(), 500);
    }
}
