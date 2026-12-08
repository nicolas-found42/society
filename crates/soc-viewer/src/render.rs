use soc_matter::MaterialTable;
use soc_sim::Simulation;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayMode {
    Terrain,
    Temperature,
    Moisture,
    AirSmoke,
    Light,
    SoilFertility,
    ObjectCondition,
    Sickness,
    KnowledgeAndKinship,
}

impl OverlayMode {
    pub const ALL: [OverlayMode; 9] = [
        Self::Terrain,
        Self::Temperature,
        Self::Moisture,
        Self::AirSmoke,
        Self::Light,
        Self::SoilFertility,
        Self::ObjectCondition,
        Self::Sickness,
        Self::KnowledgeAndKinship,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Terrain => "Base Terrain",
            Self::Temperature => "Temperature",
            Self::Moisture => "Moisture & Water",
            Self::AirSmoke => "Air Quality & Smoke",
            Self::Light => "Light (Sun / Night)",
            Self::SoilFertility => "Soil Fertility",
            Self::ObjectCondition => "Object Condition & Decay",
            Self::Sickness => "Sickness",
            Self::KnowledgeAndKinship => "Kinship & Who Knows What",
        }
    }
}

/// Deterministic RGB color for one patch under the chosen overlay & vertical layer (-2..=2).
pub fn patch_rgb(sim: &Simulation, gx: u16, gy: u16, overlay: OverlayMode, layer: i8) -> [u8; 3] {
    let idx = sim.region.patch_index(gx, gy);
    let p = &sim.region.patches[idx];

    match overlay {
        OverlayMode::Terrain => {
            if layer == -2 {
                // Deep ore layer
                let ore = p.ground.deep_ore_mat_id;
                match ore {
                    61 => [48, 138, 108],  // malachite green
                    63 | 64 => [125, 62, 52], // iron/magnetite rust
                    57 => [38, 38, 44],    // coal
                    73 => [210, 212, 220], // halite
                    _ => [90, 84, 78],
                }
            } else if layer == -1 {
                // Subsoil layer
                let m = (p.ground.soil_moisture_0_1 * 90.0) as u8;
                [115u8.saturating_sub(m / 2), 88u8.saturating_sub(m / 3), 60]
            } else if p.ground.flowing_water_kg > 50.0 {
                [46, 118, 186]
            } else if p.ground.standing_water_kg > 20.0 {
                [64, 134, 178]
            } else if p.active_fire_temp_k > 450.0 {
                [245, 118, 34]
            } else if p.enclosure_insulation_r > 0.2 {
                [172, 136, 94]
            } else {
                let elev = ((p.ground.elevation_m - 10.0) * 1.4).clamp(0.0, 90.0) as u8;
                let fert = (p.ground.soil_fertility_0_1 * 65.0) as u8;
                [
                    (78u8.saturating_add(elev)).min(210),
                    (96u8.saturating_add(fert)).min(200),
                    (66u8.saturating_add(elev / 2)).min(170),
                ]
            }
        }
        OverlayMode::Temperature => {
            let t = p.active_fire_temp_k.max(p.air.temp_k);
            let norm = ((t - 260.0) / 70.0).clamp(0.0, 1.0);
            [(norm * 255.0) as u8, ((1.0 - (norm - 0.5).abs() * 2.0).max(0.0) * 180.0) as u8, ((1.0 - norm) * 240.0) as u8]
        }
        OverlayMode::Moisture => {
            let m = (p.ground.soil_moisture_0_1 + if p.ground.total_water_kg() > 10.0 { 0.4 } else { 0.0 }).clamp(0.0, 1.0);
            [((1.0 - m) * 180.0) as u8, ((1.0 - m * 0.4) * 170.0) as u8, (60.0 + m * 195.0) as u8]
        }
        OverlayMode::AirSmoke => {
            let s = (p.air.smoke_kg * 8.0).clamp(0.0, 1.0);
            [(60.0 + s * 180.0) as u8, (180.0 - s * 130.0) as u8, (110.0 - s * 70.0) as u8]
        }
        OverlayMode::Light => {
            let l = ((p.sunlight_w_m2 / 900.0) + p.night_light_0_1).clamp(0.05, 1.0);
            [(l * 248.0) as u8, (l * 238.0) as u8, (l * 170.0) as u8]
        }
        OverlayMode::SoilFertility => {
            let f = p.ground.soil_fertility_0_1.clamp(0.0, 1.0);
            [(140.0 - f * 90.0) as u8, (70.0 + f * 175.0) as u8, 55]
        }
        OverlayMode::ObjectCondition | OverlayMode::Sickness | OverlayMode::KnowledgeAndKinship => {
            // Subtle muted terrain base so markers pop clearly.
            let base = patch_rgb(sim, gx, gy, OverlayMode::Terrain, 0);
            [base[0] / 2 + 24, base[1] / 2 + 24, base[2] / 2 + 28]
        }
    }
}

/// Offscreen deterministic PNG renderer for automated visual regression checks (PRD 11.1).
pub fn render_offscreen_png(
    sim: &Simulation,
    overlay: OverlayMode,
    layer: i8,
    px_per_patch: u32,
) -> image::RgbImage {
    let n = u32::from(sim.region.size);
    let w = n * px_per_patch;
    let h = n * px_per_patch;
    let mut img = image::RgbImage::new(w, h);
    let table = MaterialTable::builtin().expect("builtin table");

    for gy in 0..sim.region.size {
        for gx in 0..sim.region.size {
            let rgb = patch_rgb(sim, gx, gy, overlay, layer);
            for dy in 0..px_per_patch {
                for dx in 0..px_per_patch {
                    img.put_pixel(
                        u32::from(gx) * px_per_patch + dx,
                        u32::from(gy) * px_per_patch + dy,
                        image::Rgb(rgb),
                    );
                }
            }
        }
    }

    let world_span = f64::from(sim.region.size) * sim.region.patch_size_m;
    let to_px = |pos_m: f64| -> u32 {
        ((pos_m / world_span) * f64::from(w)).clamp(0.0, f64::from(w.saturating_sub(1))) as u32
    };

    // Draw assemblies
    for asm in &sim.assemblies {
        let cx = to_px(asm.pos.x_m);
        let cy = to_px(asm.pos.y_m);
        let color = if overlay == OverlayMode::ObjectCondition {
            let spoil = asm.parts[0].microbe_load.clamp(0.0, 1.0);
            [(60.0 + spoil * 195.0) as u8, (210.0 - spoil * 160.0) as u8, 70]
        } else if asm.cavity.is_some_and(|c| c.can_shelter_person()) {
            [235, 195, 110]
        } else if asm.parts[0].effective_props(table).log10_elec_cond_s_m > 4.0 {
            [180, 210, 245]
        } else {
            [200, 190, 175]
        };
        draw_dot(&mut img, cx, cy, 2, color);
    }

    // Draw living humans
    for agent in &sim.humans {
        if !agent.alive {
            continue;
        }
        let cx = to_px(agent.pos.x_m);
        let cy = to_px(agent.pos.y_m);
        let color = match overlay {
            OverlayMode::Sickness => {
                if agent.illness_load_0_1 > 0.05 {
                    [245, 50, 50]
                } else {
                    [70, 225, 110]
                }
            }
            OverlayMode::KnowledgeAndKinship => {
                let rules = (agent.mind.rule_bank.active_count() as f32 / 30.0).clamp(0.0, 1.0);
                [(90.0 + rules * 165.0) as u8, (130.0 + rules * 110.0) as u8, 250]
            }
            _ => [255, 242, 95],
        };
        draw_dot(&mut img, cx, cy, 3, color);
    }

    img
}

fn draw_dot(img: &mut image::RgbImage, cx: u32, cy: u32, radius: i32, color: [u8; 3]) {
    let w = img.width() as i32;
    let h = img.height() as i32;
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            if dx * dx + dy * dy <= radius * radius {
                let x = cx as i32 + dx;
                let y = cy as i32 + dy;
                if x >= 0 && x < w && y >= 0 && y < h {
                    img.put_pixel(x as u32, y as u32, image::Rgb(color));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soc_core::ScenarioConfig;

    #[test]
    fn offscreen_render_is_deterministic_across_overlays() {
        let cfg = ScenarioConfig {
            seed: soc_core::SeedSpec::Fixed(11),
            fine_grid_size: 16,
            ..Default::default()
        };
        let mut sim = Simulation::new(cfg).unwrap();
        for _ in 0..10 {
            sim.step();
        }
        let img_a = render_offscreen_png(&sim, OverlayMode::Terrain, 0, 8);
        let img_b = render_offscreen_png(&sim, OverlayMode::Terrain, 0, 8);
        assert_eq!(img_a.as_raw(), img_b.as_raw());
        assert_eq!(img_a.dimensions(), (128, 128));
    }

    /// PRD 11.1 check 7: the 2D view is drawn off-screen and compared against saved reference
    /// frames. Run with `SOC_BLESS=1` to rewrite the references after an intended change.
    #[test]
    fn offscreen_frames_match_saved_reference_frames() {
        let cfg = ScenarioConfig {
            seed: soc_core::SeedSpec::Fixed(11),
            fine_grid_size: 16,
            ..Default::default()
        };
        let mut sim = Simulation::new(cfg).unwrap();
        sim.set_threads(1);
        for _ in 0..10 {
            sim.step();
        }
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("reference");
        let bless = std::env::var_os("SOC_BLESS").is_some();
        for overlay in OverlayMode::ALL {
            let img = render_offscreen_png(&sim, overlay, 0, 8);
            let path = dir.join(format!("seed11_step10_{overlay:?}.png").to_lowercase());
            if bless {
                std::fs::create_dir_all(&dir).unwrap();
                img.save(&path).unwrap();
                continue;
            }
            let reference = image::open(&path)
                .unwrap_or_else(|e| panic!("missing reference frame {} ({e}); run with SOC_BLESS=1", path.display()))
                .to_rgb8();
            assert_eq!(reference.dimensions(), img.dimensions(), "{overlay:?} frame size changed");
            let differing = reference.as_raw().iter().zip(img.as_raw()).filter(|(a, b)| a != b).count();
            assert_eq!(differing, 0, "{overlay:?} frame differs from {} in {differing} bytes", path.display());
        }
    }
}
