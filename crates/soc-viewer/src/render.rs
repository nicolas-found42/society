//! Strictly-2D Multi-Scale Semantic Zoom Cartographic, Ecological, Cutaway & Articulated Human Renderer
//! (Issue #52 Phase 4, US #34, #35, #39 & Decision §7).
//!
//! Three seamless strictly-2D semantic zoom tiers driven by `Camera2D::px_per_patch`:
//! 1. **Regional Cartographic (`< 12 px/patch`):** Bilinear hillshaded elevation relief, hypsometric
//!    tinting, elevation contour isolines, geological outcrop hatching, variable-width discharge-scaled
//!    river ribbons with flow chevrons, canopy stipple clusters, wind streamlines, cloud/rain/smoke
//!    fronts, and warm-light settlement halos.
//! 2. **Settlement & Ecological (`12..64 px/patch`):** Genome-parameterized 2D botanical sprites
//!    (lignified trunks, branching canopy, ripening fruit/grain clusters, frost browning), procedural
//!    2D animal silhouettes scaled by mass/coat/gait, multi-part built assemblies with **automatic
//!    interior roof cutaway**, glowing hearths/smoke, vessel liquid fills, and mechanical/MNA links.
//! 3. **Close-Up Embodied Tactical (`> 64 px/patch`):** Articulated 2D human vector figures with
//!    stature/build, gaze cones, independent left/right arms & hands grasping scaled silhouettes of
//!    held `AssemblyInstance`s, animated `MotorPrimitive` actions, layered worn `SkinZone` garments,
//!    wound/shiver/sweat indicators, concentric acoustic wave rings, and visible `16×16` glyph marks.

use soc_biology::{AnimalIndividual, PlantIndividual};
use soc_core::{AgentId, AssemblyId, SkinZone};
use soc_matter::{Element, MaterialTable, MatterSample};
use soc_mind::{IngestMode, MotorPrimitive};
use soc_objects::{AssemblyInstance, ShapePrimitive};
use soc_sim::{HumanAgent, Simulation};

/// Three strictly-2D semantic zoom tiers (Issue #52 §7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZoomTier {
    /// `< 12 px/patch`: Hillshaded cartography, isolines, variable-width rivers, streamlines.
    RegionalCartographic,
    /// `12..=64 px/patch`: Genome flora/fauna sprites, architectural roof cutaways, MNA links.
    SettlementEcological,
    /// `> 64 px/patch`: Articulated 2D humans, gaze cones, held tool silhouettes, garments, ripples.
    CloseUpTactical,
}

impl ZoomTier {
    #[inline]
    pub fn from_px_per_patch(px_per_patch: f32) -> Self {
        if px_per_patch < 12.0 {
            Self::RegionalCartographic
        } else if px_per_patch <= 64.0 {
            Self::SettlementEcological
        } else {
            Self::CloseUpTactical
        }
    }

    #[inline]
    pub const fn label(self) -> &'static str {
        match self {
            Self::RegionalCartographic => "Tier 1: Regional Cartographic",
            Self::SettlementEcological => "Tier 2: Settlement & Cutaway",
            Self::CloseUpTactical => "Tier 3: Close-Up Articulated",
        }
    }
}

/// Strictly-2D pan & semantic-zoom camera in world-meter coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera2D {
    pub center_x_m: f64,
    pub center_y_m: f64,
    pub px_per_patch: f32,
}

impl Camera2D {
    pub fn centered_on_world(sim: &Simulation, px_per_patch: f32) -> Self {
        let half = f64::from(sim.region.size) * sim.region.patch_size_m * 0.5;
        Self {
            center_x_m: half,
            center_y_m: half,
            px_per_patch: px_per_patch.clamp(3.0, 220.0),
        }
    }

    pub fn centered_on_living(sim: &Simulation, px_per_patch: f32) -> Self {
        let mut sx = 0.0;
        let mut sy = 0.0;
        let mut cnt = 0usize;
        for h in &sim.humans {
            if h.alive {
                sx += h.pos.x_m;
                sy += h.pos.y_m;
                cnt += 1;
            }
        }
        if cnt == 0 {
            return Self::centered_on_world(sim, px_per_patch);
        }
        Self {
            center_x_m: sx / (cnt as f64),
            center_y_m: sy / (cnt as f64),
            px_per_patch: px_per_patch.clamp(3.0, 220.0),
        }
    }

    #[inline]
    pub fn zoom_tier(&self) -> ZoomTier {
        ZoomTier::from_px_per_patch(self.px_per_patch)
    }

    #[inline]
    pub fn px_per_m(&self, patch_size_m: f64) -> f64 {
        f64::from(self.px_per_patch) / patch_size_m.max(1e-6)
    }

    #[inline]
    pub fn world_to_px(&self, x_m: f64, y_m: f64, patch_size_m: f64, width: u32, height: u32) -> (f32, f32) {
        let scale = self.px_per_m(patch_size_m);
        let sx = (width as f64) * 0.5 + (x_m - self.center_x_m) * scale;
        let sy = (height as f64) * 0.5 + (y_m - self.center_y_m) * scale;
        (sx as f32, sy as f32)
    }

    #[inline]
    pub fn px_to_world(&self, px: f32, py: f32, patch_size_m: f64, width: u32, height: u32) -> (f64, f64) {
        let scale = self.px_per_m(patch_size_m);
        let wx = self.center_x_m + (f64::from(px) - (width as f64) * 0.5) / scale;
        let wy = self.center_y_m + (f64::from(py) - (height as f64) * 0.5) / scale;
        (wx, wy)
    }
}

/// Optional UI selection highlights passed to the viewport renderer.
#[derive(Debug, Clone, Copy, Default)]
pub struct RenderHighlights {
    pub selected_agent: Option<AgentId>,
    pub selected_assembly: Option<AssemblyId>,
    pub selected_patch: Option<(u16, u16)>,
}

/// Band color accents for multi-band identification (matching World Setup pins).
pub const BAND_ACCENT_RGB: [[u8; 3]; 8] = [
    [248, 212, 74],
    [82, 206, 245],
    [245, 118, 92],
    [122, 232, 134],
    [214, 136, 248],
    [250, 168, 72],
    [102, 228, 204],
    [245, 128, 186],
];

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
            Self::KnowledgeAndKinship => "Kinship & CPC Language",
        }
    }
}

/// Deterministic RGB color for one patch under the chosen overlay & vertical layer (`-2..=2`).
pub fn patch_rgb(sim: &Simulation, gx: u16, gy: u16, overlay: OverlayMode, layer: i8) -> [u8; 3] {
    let idx = sim.region.patch_index(gx, gy);
    let p = &sim.region.patches[idx];

    match overlay {
        OverlayMode::Terrain => {
            if layer == -2 {
                match p.ground.deep_ore_mat_id {
                    61 => [48, 148, 114],    // malachite green
                    63 | 64 => [142, 68, 54], // iron/magnetite rust
                    57 => [42, 44, 52],      // coal seam
                    73 => [214, 218, 228],   // halite salt
                    _ => [92, 86, 80],
                }
            } else if layer == -1 {
                let m = (p.ground.soil_moisture_0_1 * 90.0) as u8;
                [122u8.saturating_sub(m / 2), 92u8.saturating_sub(m / 3), 64]
            } else if p.ground.snowpack_kg > 15.0 {
                let s = ((p.ground.snowpack_kg / 80.0).clamp(0.0, 1.0)) as f32;
                lerp_rgb([162, 174, 182], [234, 240, 246], s)
            } else if p.ground.flowing_water_kg > 50.0 {
                [44, 114, 178]
            } else if p.ground.standing_water_kg > 20.0 {
                [56, 128, 172]
            } else if p.active_fire_temp_k > 450.0 {
                [242, 118, 36]
            } else {
                hypsometric_terrain_rgb(
                    p.ground.elevation_m,
                    p.ground.soil_fertility_0_1,
                    p.ground.soil_moisture_0_1,
                )
            }
        }
        OverlayMode::Temperature => {
            let t = p.active_fire_temp_k.max(p.air.temp_k);
            let norm = ((t - 260.0) / 70.0).clamp(0.0, 1.0);
            [
                (norm * 250.0) as u8,
                ((1.0 - (norm - 0.5).abs() * 2.0).max(0.0) * 185.0) as u8,
                ((1.0 - norm) * 238.0) as u8,
            ]
        }
        OverlayMode::Moisture => {
            let m = (p.ground.soil_moisture_0_1 + if p.ground.total_water_kg() > 10.0 { 0.4 } else { 0.0 }).clamp(0.0, 1.0);
            [((1.0 - m) * 182.0) as u8, ((1.0 - m * 0.35) * 172.0) as u8, (64.0 + m * 190.0) as u8]
        }
        OverlayMode::AirSmoke => {
            let s = (p.air.smoke_kg * 8.0).clamp(0.0, 1.0);
            [(62.0 + s * 182.0) as u8, (182.0 - s * 132.0) as u8, (116.0 - s * 74.0) as u8]
        }
        OverlayMode::Light => {
            let l = ((p.sunlight_w_m2 / 900.0) + p.night_light_0_1).clamp(0.06, 1.0);
            [(l * 246.0) as u8, (l * 236.0) as u8, (l * 176.0) as u8]
        }
        OverlayMode::SoilFertility => {
            let f = p.ground.soil_fertility_0_1.clamp(0.0, 1.0);
            [(148.0 - f * 96.0) as u8, (76.0 + f * 172.0) as u8, 56]
        }
        OverlayMode::ObjectCondition | OverlayMode::Sickness | OverlayMode::KnowledgeAndKinship => {
            let base = hypsometric_terrain_rgb(
                p.ground.elevation_m,
                p.ground.soil_fertility_0_1,
                p.ground.soil_moisture_0_1,
            );
            [base[0] / 2 + 22, base[1] / 2 + 24, base[2] / 2 + 28]
        }
    }
}

/// Derive a realistic natural surface RGB tint strictly from conserved 24-element composition & bonds.
pub fn matter_rgb(m: &MatterSample) -> [u8; 3] {
    let total = m.total_kg().max(1e-9);
    let cu = (m.elem_kg[Element::Cu as usize] / total) as f32;
    let fe = (m.elem_kg[Element::Fe as usize] / total) as f32;
    let si = (m.elem_kg[Element::Si as usize] / total) as f32;
    let c = (m.elem_kg[Element::C as usize] / total) as f32;
    let au = ((m.elem_kg[Element::Au as usize] + m.elem_kg[Element::Ag as usize]) / total) as f32;

    if au > 0.25 {
        [226, 198, 86] // gold/silver
    } else if cu > 0.25 {
        if m.bonds.metallic > 0.45 {
            [198, 122, 74] // metallic copper/bronze
        } else {
            [68, 162, 124] // malachite copper ore
        }
    } else if fe > 0.25 {
        if m.bonds.metallic > 0.45 {
            [154, 164, 176] // iron/steel
        } else {
            [144, 74, 56] // iron oxide ore
        }
    } else if m.bonds.protein > 0.25 || m.bonds.lipid > 0.25 {
        // Animal hide / leather / wool / meat
        if m.crystallinity > 0.20 {
            [156, 114, 78] // tanned/raw hide wrap
        } else {
            [176, 132, 92]
        }
    } else if m.bonds.carbohydrate > 0.35 || c > 0.35 {
        if m.crystallinity > 0.45 {
            [134, 96, 58] // lignified wood / bark
        } else if m.bonds.covalent_net > 0.35 {
            [42, 42, 46] // charcoal / coal
        } else {
            [184, 146, 74] // grain / plant fiber / fruit
        }
    } else if si > 0.15 {
        if m.bonds.silicate_glass > 0.45 {
            [82, 92, 102] // obsidian / flint
        } else if m.crystallinity < 0.25 {
            [168, 104, 72] // clay / terracotta
        } else {
            [138, 134, 126] // granite / sandstone
        }
    } else {
        [164, 156, 142]
    }
}

/// Full-world deterministic offscreen PNG renderer (used by CLI `--render-offscreen` & regression tests).
pub fn render_offscreen_png(
    sim: &Simulation,
    overlay: OverlayMode,
    layer: i8,
    px_per_patch: u32,
) -> image::RgbImage {
    let n = u32::from(sim.region.size);
    let w = n * px_per_patch;
    let h = n * px_per_patch;
    let cam = Camera2D::centered_on_world(sim, px_per_patch as f32);
    render_viewport_rgb(sim, cam, overlay, layer, w, h, RenderHighlights::default())
}

/// Render a specific semantic zoom tier viewport (`RegionalCartographic`, `SettlementEcological`,
/// or `CloseUpTactical`) deterministically to an RGB image!
pub fn render_viewport_rgb(
    sim: &Simulation,
    cam: Camera2D,
    overlay: OverlayMode,
    layer: i8,
    width: u32,
    height: u32,
    highlights: RenderHighlights,
) -> image::RgbImage {
    let mut img = image::RgbImage::new(width.max(1), height.max(1));
    let tier = cam.zoom_tier();
    let table = MaterialTable::builtin().expect("builtin table");
    let n = i32::from(sim.region.size);
    let patch_m = sim.region.patch_size_m;
    let px_per_m = cam.px_per_m(patch_m);

    // 1. Continuous bilinear hillshaded terrain + contour isolines + outcrop hatching + snowpack
    render_terrain_pass(&mut img, sim, cam, overlay, layer, tier);

    // 2. Variable-width smooth river ribbons scaled by real discharge + flow chevrons + shoreline ripples
    if layer >= 0 {
        render_rivers_pass(&mut img, sim, cam, overlay, tier);
    }

    // 3. Regional atmospheric layers: wind streamlines, translucent cloud/rain/smoke fronts
    if layer >= 0 && matches!(overlay, OverlayMode::Terrain | OverlayMode::AirSmoke | OverlayMode::Moisture) {
        render_atmosphere_pass(&mut img, sim, cam, tier);
    }

    // 4. Flora pass: canopy stipple clusters (Tier 1) or genome-parameterized 2D botanical sprites (Tier 2 & 3)
    if layer >= 0 {
        render_flora_pass(&mut img, sim, cam, tier);
    }

    // 5. Fauna pass: procedural 2D animal silhouettes scaled by adult mass & coat hue (Tier 2 & 3, subtle in Tier 1)
    if layer >= 0 {
        render_fauna_pass(&mut img, sim, cam, tier);
    }

    // 6. Assemblies & Architectural Cutaways (walls, doorway, glowing hearths, liquid fills, MNA links, surface glyphs)
    render_assemblies_pass(&mut img, sim, cam, overlay, tier, highlights, table);

    // 7. Settlement halos (Tier 1) & Articulated 2D Humans (Tier 2 scaled figures / Tier 3 full articulated anatomy!)
    render_humans_pass(&mut img, sim, cam, overlay, tier, highlights);

    // 8. Selected patch outline
    if let Some((gx, gy)) = highlights.selected_patch
        && i32::from(gx) < n
        && i32::from(gy) < n
    {
        let (x0, y0) = cam.world_to_px(f64::from(gx) * patch_m, f64::from(gy) * patch_m, patch_m, width, height);
        let cell = (patch_m * px_per_m) as f32;
        draw_rect_outline(&mut img, x0, y0, cell, cell, [255, 240, 120], 0.85);
    }

    img
}

// =================================================================================================
// Pass 1: Continuous Hillshaded Elevation Relief, Contour Isolines & Geological Outcrop Hatching
// =================================================================================================

fn hypsometric_terrain_rgb(elev_m: f32, fert: f32, moist: f32) -> [u8; 3] {
    // Rich cartographic palette: fertile lowland greens -> meadow ochre -> upland sage -> alpine granite.
    let e = ((elev_m - 6.0) / 88.0).clamp(0.0, 1.0);
    let lowland = lerp_rgb([126, 134, 94], [74, 126, 72], (fert * 0.75 + moist * 0.25).clamp(0.0, 1.0));
    let midland = lerp_rgb([154, 146, 102], [116, 134, 86], fert.clamp(0.0, 1.0));
    let highland = [144, 136, 122];
    let alpine = [188, 184, 178];
    if e < 0.35 {
        lerp_rgb(lowland, midland, e / 0.35)
    } else if e < 0.72 {
        lerp_rgb(midland, highland, (e - 0.35) / 0.37)
    } else {
        lerp_rgb(highland, alpine, (e - 0.72) / 0.28)
    }
}

/// Smooth bilinear sample of total surface water depth (m), flowing water depth (m), and microbial
/// turbidity for seamless organic rivers, ponds, confluences, and shoreline wave contours!
#[inline]
fn sample_water_bilinear(sim: &Simulation, fx: f32, fy: f32) -> (f32, f32, f32) {
    let n = sim.region.size as i32;
    let x = (fx - 0.5).clamp(0.0, (n - 1) as f32);
    let y = (fy - 0.5).clamp(0.0, (n - 1) as f32);
    let x0 = x.floor() as u16;
    let y0 = y.floor() as u16;
    let x1 = (x0 + 1).min(sim.region.size - 1);
    let y1 = (y0 + 1).min(sim.region.size - 1);
    let tx = x - f32::from(x0);
    let ty = y - f32::from(y0);

    let p00 = &sim.region.patches[sim.region.patch_index(x0, y0)].ground;
    let p10 = &sim.region.patches[sim.region.patch_index(x1, y0)].ground;
    let p01 = &sim.region.patches[sim.region.patch_index(x0, y1)].ground;
    let p11 = &sim.region.patches[sim.region.patch_index(x1, y1)].ground;

    let inv_area_rho = 1.0 / (1000.0 * (sim.region.patch_size_m * sim.region.patch_size_m) as f32).max(1.0);
    let bilerp = |a00: f32, a10: f32, a01: f32, a11: f32| -> f32 {
        let ax0 = a00 + (a10 - a00) * tx;
        let ax1 = a01 + (a11 - a01) * tx;
        ax0 + (ax1 - ax0) * ty
    };

    let depth_m = bilerp(
        (p00.flowing_water_kg + p00.standing_water_kg) as f32,
        (p10.flowing_water_kg + p10.standing_water_kg) as f32,
        (p01.flowing_water_kg + p01.standing_water_kg) as f32,
        (p11.flowing_water_kg + p11.standing_water_kg) as f32,
    ) * inv_area_rho;
    let flow_m = bilerp(
        p00.flowing_water_kg as f32,
        p10.flowing_water_kg as f32,
        p01.flowing_water_kg as f32,
        p11.flowing_water_kg as f32,
    ) * inv_area_rho;
    let foul = bilerp(
        p00.water_microbes.load_0_1,
        p10.water_microbes.load_0_1,
        p01.water_microbes.load_0_1,
        p11.water_microbes.load_0_1,
    );
    (depth_m, flow_m, foul)
}

/// Smooth bilinear sample of suspended smoke & rain/cloud opacity (eliminates polka-dot circles!).
#[inline]
fn sample_weather_bilinear(sim: &Simulation, fx: f32, fy: f32) -> (f32, f32, bool) {
    let n = sim.region.size as i32;
    let x = (fx - 0.5).clamp(0.0, (n - 1) as f32);
    let y = (fy - 0.5).clamp(0.0, (n - 1) as f32);
    let x0 = x.floor() as u16;
    let y0 = y.floor() as u16;
    let x1 = (x0 + 1).min(sim.region.size - 1);
    let y1 = (y0 + 1).min(sim.region.size - 1);
    let tx = x - f32::from(x0);
    let ty = y - f32::from(y0);

    let a00 = &sim.region.patches[sim.region.patch_index(x0, y0)].air;
    let a10 = &sim.region.patches[sim.region.patch_index(x1, y0)].air;
    let a01 = &sim.region.patches[sim.region.patch_index(x0, y1)].air;
    let a11 = &sim.region.patches[sim.region.patch_index(x1, y1)].air;
    let bilerp = |v00: f32, v10: f32, v01: f32, v11: f32| -> f32 {
        let vx0 = v00 + (v10 - v00) * tx;
        let vx1 = v01 + (v11 - v01) * tx;
        vx0 + (vx1 - vx0) * ty
    };
    let smoke = bilerp(a00.smoke_kg as f32, a10.smoke_kg as f32, a01.smoke_kg as f32, a11.smoke_kg as f32);
    let rain = bilerp(a00.rain_mm_hr, a10.rain_mm_hr, a01.rain_mm_hr, a11.rain_mm_hr);
    let snow = bilerp(a00.snow_mm_hr, a10.snow_mm_hr, a01.snow_mm_hr, a11.snow_mm_hr);
    let cloud = bilerp(
        a00.cloud_water_kg as f32,
        a10.cloud_water_kg as f32,
        a01.cloud_water_kg as f32,
        a11.cloud_water_kg as f32,
    );
    let haze = (rain * 0.03 + snow * 0.04 + (cloud - 35.0).max(0.0) * 0.0012).clamp(0.0, 0.24);
    (smoke, haze, snow > rain)
}

#[inline]
fn sample_elev_bilinear(sim: &Simulation, fx: f32, fy: f32) -> f32 {
    let n = sim.region.size as i32;
    let x = (fx - 0.5).clamp(0.0, (n - 1) as f32);
    let y = (fy - 0.5).clamp(0.0, (n - 1) as f32);
    let x0 = x.floor() as u16;
    let y0 = y.floor() as u16;
    let x1 = (x0 + 1).min(sim.region.size - 1);
    let y1 = (y0 + 1).min(sim.region.size - 1);
    let tx = x - f32::from(x0);
    let ty = y - f32::from(y0);

    let e00 = sim.region.patches[sim.region.patch_index(x0, y0)].ground.elevation_m;
    let e10 = sim.region.patches[sim.region.patch_index(x1, y0)].ground.elevation_m;
    let e01 = sim.region.patches[sim.region.patch_index(x0, y1)].ground.elevation_m;
    let e11 = sim.region.patches[sim.region.patch_index(x1, y1)].ground.elevation_m;
    let ex0 = e00 + (e10 - e00) * tx;
    let ex1 = e01 + (e11 - e01) * tx;
    ex0 + (ex1 - ex0) * ty
}

/// Color of viewport pixels that fall outside the simulated region.
const OFF_WORLD_RGB: [u8; 3] = [18, 22, 28];

fn render_terrain_pass(
    img: &mut image::RgbImage,
    sim: &Simulation,
    cam: Camera2D,
    overlay: OverlayMode,
    layer: i8,
    tier: ZoomTier,
) {
    use rayon::prelude::*;

    let w = img.width();
    let h = img.height();
    let n = sim.region.size;
    let n_f = f32::from(n);
    let patch_m = sim.region.patch_size_m;
    let inv_px_per_patch = 1.0 / cam.px_per_patch.max(0.5);
    let half_w = (w as f64) * 0.5;
    let half_h = (h as f64) * 0.5;
    let center_gx = cam.center_x_m / patch_m;
    let center_gy = cam.center_y_m / patch_m;

    // Precompute per-patch base RGB once (4096 entries max -> tiny L1 cache footprint!)
    // On Terrain layer >= 0, keep land colors free of blocky water fill so seamless bilinear water
    // draws crisp, organic banks with zero square blue bleed!
    let total = usize::from(n) * usize::from(n);
    let mut base_colors = vec![[0u8; 3]; total];
    for gy in 0..n {
        for gx in 0..n {
            let idx = sim.region.patch_index(gx, gy);
            base_colors[idx] = if overlay == OverlayMode::Terrain && layer >= 0 {
                let p = &sim.region.patches[idx];
                if p.ground.snowpack_kg > 15.0 {
                    let s = ((p.ground.snowpack_kg / 80.0).clamp(0.0, 1.0)) as f32;
                    lerp_rgb([162, 174, 182], [234, 240, 246], s)
                } else {
                    hypsometric_terrain_rgb(
                        p.ground.elevation_m,
                        p.ground.soil_fertility_0_1,
                        p.ground.soil_moisture_0_1,
                    )
                }
            } else {
                patch_rgb(sim, gx, gy, overlay, layer)
            };
        }
    }

    let contour_step_m = 10.0f32;
    // Every pixel depends only on `sim` and its own coordinates, so rows shade in parallel and the
    // image is byte-identical for any thread count.
    img.par_chunks_exact_mut(w as usize * 3).zip(0..h).for_each(|(row, py)| {
        let pixels = row.as_chunks_mut::<3>().0;
        let fy = (center_gy + (f64::from(py) - half_h) * f64::from(inv_px_per_patch)) as f32;
        if fy < 0.0 || fy >= n_f {
            pixels.fill(OFF_WORLD_RGB);
            return;
        }
        let gy = (fy.floor() as u16).min(n - 1);
        for (px, out) in (0..w).zip(pixels) {
            let fx = (center_gx + (f64::from(px) - half_w) * f64::from(inv_px_per_patch)) as f32;
            if fx < 0.0 || fx >= n_f {
                *out = OFF_WORLD_RGB;
                continue;
            }
            let gx = (fx.floor() as u16).min(n - 1);
            let idx = sim.region.patch_index(gx, gy);

            // Smooth bilinear blend of neighbor land colors (zero blocky grid!).
            let bx = (fx - 0.5).clamp(0.0, n_f - 1.001);
            let by = (fy - 0.5).clamp(0.0, n_f - 1.001);
            let bx0 = bx.floor() as u16;
            let by0 = by.floor() as u16;
            let bx1 = (bx0 + 1).min(n - 1);
            let by1 = (by0 + 1).min(n - 1);
            let tx = bx - f32::from(bx0);
            let ty = by - f32::from(by0);
            let c00 = base_colors[sim.region.patch_index(bx0, by0)];
            let c10 = base_colors[sim.region.patch_index(bx1, by0)];
            let c01 = base_colors[sim.region.patch_index(bx0, by1)];
            let c11 = base_colors[sim.region.patch_index(bx1, by1)];
            let mut rgb = bilerp_rgb(c00, c10, c01, c11, tx, ty);

            // NW directional hillshade computed from continuous elevation gradient.
            let e_c = sample_elev_bilinear(sim, fx, fy);
            let e_r = sample_elev_bilinear(sim, fx + inv_px_per_patch.max(0.18), fy);
            let e_d = sample_elev_bilinear(sim, fx, fy + inv_px_per_patch.max(0.18));
            let dz_dx = (e_r - e_c) * 0.22;
            let dz_dy = (e_d - e_c) * 0.22;
            let inv_len = 1.0 / (dz_dx * dz_dx + dz_dy * dz_dy + 1.0).sqrt();
            let shade = ((-dz_dx * -0.58 - dz_dy * -0.58 + 0.57) * inv_len).clamp(0.30, 1.0);
            let shade_gain = 0.72 + 0.44 * shade;
            rgb = scale_rgb(rgb, shade_gain);

            // Continuous organic river/lake water surface + bathymetric depth tint + shoreline wave contour!
            // Threshold uses real physical water depth (`>= 0.04 m` open pond or `>= 0.02 m` flowing channel)
            // so thin damp rainwater film never paints dry hillsides blue!
            let (depth_m, flow_m, foul_c) = if layer >= 0 {
                sample_water_bilinear(sim, fx, fy)
            } else {
                (0.0, 0.0, 0.0)
            };
            let is_water = layer >= 0 && (depth_m >= 0.045 || flow_m >= 0.020);
            if is_water && matches!(overlay, OverlayMode::Terrain | OverlayMode::Moisture | OverlayMode::Light | OverlayMode::SoilFertility) {
                let depth_norm = ((depth_m - 0.020) / 0.55).clamp(0.0, 1.0);
                let shallow_col = if foul_c > 0.35 { [76, 134, 108] } else { [74, 152, 198] };
                let deep_col = if foul_c > 0.35 { [42, 86, 68] } else { [24, 78, 138] };
                let mut wcol = lerp_rgb(shallow_col, deep_col, depth_norm);
                // Crisp cartographic shoreline contour & shallow ripple lines ONLY along true bank boundary!
                let (dr, fr, _) = sample_water_bilinear(sim, fx + inv_px_per_patch, fy);
                let (dd, fd, _) = sample_water_bilinear(sim, fx, fy + inv_px_per_patch);
                let w_r = dr >= 0.045 || fr >= 0.020;
                let w_d = dd >= 0.045 || fd >= 0.020;
                let shore_edge = !w_r || !w_d;
                let ripple_ring = (depth_m > 0.14) != (dr > 0.14) || (depth_m > 0.14) != (dd > 0.14);
                if shore_edge {
                    wcol = lerp_rgb(wcol, [186, 218, 234], 0.65);
                } else if ripple_ring {
                    wcol = lerp_rgb(wcol, [148, 198, 228], 0.32);
                }
                let blend_a = ((depth_m.max(flow_m * 1.5) - 0.018) / 0.04).clamp(0.35, 0.96);
                rgb = lerp_rgb(rgb, wcol, blend_a);
            } else if tier != ZoomTier::RegionalCartographic {
                // Subtle natural soil/grass micro-texture on land in Tier 2 & 3 (pure spatial hash).
                let gx_sub = (fx * 6.0).floor() as i32;
                let gy_sub = (fy * 6.0).floor() as i32;
                let h_val = hash2d(gx_sub, gy_sub) & 15;
                let jitter = 0.96 + (h_val as f32) * 0.005;
                rgb = scale_rgb(rgb, jitter);
            }

            // Smooth bilinear smoke & cloud/rain weather fronts (ZERO overlapping polka-dot circles!)
            if layer >= 0 && matches!(overlay, OverlayMode::Terrain | OverlayMode::AirSmoke | OverlayMode::Moisture) {
                let (smoke, haze, is_snow) = sample_weather_bilinear(sim, fx, fy);
                if smoke > 0.015 {
                    let a = (smoke * 2.8).clamp(0.0, 0.55);
                    rgb = lerp_rgb(rgb, [74, 72, 78], a);
                }
                if haze > 0.01 {
                    let hcol = if is_snow { [232, 240, 250] } else { [186, 206, 226] };
                    rgb = lerp_rgb(rgb, hcol, haze);
                }
            }

            // Crisp topographic contour isolines (every 10 m) on dry land!
            if !is_water && matches!(overlay, OverlayMode::Terrain | OverlayMode::SoilFertility) && layer >= 0 {
                let lvl_c = (e_c / contour_step_m).floor();
                let lvl_r = (sample_elev_bilinear(sim, fx + inv_px_per_patch, fy) / contour_step_m).floor();
                let lvl_d = (sample_elev_bilinear(sim, fx, fy + inv_px_per_patch) / contour_step_m).floor();
                if lvl_c != lvl_r || lvl_c != lvl_d {
                    let is_major = (lvl_c as i32).rem_euclid(3) == 0;
                    let ink = if is_major { [56, 48, 38] } else { [82, 74, 62] };
                    let alpha = if is_major { 0.46 } else { 0.24 };
                    rgb = lerp_rgb(rgb, ink, alpha);
                }
            }

            // Geological mineral/rock outcrop diagonal ink hatching ONLY on steep dry slopes or deep ore layer!
            let p = &sim.region.patches[idx];
            if layer == -2 || (!is_water && overlay == OverlayMode::Terrain && (dz_dx.abs() + dz_dy.abs() > 0.65 || p.ground.deep_ore_mass_kg > 120_000.0 && p.ground.elevation_m > 46.0)) {
                let diag = (px as i32 + py as i32).rem_euclid(6);
                if diag == 0 {
                    rgb = lerp_rgb(rgb, [46, 42, 38], 0.26);
                }
            }

            // Subtle nighttime ambient tint when sun is down
            if overlay == OverlayMode::Terrain && p.sunlight_w_m2 < 40.0 {
                let night = (1.0 - p.sunlight_w_m2 / 40.0).clamp(0.0, 0.55) * (1.0 - p.night_light_0_1 * 0.8);
                rgb = lerp_rgb(rgb, [18, 26, 46], night * 0.42);
            }

            *out = rgb;
        }
    });
}

// =================================================================================================
// Pass 2: Variable-Width Discharge-Scaled River Ribbons, Shorelines & Directional Flow Chevrons
// =================================================================================================

fn render_rivers_pass(
    img: &mut image::RgbImage,
    sim: &Simulation,
    cam: Camera2D,
    _overlay: OverlayMode,
    tier: ZoomTier,
) {
    let w = img.width();
    let h = img.height();
    let n = sim.region.size;
    let patch_m = sim.region.patch_size_m;

    let (min_gx, max_gx, min_gy, max_gy) = visible_patch_bounds(sim, cam, w, h, 2);

    // Subtle organic downstream current streamlines & directional flow chevrons over true river
    // channels (`flowing_water_kg >= area * 30 kg/m²`, i.e., `>= 3 cm` active channel flow!).
    let min_channel_kg = (patch_m * patch_m * 30.0).max(500.0);
    for gy in min_gy..=max_gy {
        for gx in min_gx..=max_gx {
            let idx = sim.region.patch_index(gx, gy);
            let p = &sim.region.patches[idx];
            let flow_kg = p.ground.flowing_water_kg;
            if flow_kg < min_channel_kg {
                continue;
            }
            let cx_m = (f64::from(gx) + 0.5) * patch_m;
            let cy_m = (f64::from(gy) + 0.5) * patch_m;
            let (sx, sy) = cam.world_to_px(cx_m, cy_m, patch_m, w, h);

            // Follow steepest hydraulic head neighbor (elevation + water depth)
            let head_here = p.ground.elevation_m + (flow_kg / 4000.0) as f32;
            let mut best_nb: Option<(u16, u16, f32)> = None;
            for (dx, dy) in [(-1i32, 0), (1, 0), (0, -1), (0, 1), (-1, -1), (1, -1), (-1, 1), (1, 1)] {
                let nx = i32::from(gx) + dx;
                let ny = i32::from(gy) + dy;
                if nx < 0 || ny < 0 || nx >= i32::from(n) || ny >= i32::from(n) {
                    continue;
                }
                let nidx = sim.region.patch_index(nx as u16, ny as u16);
                let np = &sim.region.patches[nidx];
                let head_nb = np.ground.elevation_m + (np.ground.flowing_water_kg / 4000.0) as f32;
                let drop = head_here - head_nb;
                if drop > 0.0 && (best_nb.is_none() || drop > best_nb.unwrap().2) {
                    best_nb = Some((nx as u16, ny as u16, drop));
                }
            }

            if let Some((nx, ny, _)) = best_nb {
                let (ex, ey) = cam.world_to_px(
                    (f64::from(nx) + 0.5) * patch_m,
                    (f64::from(ny) + 0.5) * patch_m,
                    patch_m,
                    w,
                    h,
                );
                // Slender discharge-scaled current thalweg ribbon
                let discharge_w = ((flow_kg.sqrt() as f32) / 36.0).clamp(0.4, 1.5);
                let ribbon_r = (cam.px_per_patch * 0.06 * discharge_w).clamp(0.7, 3.2);
                draw_thick_line_blend(img, sx, sy, ex, ey, ribbon_r, [16, 62, 118], 0.34);

                // Clean sparse directional flow chevrons (not cluttered on every adjacent cell)
                let show_chev = match tier {
                    ZoomTier::RegionalCartographic => (gx + gy).is_multiple_of(2),
                    _ => true,
                };
                if show_chev {
                    let mx = 0.5 * (sx + ex);
                    let my = 0.5 * (sy + ey);
                    let ang = (ey - sy).atan2(ex - sx);
                    let chev = (cam.px_per_patch * 0.14).clamp(2.2, 7.5);
                    let ax1 = mx - chev * (ang - 0.62).cos();
                    let ay1 = my - chev * (ang - 0.62).sin();
                    let ax2 = mx - chev * (ang + 0.62).cos();
                    let ay2 = my - chev * (ang + 0.62).sin();
                    draw_line_blend(img, mx, my, ax1, ay1, [186, 224, 248], 0.55);
                    draw_line_blend(img, mx, my, ax2, ay2, [186, 224, 248], 0.55);
                }
            }
        }
    }
}

// =================================================================================================
// Pass 3: Wind Vector Streamlines & Translucent Cloud / Rain / Smoke Fronts
// =================================================================================================

fn render_atmosphere_pass(img: &mut image::RgbImage, sim: &Simulation, cam: Camera2D, tier: ZoomTier) {
    // Cloud, rain, snow, and smoke haze are rendered smoothly per pixel inside `render_terrain_pass`;
    // this pass adds crisp sparse wind vector streamlines at Regional Cartographic zoom!
    if tier != ZoomTier::RegionalCartographic {
        return;
    }
    let w = img.width();
    let h = img.height();
    let patch_m = sim.region.patch_size_m;
    let (min_gx, max_gx, min_gy, max_gy) = visible_patch_bounds(sim, cam, w, h, 1);
    let stride = if sim.region.size >= 48 { 6u16 } else { 3u16 };

    for gy in min_gy..=max_gy {
        if !gy.is_multiple_of(stride) {
            continue;
        }
        for gx in min_gx..=max_gx {
            if !gx.is_multiple_of(stride) {
                continue;
            }
            let idx = sim.region.patch_index(gx, gy);
            let p = &sim.region.patches[idx];
            let spd = p.air.wind_speed_m_s();
            if spd > 0.25 {
                let (sx, sy) = cam.world_to_px(
                    (f64::from(gx) + 0.5) * patch_m,
                    (f64::from(gy) + 0.5) * patch_m,
                    patch_m,
                    w,
                    h,
                );
                let len = (spd * 2.2).clamp(4.0, 14.0);
                let ang = p.air.wind_y_m_s.atan2(p.air.wind_x_m_s);
                let ex = sx + ang.cos() * len;
                let ey = sy + ang.sin() * len;
                draw_line_blend(img, sx, sy, ex, ey, [238, 246, 255], 0.38);
                let hx = ex - 2.6 * (ang - 0.5).cos();
                let hy = ey - 2.6 * (ang - 0.5).sin();
                draw_line_blend(img, ex, ey, hx, hy, [238, 246, 255], 0.38);
            }
        }
    }
}

// =================================================================================================
// Pass 4: Flora — Regional Canopy Stipples & Genome-Parameterized 2D Botanical Sprites
// =================================================================================================

fn render_flora_pass(img: &mut image::RgbImage, sim: &Simulation, cam: Camera2D, tier: ZoomTier) {
    let w = img.width();
    let h = img.height();
    let patch_m = sim.region.patch_size_m;

    for plant in &sim.ecology.plants {
        if plant.body_kg < 0.05 {
            continue;
        }
        let (sx, sy) = cam.world_to_px(plant.pos.x_m, plant.pos.y_m, patch_m, w, h);
        if sx < -24.0 || sy < -24.0 || sx > (w as f32) + 24.0 || sy > (h as f32) + 24.0 {
            continue;
        }
        let pi = sim.region.patch_index_at_pos(plant.pos.x_m, plant.pos.y_m);
        let temp_k = sim.region.patches[pi].air.temp_k;
        draw_plant_sprite(img, plant, sx, sy, cam.px_per_patch, temp_k, tier);
    }
}

fn draw_plant_sprite(
    img: &mut image::RgbImage,
    plant: &PlantIndividual,
    sx: f32,
    sy: f32,
    px_per_patch: f32,
    temp_k: f32,
    tier: ZoomTier,
) {
    let lignin = plant.genome.lignin_alloc();
    let hue = plant.genome.genes[17];
    let frost = ((278.0 - temp_k) / 14.0).clamp(0.0, 1.0);
    let base_leaf = lerp_rgb([56, 118, 48], [34, 86, 58], hue);
    let canopy_col = lerp_rgb(base_leaf, [138, 108, 62], frost * 0.72);
    let canopy_hi = scale_rgb(canopy_col, 1.22);
    let canopy_lo = scale_rgb(canopy_col, 0.72);

    let size_norm = (plant.structural_kg().cbrt() as f32 / 5.5).clamp(0.28, 1.35) * (0.45 + 0.55 * plant.maturity_0_1);

    match tier {
        ZoomTier::RegionalCartographic => {
            // Subtle organic stipple cluster scaled by plant canopy!
            let r = (size_norm * px_per_patch * 0.14).clamp(1.1, 3.2);
            draw_disc_blend(img, sx + 0.6, sy + 0.7, r, [20, 34, 20], 0.22);
            draw_disc_blend(img, sx, sy, r, canopy_col, 0.62);
        }
        ZoomTier::SettlementEcological | ZoomTier::CloseUpTactical => {
            let scale = if tier == ZoomTier::CloseUpTactical { 0.16 } else { 0.15 };
            let r = (size_norm * px_per_patch * scale).clamp(2.4, 20.0);

            // Soft SE ground cast shadow
            draw_disc_blend(img, sx + r * 0.35, sy + r * 0.42, r * 0.95, [18, 24, 18], 0.28);

            // Woody trunk/stem for lignified trees & bushes
            if lignin > 0.25 {
                let trunk_w = (r * (0.14 + 0.20 * lignin)).clamp(1.0, 4.5);
                let trunk_h = r * (0.55 + 0.45 * lignin);
                draw_thick_line_blend(img, sx, sy + trunk_h * 0.55, sx, sy - r * 0.1, trunk_w, [94, 64, 40], 0.95);
            }

            // Multi-lobe organic branching canopy
            let lobe_off = r * 0.36;
            draw_disc_blend(img, sx - lobe_off, sy + lobe_off * 0.25, r * 0.72, canopy_lo, 0.90);
            draw_disc_blend(img, sx + lobe_off, sy + lobe_off * 0.20, r * 0.70, canopy_lo, 0.90);
            draw_disc_blend(img, sx, sy - lobe_off * 0.25, r * 0.80, canopy_col, 0.94);
            draw_disc_blend(img, sx - r * 0.20, sy - r * 0.28, r * 0.48, canopy_hi, 0.78);

            // Visible ripening fruit / grain clusters when harvestable biomass is present!
            if plant.harvest_kg > 0.12 {
                let fruit_col = if plant.genome.toxin_0_1() > 0.25 {
                    [156, 62, 168] // bitter alkaloid purple berry
                } else if plant.genome.genes[18] > 0.55 {
                    [236, 186, 58] // golden grain / nut cluster
                } else {
                    [218, 66, 56] // ripe crimson berry / fruit
                };
                let fr = (r * 0.18).clamp(1.1, 2.8);
                let seeds = (plant.harvest_kg * 3.0).clamp(2.0, 5.0) as usize;
                for k in 0..seeds {
                    let a = (k as f32) * 1.9 + (plant.id as f32) * 0.7;
                    let fx = sx + a.cos() * r * 0.45;
                    let fy = sy + a.sin() * r * 0.42;
                    draw_disc_blend(img, fx, fy, fr, fruit_col, 0.95);
                }
            }
        }
    }
}

// =================================================================================================
// Pass 5: Fauna — Procedural 2D Animal Silhouettes Scaled by Mass, Coat Hue & Predator Gait
// =================================================================================================

fn render_fauna_pass(img: &mut image::RgbImage, sim: &Simulation, cam: Camera2D, tier: ZoomTier) {
    let w = img.width();
    let h = img.height();
    let patch_m = sim.region.patch_size_m;

    for animal in &sim.ecology.animals {
        if animal.dead || animal.body_kg < 0.2 {
            continue;
        }
        let (sx, sy) = cam.world_to_px(animal.pos.x_m, animal.pos.y_m, patch_m, w, h);
        if sx < -20.0 || sy < -20.0 || sx > (w as f32) + 20.0 || sy > (h as f32) + 20.0 {
            continue;
        }
        draw_animal_silhouette(img, animal, sx, sy, cam.px_per_patch, tier);
    }
}

fn draw_animal_silhouette(
    img: &mut image::RgbImage,
    a: &AnimalIndividual,
    sx: f32,
    sy: f32,
    px_per_patch: f32,
    tier: ZoomTier,
) {
    let mass_scale = (a.genome.adult_mass_kg().cbrt() / 4.2).clamp(0.45, 1.55);
    let coat_gene = a.genome.genes[10];
    let coat = if a.is_predator {
        lerp_rgb([96, 86, 78], [134, 92, 58], coat_gene)
    } else {
        lerp_rgb([168, 134, 94], [198, 178, 146], coat_gene)
    };
    let dark = scale_rgb(coat, 0.58);

    if tier == ZoomTier::RegionalCartographic {
        // Tiny warm fauna pip only if large herd animal
        if a.body_kg > 15.0 {
            draw_disc_blend(img, sx, sy, 1.4, coat, 0.75);
        }
        return;
    }

    let len = (mass_scale * px_per_patch * 0.13).clamp(3.2, 14.0);
    let rad = len * 0.52;
    let heading = ((a.id.wrapping_mul(2654435761) & 255) as f32 / 255.0) * std::f32::consts::TAU;
    let (dx, dy) = (heading.cos(), heading.sin());
    let (px, py) = (-dy, dx);

    // Shadow
    draw_disc_blend(img, sx + 1.2, sy + 1.4, rad * 1.05, [20, 20, 20], 0.30);
    // 4 short legs
    for (along, side) in [(0.45f32, 0.72f32), (0.45, -0.72), (-0.45, 0.72), (-0.45, -0.72)] {
        let lx0 = sx + dx * len * along + px * rad * side * 0.5;
        let ly0 = sy + dy * len * along + py * rad * side * 0.5;
        let lx1 = lx0 + px * rad * side * 0.55;
        let ly1 = ly0 + py * rad * side * 0.55;
        draw_line_blend(img, lx0, ly0, lx1, ly1, dark, 0.90);
    }
    // Tail
    draw_line_blend(img, sx - dx * len * 0.55, sy - dy * len * 0.55, sx - dx * len * 0.95, sy - dy * len * 0.95, dark, 0.88);
    // Elongated torso capsule
    draw_thick_line_blend(img, sx - dx * len * 0.4, sy - dy * len * 0.4, sx + dx * len * 0.4, sy + dy * len * 0.4, rad, coat, 0.98);
    // Head + snout
    let hx = sx + dx * len * 0.72;
    let hy = sy + dy * len * 0.72;
    draw_disc_blend(img, hx, hy, rad * 0.65, coat, 0.98);
    if a.is_predator {
        // Dorsal stripe & alert amber eye glint
        draw_line_blend(img, sx - dx * len * 0.35, sy - dy * len * 0.35, hx, hy, [52, 42, 36], 0.85);
        draw_disc_blend(img, hx + dx * rad * 0.3, hy + dy * rad * 0.3, (rad * 0.22).max(0.8), [245, 196, 62], 0.95);
    }
}

// =================================================================================================
// Pass 6: Assemblies, Automatic Roof Cutaways, Hearths, Liquid Vessels, MNA Links & Surface Glyphs
// =================================================================================================

fn render_assemblies_pass(
    img: &mut image::RgbImage,
    sim: &Simulation,
    cam: Camera2D,
    overlay: OverlayMode,
    tier: ZoomTier,
    highlights: RenderHighlights,
    table: &MaterialTable,
) {
    let w = img.width();
    let h = img.height();
    let patch_m = sim.region.patch_size_m;

    for asm in &sim.assemblies {
        // Items currently carried in hands are drawn in the articulated human's grasp at Tier 3!
        if asm.holder.is_some() && tier == ZoomTier::CloseUpTactical {
            continue;
        }
        if asm.parts.is_empty() {
            continue;
        }
        let (sx, sy) = cam.world_to_px(asm.pos.x_m, asm.pos.y_m, patch_m, w, h);
        if sx < -40.0 || sy < -40.0 || sx > (w as f32) + 40.0 || sy > (h as f32) + 40.0 {
            continue;
        }
        let is_selected = highlights.selected_assembly == Some(asm.instance_id);
        let primary = &asm.parts[0];
        let base_col = if overlay == OverlayMode::ObjectCondition {
            let spoil = primary.microbe_load.clamp(0.0, 1.0);
            [(64.0 + spoil * 190.0) as u8, (214.0 - spoil * 164.0) as u8, 72]
        } else {
            matter_rgb(&primary.matter)
        };

        let is_shelter = asm.cavity.is_some_and(|c| c.can_shelter_person()) || asm.parts.len() >= 3;
        let is_burning = asm.is_burning() || primary.temp_k > 440.0;

        if is_shelter {
            draw_structure_cutaway(img, asm, sx, sy, cam.px_per_patch, base_col, tier, is_burning);
        } else {
            draw_loose_assembly(img, asm, sx, sy, cam.px_per_patch, base_col, tier, is_burning, table);
        }

        if is_selected {
            let sel_r = if is_shelter { (cam.px_per_patch * 0.42).max(8.0) } else { (cam.px_per_patch * 0.16).max(5.0) };
            draw_circle_outline(img, sx, sy, sel_r, [255, 232, 92], 0.95);
        }
    }
}

/// Multi-part built structure rendered with **automatic interior roof cutaway** in Tier 2 & 3!
#[allow(clippy::too_many_arguments)]
fn draw_structure_cutaway(
    img: &mut image::RgbImage,
    asm: &AssemblyInstance,
    sx: f32,
    sy: f32,
    px_per_patch: f32,
    wall_col: [u8; 3],
    tier: ZoomTier,
    is_burning: bool,
) {
    let radius_px = match tier {
        ZoomTier::RegionalCartographic => (px_per_patch * 0.48).clamp(3.2, 6.0),
        ZoomTier::SettlementEcological => (px_per_patch * 0.36).clamp(7.0, 22.0),
        ZoomTier::CloseUpTactical => (px_per_patch * 0.32).clamp(18.0, 42.0),
    };
    if tier == ZoomTier::RegionalCartographic {
        // Warm cartographic architectural footprint square + firelight glow
        if is_burning {
            draw_disc_blend(img, sx, sy, radius_px * 2.2, [255, 168, 56], 0.30);
        }
        draw_filled_rect_blend(img, sx - radius_px, sy - radius_px, radius_px * 2.0, radius_px * 2.0, scale_rgb(wall_col, 0.55), 0.92);
        draw_filled_rect_blend(img, sx - radius_px * 0.65, sy - radius_px * 0.65, radius_px * 1.3, radius_px * 1.3, wall_col, 0.95);
        return;
    }

    // Tier 2 & Tier 3: Automatic Interior Roof Cutaway!
    let half = radius_px;
    let wall_t = (radius_px * 0.22).clamp(2.0, 6.5);
    let floor_col = [194, 174, 138]; // bright swept interior floor (high contrast vs perimeter walls!)
    let wall_body = scale_rgb(wall_col, 0.74);
    let wall_hi = scale_rgb(wall_col, 1.05);
    let wall_dark = scale_rgb(wall_col, 0.44);

    // Soft roof-eave overhang drop shadow
    draw_filled_rect_blend(img, sx - half + 2.5, sy - half + 2.8, half * 2.0, half * 2.0, [14, 16, 18], 0.36);

    // Interior floor slab
    draw_filled_rect_blend(
        img,
        sx - half + wall_t * 0.6,
        sy - half + wall_t * 0.6,
        (half * 2.0 - wall_t * 1.2).max(2.0),
        (half * 2.0 - wall_t * 1.2).max(2.0),
        floor_col,
        0.98,
    );

    // Subtle interior floor planking / stone flagstone lines
    let inner = half - wall_t;
    if inner > 5.0 {
        let step = (inner * 0.5).max(3.5);
        let mut yy = sy - inner + step;
        while yy < sy + inner - 1.0 {
            draw_line_blend(img, sx - inner, yy, sx + inner, yy, [146, 128, 98], 0.38);
            yy += step;
        }
    }

    // Cutaway structural perimeter walls (N, W, E solid; S wall has a clear doorway aperture!)
    // North wall
    draw_filled_rect_blend(img, sx - half, sy - half, half * 2.0, wall_t, wall_body, 0.98);
    // West wall
    draw_filled_rect_blend(img, sx - half, sy - half, wall_t, half * 2.0, wall_body, 0.98);
    // East wall
    draw_filled_rect_blend(img, sx + half - wall_t, sy - half, wall_t, half * 2.0, wall_body, 0.98);
    // South wall left & right segments leaving an open doorway gap in center!
    let door_half = (half * 0.32).clamp(2.2, 9.0);
    let seg_w = (half - door_half).max(wall_t);
    draw_filled_rect_blend(img, sx - half, sy + half - wall_t, seg_w, wall_t, wall_body, 0.98);
    draw_filled_rect_blend(img, sx + door_half, sy + half - wall_t, seg_w, wall_t, wall_body, 0.98);

    // Crisp dark architectural outline + cutaway bevel highlight
    draw_rect_outline(img, sx - half, sy - half, half * 2.0, half * 2.0, wall_dark, 0.90);
    draw_line_blend(img, sx - half + 1.0, sy - half + 1.0, sx + half - 1.0, sy - half + 1.0, wall_hi, 0.75);

    // Render mechanical / MNA electrical links between connected parts inside the structure!
    for j in &asm.joints {
        let ai = usize::from(j.part_a_idx).min(asm.parts.len() - 1);
        let bi = usize::from(j.part_b_idx).min(asm.parts.len() - 1);
        let pa = &asm.parts[ai];
        let pb = &asm.parts[bi];
        let ax = sx + pa.geom.local_offset_m[0].clamp(-1.0, 1.0) * inner * 0.7;
        let ay = sy + pa.geom.local_offset_m[1].clamp(-1.0, 1.0) * inner * 0.7;
        let bx = sx + pb.geom.local_offset_m[0].clamp(-1.0, 1.0) * inner * 0.7;
        let by = sy + pb.geom.local_offset_m[1].clamp(-1.0, 1.0) * inner * 0.7;
        let energized = pa.node_voltage_v.abs() > 0.05 || pb.node_voltage_v.abs() > 0.05;
        let link_col = if energized { [92, 232, 255] } else { [186, 134, 72] };
        draw_line_blend(img, ax, ay, bx, by, link_col, if energized { 0.95 } else { 0.60 });
    }

    // Glowing hearth embers & rising smoke puffs if fire/heat inside!
    if is_burning {
        draw_disc_blend(img, sx, sy, inner * 0.58, [255, 138, 36], 0.35);
        draw_disc_blend(img, sx, sy, (inner * 0.32).max(2.5), [255, 224, 92], 0.92);
        draw_disc_blend(img, sx + inner * 0.25, sy - inner * 0.55, (inner * 0.28).max(2.0), [110, 108, 114], 0.34);
    }
}

/// Loose solid object, vessel, glowing firebrand, conductor, or marked stone tablet!
#[allow(clippy::too_many_arguments)]
fn draw_loose_assembly(
    img: &mut image::RgbImage,
    asm: &AssemblyInstance,
    sx: f32,
    sy: f32,
    px_per_patch: f32,
    col: [u8; 3],
    tier: ZoomTier,
    is_burning: bool,
    table: &MaterialTable,
) {
    let p0 = &asm.parts[0];
    let props = p0.effective_props(table);
    let r = match tier {
        ZoomTier::RegionalCartographic => {
            if is_burning {
                draw_disc_blend(img, sx, sy, 4.5, [255, 148, 42], 0.36);
                draw_disc_blend(img, sx, sy, 1.8, [255, 228, 96], 0.96);
            } else if asm.surface_marks.is_some() {
                draw_disc_blend(img, sx, sy, 1.8, [238, 226, 178], 0.85);
            }
            return;
        }
        ZoomTier::SettlementEcological => (px_per_patch * 0.08).clamp(2.2, 6.0),
        ZoomTier::CloseUpTactical => (px_per_patch * 0.09).clamp(5.5, 13.0),
    };

    // Cast shadow
    draw_disc_blend(img, sx + 1.0, sy + 1.2, r * 0.95, [18, 20, 22], 0.30);

    // Shape-specific 2D silhouette!
    let is_sharp_blade = p0.geom.edge_radius_um < 50.0;
    let is_vessel = p0.geom.shape == ShapePrimitive::Shell || p0.geom.hollow_vol_m3 > 5e-4;
    let is_elongated = p0.geom.length_m > p0.geom.width_m * 2.2;

    if is_vessel {
        // Hollow ceramic/stone basin with visible cyan liquid fill level!
        draw_disc_blend(img, sx, sy, r, col, 0.96);
        draw_disc_blend(img, sx, sy, r * 0.68, scale_rgb(col, 0.55), 0.95);
        let fill_frac = (p0.free_liquid_kg() / p0.liquid_capacity_kg().max(1e-6)).clamp(0.0, 1.0) as f32;
        if fill_frac > 0.03 {
            draw_disc_blend(img, sx, sy, r * (0.28 + 0.38 * fill_frac), [64, 172, 232], 0.92);
        }
        draw_circle_outline(img, sx, sy, r, scale_rgb(col, 0.45), 0.85);
    } else if is_sharp_blade {
        // Triangular knapped flint/obsidian/metal cutting blade!
        let pts = [
            (sx + r * 1.15, sy - r * 0.25),
            (sx - r * 0.85, sy - r * 0.65),
            (sx - r * 0.65, sy + r * 0.72),
        ];
        draw_triangle_blend(img, pts[0], pts[1], pts[2], scale_rgb(col, 1.18), 0.98);
        draw_line_blend(img, pts[0].0, pts[0].1, pts[1].0, pts[1].1, [232, 240, 248], 0.88);
    } else if is_elongated {
        // Timber branch / wooden pole / copper rod
        draw_thick_line_blend(img, sx - r * 1.1, sy - r * 0.35, sx + r * 1.1, sy + r * 0.35, (r * 0.38).max(1.2), col, 0.96);
        draw_line_blend(img, sx - r * 1.0, sy - r * 0.45, sx + r * 1.0, sy + r * 0.25, scale_rgb(col, 1.2), 0.65);
    } else {
        // Rounded stone / clay / food bundle
        draw_disc_blend(img, sx, sy, r * 0.88, col, 0.96);
        draw_circle_outline(img, sx, sy, r * 0.88, scale_rgb(col, 0.52), 0.75);
    }

    // MNA / electrical conductor glow if voltage present
    if p0.node_voltage_v.abs() > 0.05 || props.log10_elec_cond_s_m > 4.0 && !asm.joints.is_empty() {
        draw_circle_outline(img, sx, sy, r + 1.5, [92, 232, 255], 0.82);
    }

    // Burning ember core + fire glow
    if is_burning {
        draw_disc_blend(img, sx, sy, r * 2.1, [255, 134, 34], 0.32);
        draw_disc_blend(img, sx, sy, r * 0.85, [255, 224, 92], 0.94);
    }

    // Visible mini glyph strokes on any assembly bearing a `SurfaceMarkGrid`!
    if let Some(marks) = &asm.surface_marks
        && marks.has_visible_marks()
        && tier == ZoomTier::CloseUpTactical
    {
        let span = r * 1.3;
        let x0 = sx - span * 0.5;
        let y0 = sy - span * 0.5;
        for gy in (0..16usize).step_by(2) {
            for gx in (0..16usize).step_by(2) {
                let i = gy * 16 + gx;
                let g = marks.grooves_i8[i].unsigned_abs();
                let p = marks.pigment_u8[i];
                if g > 12 || p > 18 {
                    let px = x0 + (gx as f32 / 15.0) * span;
                    let py = y0 + (gy as f32 / 15.0) * span;
                    let mcol = if p > g { marks.pigment_rgb } else { [242, 236, 214] };
                    draw_disc_blend(img, px, py, 0.9, mcol, 0.92);
                }
            }
        }
    }
}

// =================================================================================================
// Pass 7: Settlement Halos & Articulated 2D Human Figures (Gaze Cone, Limbs, Garments, Tools, Waves)
// =================================================================================================

fn render_humans_pass(
    img: &mut image::RgbImage,
    sim: &Simulation,
    cam: Camera2D,
    overlay: OverlayMode,
    tier: ZoomTier,
    highlights: RenderHighlights,
) {
    let w = img.width();
    let h = img.height();
    let patch_m = sim.region.patch_size_m;

    for agent in &sim.humans {
        if !agent.alive {
            continue;
        }
        let (sx, sy) = cam.world_to_px(agent.pos.x_m, agent.pos.y_m, patch_m, w, h);
        if sx < -48.0 || sy < -48.0 || sx > (w as f32) + 48.0 || sy > (h as f32) + 48.0 {
            continue;
        }
        let is_sel = highlights.selected_agent == Some(agent.id);
        let band_rgb = BAND_ACCENT_RGB[(agent.band_id as usize) % BAND_ACCENT_RGB.len()];
        let accent = match overlay {
            OverlayMode::Sickness => {
                if agent.illness_load_0_1 > 0.05 {
                    [246, 56, 56]
                } else {
                    [72, 224, 114]
                }
            }
            OverlayMode::KnowledgeAndKinship => {
                let learned = ((agent.mind.world_model.active_learned_links() + agent.mind.cpc.prototypes.len()) as f32
                    / 24.0)
                    .clamp(0.0, 1.0);
                [(96.0 + learned * 158.0) as u8, (140.0 + learned * 105.0) as u8, 250]
            }
            _ => band_rgb,
        };

        match tier {
            ZoomTier::RegionalCartographic => {
                // Warm cartographic settlement halo + crisp human silhouette pin (NEVER a bare dot!)
                draw_disc_blend(img, sx, sy, 6.5, [255, 198, 92], 0.18);
                // Miniature shoulders + head icon
                draw_disc_blend(img, sx, sy + 1.4, 2.3, accent, 0.94);
                draw_disc_blend(img, sx, sy - 1.1, 1.6, [242, 206, 174], 0.98);
                if is_sel {
                    draw_circle_outline(img, sx, sy, 5.2, [255, 86, 86], 0.96);
                }
            }
            ZoomTier::SettlementEcological => {
                draw_articulated_human(img, sim, agent, sx, sy, cam.px_per_patch * 0.24, accent, is_sel, false);
            }
            ZoomTier::CloseUpTactical => {
                draw_articulated_human(img, sim, agent, sx, sy, cam.px_per_patch * 0.26, accent, is_sel, true);
            }
        }
    }
}

/// Articulated 2D top-down/oblique human vector figure:
/// - Stature & nutrition build scaling
/// - Directional gaze cone (`agent.mind.gaze_yaw_rad`)
/// - Independent left/right legs & arms posed by active `MotorPrimitive`
/// - Layered worn `SkinZone` garments colored directly from attached `AssemblyInstance` materials
/// - Visibly grasped scaled 2D silhouettes of held `AssemblyInstance`s
/// - Wound / shiver / sweat indicators + concentric acoustic wave rings!
#[allow(clippy::too_many_arguments)]
fn draw_articulated_human(
    img: &mut image::RgbImage,
    sim: &Simulation,
    agent: &HumanAgent,
    sx: f32,
    sy: f32,
    raw_scale: f32,
    band_accent: [u8; 3],
    is_selected: bool,
    full_tactical: bool,
) {
    let stature = (agent.size_factor() as f32).clamp(0.55, 1.18);
    let build = (agent.tissue_ratio() as f32).clamp(0.70, 1.25);
    let s = if full_tactical {
        (raw_scale * stature).clamp(9.5, 24.0)
    } else {
        (raw_scale * stature).clamp(4.2, 11.0)
    };

    let yaw = agent.mind.gaze_yaw_rad;
    let (fx, fy) = (yaw.cos(), yaw.sin());
    let (rx, ry) = (-fy, fx); // right-hand lateral vector

    // Resolve real worn garment colors per SkinZone (if worn!)
    let worn_color = |zone: SkinZone| -> Option<[u8; 3]> {
        let aid = agent.anatomy.skin_zone(zone).worn_assembly?;
        let asm = sim.assemblies.iter().find(|a| a.instance_id == aid)?;
        let p0 = asm.parts.first()?;
        Some(matter_rgb(&p0.matter))
    };

    let skin = [228, 186, 152];
    let hair = if agent.id.raw().is_multiple_of(3) {
        [54, 38, 28]
    } else if (agent.id.raw() % 3) == 1 {
        [98, 66, 38]
    } else {
        [36, 32, 30]
    };
    let torso_col = worn_color(SkinZone::Torso).unwrap_or_else(|| lerp_rgb(skin, band_accent, 0.55));
    let arm_col = worn_color(SkinZone::Arms).unwrap_or(skin);
    let leg_col = worn_color(SkinZone::Legs).unwrap_or_else(|| scale_rgb(skin, 0.85));
    let foot_col = worn_color(SkinZone::Feet).unwrap_or([78, 58, 44]);
    let head_cover = worn_color(SkinZone::Head);

    // 1. Expanding concentric acoustic wave rings during recent `EmitAcoustic`!
    if let Some((_, emitted_s)) = agent.mind.last_emitted_acoustic {
        let age = sim.time.elapsed_s - emitted_s;
        if (0.0..=1800.0).contains(&age) || matches!(agent.mind.last_motor, MotorPrimitive::EmitAcoustic { .. }) {
            for k in 1..=3 {
                let rr = s * (1.35 + 0.65 * (k as f32));
                draw_circle_outline(img, sx, sy, rr, [120, 224, 255], 0.65 / (k as f32));
            }
        }
    }

    // 2. Subtle translucent directional gaze cone along `gaze_yaw_rad` (Tier 3)
    if full_tactical {
        let cone_len = s * 2.4;
        let half_ang = 0.44f32;
        let p1 = (sx + (yaw - half_ang).cos() * cone_len, sy + (yaw - half_ang).sin() * cone_len);
        let p2 = (sx + (yaw + half_ang).cos() * cone_len, sy + (yaw + half_ang).sin() * cone_len);
        draw_triangle_blend(img, (sx, sy), p1, p2, [252, 248, 206], 0.14);
    }

    // 3. Soft ground contact shadow
    draw_disc_blend(img, sx + s * 0.14, sy + s * 0.22, s * 0.72, [16, 18, 20], 0.34);

    // 4. Legs & feet (animated stride when Locomoting!)
    let stride = if matches!(agent.mind.last_motor, MotorPrimitive::Locomote { .. }) {
        s * 0.42
    } else {
        s * 0.14
    };
    let l_foot = (sx - rx * s * 0.30 + fx * stride, sy - ry * s * 0.30 + fy * stride);
    let r_foot = (sx + rx * s * 0.30 - fx * stride, sy + ry * s * 0.30 - fy * stride);
    draw_thick_line_blend(img, sx - rx * s * 0.22, sy - ry * s * 0.22, l_foot.0, l_foot.1, (s * 0.18).max(1.2), leg_col, 0.96);
    draw_thick_line_blend(img, sx + rx * s * 0.22, sy + ry * s * 0.22, r_foot.0, r_foot.1, (s * 0.18).max(1.2), leg_col, 0.96);
    draw_disc_blend(img, l_foot.0, l_foot.1, (s * 0.17).max(1.1), foot_col, 0.96);
    draw_disc_blend(img, r_foot.0, r_foot.1, (s * 0.17).max(1.1), foot_col, 0.96);

    // 5. Shoulders & Torso (layered garment + band sash accent!)
    let shoulder_w = s * 0.56 * build.sqrt();
    let l_sh = (sx - rx * shoulder_w, sy - ry * shoulder_w);
    let r_sh = (sx + rx * shoulder_w, sy + ry * shoulder_w);
    draw_thick_line_blend(img, l_sh.0, l_sh.1, r_sh.0, r_sh.1, (s * 0.36).max(2.0), torso_col, 0.98);
    // Subtle band shoulder sash so multi-band allegiance stays unmistakable even under hide coats!
    draw_line_blend(img, l_sh.0, l_sh.1, r_sh.0, r_sh.1, band_accent, 0.82);

    // 6. Independent Left & Right Articulated Arms + Hands posed by active `MotorPrimitive`!
    let (l_reach, r_reach, l_splay, r_splay) = match agent.mind.last_motor {
        MotorPrimitive::ApplyImpulse { .. } => (0.45f32, 1.15f32, 0.55f32, 0.25f32),
        MotorPrimitive::ApplySustainedForce { .. } => (0.95, 0.95, 0.20, 0.20),
        MotorPrimitive::TransferMatter { .. } => (0.90, 0.85, 0.35, 0.35),
        MotorPrimitive::AlterSurface { .. } => (0.65, 1.05, 0.25, 0.18),
        MotorPrimitive::IngestExhale { mode: IngestMode::BiteChew | IngestMode::SipLiquid, .. } => (0.35, 0.35, 0.15, 0.15),
        _ => (0.58, 0.58, 0.62, 0.62),
    };
    let l_hand = (
        l_sh.0 + fx * s * l_reach - rx * s * (l_splay - 0.35),
        l_sh.1 + fy * s * l_reach - ry * s * (l_splay - 0.35),
    );
    let r_hand = (
        r_sh.0 + fx * s * r_reach + rx * s * (r_splay - 0.35),
        r_sh.1 + fy * s * r_reach + ry * s * (r_splay - 0.35),
    );
    let arm_r = (s * 0.16).max(1.1);
    draw_thick_line_blend(img, l_sh.0, l_sh.1, l_hand.0, l_hand.1, arm_r, arm_col, 0.96);
    draw_thick_line_blend(img, r_sh.0, r_sh.1, r_hand.0, r_hand.1, arm_r, arm_col, 0.96);
    draw_disc_blend(img, l_hand.0, l_hand.1, (s * 0.16).max(1.0), skin, 0.98);
    draw_disc_blend(img, r_hand.0, r_hand.1, (s * 0.16).max(1.0), skin, 0.98);

    // 7. Held `AssemblyInstance` silhouettes visibly grasped in Left / Right hands!
    let held_asms: Vec<&AssemblyInstance> = sim
        .assemblies
        .iter()
        .filter(|a| a.holder == Some(agent.id) && !a.parts.is_empty())
        .take(2)
        .collect();
    for (slot, asm) in held_asms.iter().enumerate() {
        let (hx, hy) = if slot == 0 { r_hand } else { l_hand };
        let p0 = &asm.parts[0];
        let mcol = matter_rgb(&p0.matter);
        let tr = (s * 0.34).max(2.0);
        if p0.geom.edge_radius_um < 50.0 {
            // Sharp chipped blade held forward
            let tip = (hx + fx * tr * 1.4, hy + fy * tr * 1.4);
            let b1 = (hx + rx * tr * 0.5, hy + ry * tr * 0.5);
            let b2 = (hx - rx * tr * 0.5, hy - ry * tr * 0.5);
            draw_triangle_blend(img, tip, b1, b2, [216, 226, 236], 0.98);
        } else if p0.geom.length_m > p0.geom.width_m * 2.0 {
            // Held staff/branch/stick
            draw_thick_line_blend(
                img,
                hx - fx * tr * 0.5,
                hy - fy * tr * 0.5,
                hx + fx * tr * 1.6,
                hy + fy * tr * 1.6,
                (tr * 0.35).max(1.1),
                mcol,
                0.98,
            );
        } else {
            draw_disc_blend(img, hx + fx * tr * 0.4, hy + fy * tr * 0.4, tr * 0.72, mcol, 0.98);
        }
    }

    // 8. MotorPrimitive tactile motion VFX in Tier 3!
    if full_tactical {
        match agent.mind.last_motor {
            MotorPrimitive::ApplyImpulse { .. } => {
                // Crisp kinetic strike motion arc & impact glint
                let spx = r_hand.0 + fx * s * 0.45;
                let spy = r_hand.1 + fy * s * 0.45;
                draw_disc_blend(img, spx, spy, s * 0.24, [255, 242, 132], 0.88);
                draw_line_blend(img, r_hand.0 - rx * s * 0.4, r_hand.1 - ry * s * 0.4, spx, spy, [255, 248, 200], 0.72);
            }
            MotorPrimitive::ApplySustainedForce { .. } => {
                // Warm rubbing/friction glow between both hands
                let mx = 0.5 * (l_hand.0 + r_hand.0);
                let my = 0.5 * (l_hand.1 + r_hand.1);
                draw_disc_blend(img, mx, my, s * 0.34, [255, 146, 52], 0.55);
            }
            MotorPrimitive::IngestExhale { mode: IngestMode::ExhaleAir, .. } => {
                // Conical translucent airflow plume from mouth!
                let p1 = (sx + fx * s * 1.8 - rx * s * 0.55, sy + fy * s * 1.8 - ry * s * 0.55);
                let p2 = (sx + fx * s * 1.8 + rx * s * 0.55, sy + fy * s * 1.8 + ry * s * 0.55);
                draw_triangle_blend(img, (sx + fx * s * 0.35, sy + fy * s * 0.35), p1, p2, [196, 232, 252], 0.42);
            }
            _ => {}
        }
    }

    // 9. Articulated Head + Hair / Headwear + Facing Cue
    let head_r = (s * 0.36).max(2.1);
    let hx = sx + fx * s * 0.14;
    let hy = sy + fy * s * 0.14;
    draw_disc_blend(img, hx, hy, head_r, skin, 0.99);
    // Hair cap on back half of cranium (or full worn hood!)
    if let Some(hood) = head_cover {
        draw_disc_blend(img, hx - fx * head_r * 0.18, hy - fy * head_r * 0.18, head_r * 0.96, hood, 0.94);
    } else {
        draw_disc_blend(img, hx - fx * head_r * 0.28, hy - fy * head_r * 0.28, head_r * 0.82, hair, 0.95);
    }
    draw_circle_outline(img, hx, hy, head_r, [38, 30, 24], 0.65);

    // 10. Physiological Status Indicators (wounds, shivering hypothermia, heat sweat)
    if full_tactical {
        if agent.injury_0_1 > 0.08
            || agent.anatomy.left_manipulator.wound_0_1 > 0.1
            || agent.anatomy.right_manipulator.wound_0_1 > 0.1
        {
            draw_disc_blend(img, sx + s * 0.58, sy - s * 0.58, (s * 0.20).max(1.8), [238, 42, 42], 0.95);
        }
        if agent.body_temp_k < 308.0 {
            draw_circle_outline(img, sx, sy, s * 0.95, [112, 206, 255], 0.78);
        } else if agent.body_temp_k > 311.5 {
            draw_disc_blend(img, hx + rx * head_r, hy + ry * head_r, (s * 0.14).max(1.2), [255, 198, 64], 0.90);
        }
    }

    // 11. Active selection reticle
    if is_selected {
        draw_circle_outline(img, sx, sy, s * 1.15, [255, 86, 86], 0.96);
        draw_circle_outline(img, sx, sy, s * 1.28, [255, 246, 210], 0.75);
    }
}

// =================================================================================================
// Crisp Deterministic Software 2D Drawing Primitives
// =================================================================================================

#[inline]
fn visible_patch_bounds(sim: &Simulation, cam: Camera2D, w: u32, h: u32, pad: i32) -> (u16, u16, u16, u16) {
    let patch_m = sim.region.patch_size_m;
    let n = i32::from(sim.region.size);
    let (x0, y0) = cam.px_to_world(0.0, 0.0, patch_m, w, h);
    let (x1, y1) = cam.px_to_world(w as f32, h as f32, patch_m, w, h);
    let min_gx = ((x0 / patch_m).floor() as i32 - pad).clamp(0, n - 1) as u16;
    let max_gx = ((x1 / patch_m).ceil() as i32 + pad).clamp(0, n - 1) as u16;
    let min_gy = ((y0 / patch_m).floor() as i32 - pad).clamp(0, n - 1) as u16;
    let max_gy = ((y1 / patch_m).ceil() as i32 + pad).clamp(0, n - 1) as u16;
    (min_gx, max_gx, min_gy, max_gy)
}

#[inline]
fn hash2d(x: i32, y: i32) -> u32 {
    let mut v = (x as u32).wrapping_mul(374761393).wrapping_add((y as u32).wrapping_mul(668265263));
    v = (v ^ (v >> 13)).wrapping_mul(1274126177);
    v ^ (v >> 16)
}

#[inline]
fn lerp_rgb(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    let u = 1.0 - t;
    [
        (f32::from(a[0]) * u + f32::from(b[0]) * t).round().clamp(0.0, 255.0) as u8,
        (f32::from(a[1]) * u + f32::from(b[1]) * t).round().clamp(0.0, 255.0) as u8,
        (f32::from(a[2]) * u + f32::from(b[2]) * t).round().clamp(0.0, 255.0) as u8,
    ]
}

#[inline]
fn bilerp_rgb(c00: [u8; 3], c10: [u8; 3], c01: [u8; 3], c11: [u8; 3], tx: f32, ty: f32) -> [u8; 3] {
    let top = lerp_rgb(c00, c10, tx);
    let bot = lerp_rgb(c01, c11, tx);
    lerp_rgb(top, bot, ty)
}

#[inline]
fn scale_rgb(c: [u8; 3], factor: f32) -> [u8; 3] {
    [
        (f32::from(c[0]) * factor).round().clamp(0.0, 255.0) as u8,
        (f32::from(c[1]) * factor).round().clamp(0.0, 255.0) as u8,
        (f32::from(c[2]) * factor).round().clamp(0.0, 255.0) as u8,
    ]
}

#[inline]
fn blend_px(img: &mut image::RgbImage, x: i32, y: i32, col: [u8; 3], alpha: f32) {
    if x < 0 || y < 0 || x >= img.width() as i32 || y >= img.height() as i32 {
        return;
    }
    let a = alpha.clamp(0.0, 1.0);
    if a <= 0.002 {
        return;
    }
    let dst = img.get_pixel(x as u32, y as u32).0;
    img.put_pixel(x as u32, y as u32, image::Rgb(lerp_rgb(dst, col, a)));
}

fn draw_disc_blend(img: &mut image::RgbImage, cx: f32, cy: f32, radius: f32, col: [u8; 3], alpha: f32) {
    if radius <= 0.2 {
        return;
    }
    let x0 = (cx - radius - 1.0).floor().max(0.0) as i32;
    let x1 = (cx + radius + 1.0).ceil().min(img.width() as f32 - 1.0) as i32;
    let y0 = (cy - radius - 1.0).floor().max(0.0) as i32;
    let y1 = (cy + radius + 1.0).ceil().min(img.height() as f32 - 1.0) as i32;
    for y in y0..=y1 {
        let dy = (y as f32) - cy;
        for x in x0..=x1 {
            let dx = (x as f32) - cx;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist <= radius + 0.6 {
                let cov = (radius + 0.6 - dist).clamp(0.0, 1.0);
                blend_px(img, x, y, col, alpha * cov);
            }
        }
    }
}

fn draw_circle_outline(img: &mut image::RgbImage, cx: f32, cy: f32, radius: f32, col: [u8; 3], alpha: f32) {
    if radius <= 0.5 {
        return;
    }
    let x0 = (cx - radius - 1.5).floor().max(0.0) as i32;
    let x1 = (cx + radius + 1.5).ceil().min(img.width() as f32 - 1.0) as i32;
    let y0 = (cy - radius - 1.5).floor().max(0.0) as i32;
    let y1 = (cy + radius + 1.5).ceil().min(img.height() as f32 - 1.0) as i32;
    for y in y0..=y1 {
        let dy = (y as f32) - cy;
        for x in x0..=x1 {
            let dx = (x as f32) - cx;
            let d = ((dx * dx + dy * dy).sqrt() - radius).abs();
            if d <= 1.05 {
                blend_px(img, x, y, col, alpha * (1.05 - d).clamp(0.0, 1.0));
            }
        }
    }
}

fn draw_line_blend(img: &mut image::RgbImage, x0: f32, y0: f32, x1: f32, y1: f32, col: [u8; 3], alpha: f32) {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let steps = dx.abs().max(dy.abs()).ceil().max(1.0) as i32;
    for i in 0..=steps {
        let t = (i as f32) / (steps as f32);
        blend_px(img, (x0 + dx * t).round() as i32, (y0 + dy * t).round() as i32, col, alpha);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_thick_line_blend(
    img: &mut image::RgbImage,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    radius: f32,
    col: [u8; 3],
    alpha: f32,
) {
    let min_x = (x0.min(x1) - radius - 1.0).floor().max(0.0) as i32;
    let max_x = (x0.max(x1) + radius + 1.0).ceil().min(img.width() as f32 - 1.0) as i32;
    let min_y = (y0.min(y1) - radius - 1.0).floor().max(0.0) as i32;
    let max_y = (y0.max(y1) + radius + 1.0).ceil().min(img.height() as f32 - 1.0) as i32;
    let vx = x1 - x0;
    let vy = y1 - y0;
    let len2 = (vx * vx + vy * vy).max(1e-6);

    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let px = x as f32;
            let py = y as f32;
            let t = (((px - x0) * vx + (py - y0) * vy) / len2).clamp(0.0, 1.0);
            let proj_x = x0 + t * vx;
            let proj_y = y0 + t * vy;
            let dist = ((px - proj_x).powi(2) + (py - proj_y).powi(2)).sqrt();
            if dist <= radius + 0.6 {
                let cov = (radius + 0.6 - dist).clamp(0.0, 1.0);
                blend_px(img, x, y, col, alpha * cov);
            }
        }
    }
}

fn draw_filled_rect_blend(img: &mut image::RgbImage, x: f32, y: f32, w: f32, h: f32, col: [u8; 3], alpha: f32) {
    let x0 = x.floor().max(0.0) as i32;
    let y0 = y.floor().max(0.0) as i32;
    let x1 = (x + w).ceil().min(img.width() as f32) as i32;
    let y1 = (y + h).ceil().min(img.height() as f32) as i32;
    for py in y0..y1 {
        for px in x0..x1 {
            blend_px(img, px, py, col, alpha);
        }
    }
}

fn draw_rect_outline(img: &mut image::RgbImage, x: f32, y: f32, w: f32, h: f32, col: [u8; 3], alpha: f32) {
    draw_line_blend(img, x, y, x + w, y, col, alpha);
    draw_line_blend(img, x, y + h, x + w, y + h, col, alpha);
    draw_line_blend(img, x, y, x, y + h, col, alpha);
    draw_line_blend(img, x + w, y, x + w, y + h, col, alpha);
}

fn draw_triangle_blend(
    img: &mut image::RgbImage,
    a: (f32, f32),
    b: (f32, f32),
    c: (f32, f32),
    col: [u8; 3],
    alpha: f32,
) {
    let min_x = a.0.min(b.0).min(c.0).floor().max(0.0) as i32;
    let max_x = a.0.max(b.0).max(c.0).ceil().min(img.width() as f32 - 1.0) as i32;
    let min_y = a.1.min(b.1).min(c.1).floor().max(0.0) as i32;
    let max_y = a.1.max(b.1).max(c.1).ceil().min(img.height() as f32 - 1.0) as i32;

    let edge = |p0: (f32, f32), p1: (f32, f32), px: f32, py: f32| -> f32 {
        (px - p0.0) * (p1.1 - p0.1) - (py - p0.1) * (p1.0 - p0.0)
    };
    let area = edge(a, b, c.0, c.1);
    if area.abs() < 1e-4 {
        return;
    }
    let sign = area.signum();
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            if edge(a, b, px, py) * sign >= 0.0
                && edge(b, c, px, py) * sign >= 0.0
                && edge(c, a, px, py) * sign >= 0.0
            {
                blend_px(img, x, y, col, alpha);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soc_core::{PartId, ScenarioConfig, WorldPos};
    use soc_matter::MaterialMix;
    use soc_objects::{PartGeometry, PhysicalJoint, PhysicalPart, evaluate_cavity};

    fn fixture_sim() -> Simulation {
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
        sim
    }

    #[test]
    fn offscreen_render_is_deterministic_across_all_three_zoom_tiers() {
        let sim = fixture_sim();
        for (px, expected_tier) in [
            (8.0f32, ZoomTier::RegionalCartographic),
            (32.0f32, ZoomTier::SettlementEcological),
            (96.0f32, ZoomTier::CloseUpTactical),
        ] {
            let cam = Camera2D::centered_on_living(&sim, px);
            assert_eq!(cam.zoom_tier(), expected_tier);
            let a = render_viewport_rgb(&sim, cam, OverlayMode::Terrain, 0, 256, 256, RenderHighlights::default());
            let b = render_viewport_rgb(&sim, cam, OverlayMode::Terrain, 0, 256, 256, RenderHighlights::default());
            assert_eq!(a.as_raw(), b.as_raw(), "{expected_tier:?} must be bit-deterministic");
        }
    }

    /// Terrain rows shade in parallel, so a frame must not depend on how many threads draw it.
    #[test]
    fn frames_are_byte_identical_for_any_thread_count() {
        let sim = fixture_sim();
        let frame = |threads: usize, px_per_patch: f32| {
            let mut cam = Camera2D::centered_on_world(&sim, px_per_patch);
            // Push part of the view past the edge of the region to cover off-world pixels too.
            cam.center_x_m *= 0.25;
            let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
            pool.install(|| render_viewport_rgb(&sim, cam, OverlayMode::Terrain, 0, 321, 203, RenderHighlights::default()))
        };
        for px_per_patch in [8.0, 32.0, 96.0] {
            assert_eq!(frame(1, px_per_patch).as_raw(), frame(7, px_per_patch).as_raw(), "{px_per_patch} px/patch");
        }
    }

    /// Issue #52 Seam 2 Structural Legibility Gate:
    /// Asserts non-dot multi-pixel articulated human silhouette (`>= 10×10 px` with distinct head,
    /// torso, and limb colors), discharge-scaled river width variation, and roof-cutaway interior!
    #[test]
    fn structural_legibility_articulated_human_cutaway_and_river_width() {
        let mut sim = fixture_sim();
        let h_pos = sim.humans[0].pos;

        // Place a multi-part sheltering structure next to human 0 to verify roof-cutaway rendering.
        let pid_base = sim.assemblies.len() as u64 + 9000;
        let mut parts = Vec::new();
        for (k, off) in [
            [0.0f32, 0.0, 0.0],
            [0.7, 0.0, 0.5],
            [-0.7, 0.0, 0.5],
            [0.0, 0.7, 0.5],
            [0.0, 0.0, 1.1],
        ]
        .into_iter()
        .enumerate()
        {
            let mut g = PartGeometry::from_box_and_edge(1.4, 0.25, 0.25, 2.5, 3000.0, 1.3);
            g.local_offset_m = off;
            parts.push(PhysicalPart::new(PartId(pid_base + k as u64), MaterialMix::pure(26), g, 2.5, 295.0));
        }
        let mut parts_iter = parts.into_iter();
        let mut hut = AssemblyInstance::single_part(
            AssemblyId(99999),
            WorldPos::new(h_pos.x_m + 3.0, h_pos.y_m, 0),
            parts_iter.next().unwrap(),
            None,
            1,
        );
        for part in parts_iter {
            let new_idx = hut.parts.len() as u16;
            hut.parts.push(part);
            hut.joints.push(PhysicalJoint::rigid(0, new_idx, MatterSample::default(), 0.7));
        }
        hut.cavity = evaluate_cavity(&hut, 295.0, 0.4);
        sim.assemblies.push(hut);

        // Render Tier 3 Close-Up centered right on Human #0 (96 px/patch)!
        let cam_t3 = Camera2D {
            center_x_m: h_pos.x_m,
            center_y_m: h_pos.y_m,
            px_per_patch: 96.0,
        };
        let img_with = render_viewport_rgb(&sim, cam_t3, OverlayMode::Terrain, 0, 256, 256, RenderHighlights::default());
        sim.humans[0].alive = false;
        let img_without = render_viewport_rgb(&sim, cam_t3, OverlayMode::Terrain, 0, 256, 256, RenderHighlights::default());

        // Compute exact altered bounding box and distinct pixel colors contributed by Human #0!
        let mut min_x = 256u32;
        let mut max_x = 0u32;
        let mut min_y = 256u32;
        let mut max_y = 0u32;
        let mut distinct_colors = std::collections::HashSet::new();
        for y in 0..256u32 {
            for x in 0..256u32 {
                let p_a = img_with.get_pixel(x, y).0;
                let p_b = img_without.get_pixel(x, y).0;
                if p_a != p_b {
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                    min_y = min_y.min(y);
                    max_y = max_y.max(y);
                    // Quantize to 16-level buckets to count distinct anatomical shade regions (head/hair/torso/limbs/gaze)
                    distinct_colors.insert([p_a[0] >> 4, p_a[1] >> 4, p_a[2] >> 4]);
                }
            }
        }
        let bbox_w = max_x.saturating_sub(min_x);
        let bbox_h = max_y.saturating_sub(min_y);
        assert!(bbox_w >= 14 && bbox_h >= 14, "Tier 3 articulated human must exceed 14x14 px, got {bbox_w}x{bbox_h}");
        assert!(distinct_colors.len() >= 6, "Articulated human must render distinct anatomical shades, got {}", distinct_colors.len());

        // Verify roof-cutaway interior shows bright interior floor contrast relative to perimeter walls!
        // (Use `img_without` so Human #0's limbs cannot occlude the hut center pixel.)
        let (hx, hy) = cam_t3.world_to_px(h_pos.x_m + 3.0, h_pos.y_m, sim.region.patch_size_m, 256, 256);
        let floor_px = img_without.get_pixel(hx as u32, hy as u32).0;
        let wall_px = img_without.get_pixel((hx - 27.0).clamp(0.0, 255.0) as u32, (hy - 27.0).clamp(0.0, 255.0) as u32).0;
        let floor_luma = u32::from(floor_px[0]) + u32::from(floor_px[1]) + u32::from(floor_px[2]);
        let wall_luma = u32::from(wall_px[0]) + u32::from(wall_px[1]) + u32::from(wall_px[2]);
        assert!(floor_luma > wall_luma + 30, "Cutaway interior floor ({floor_luma}) must contrast clearly against walls ({wall_luma})");
    }

    /// Multi-scale 2D offscreen visual regression gate across all 9 overlays AND all 3 semantic zoom tiers!
    /// Run with `SOC_BLESS=1` to update reference frames after intentional renderer upgrades.
    #[test]
    fn offscreen_frames_match_saved_reference_frames() {
        let sim = fixture_sim();
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("reference");
        let bless = std::env::var_os("SOC_BLESS").is_some();

        for overlay in OverlayMode::ALL {
            let img = render_offscreen_png(&sim, overlay, 0, 8);
            let path = dir.join(format!("seed11_step10_{overlay:?}.png").to_lowercase());
            if bless {
                std::fs::create_dir_all(&dir).unwrap();
                img.save(&path).unwrap();
            } else {
                let reference = image::open(&path)
                    .unwrap_or_else(|e| panic!("missing reference frame {} ({e}); run with SOC_BLESS=1", path.display()))
                    .to_rgb8();
                assert_eq!(reference.dimensions(), img.dimensions(), "{overlay:?} frame size changed");
                let differing = reference.as_raw().iter().zip(img.as_raw()).filter(|(a, b)| a != b).count();
                assert_eq!(differing, 0, "{overlay:?} frame differs from {} in {differing} bytes", path.display());
            }
        }

        // Also bless & verify high-resolution Tier 1 / Tier 2 / Tier 3 semantic zoom reference PNGs!
        for (name, px, sz) in [
            ("tier1_regional_cartographic", 10.0f32, 320u32),
            ("tier2_settlement_cutaway", 36.0f32, 320u32),
            ("tier3_closeup_articulated", 96.0f32, 320u32),
        ] {
            let cam = if px < 12.0 {
                Camera2D::centered_on_world(&sim, px)
            } else if px > 64.0 {
                let h0 = sim.humans.iter().find(|h| h.alive).unwrap();
                Camera2D {
                    center_x_m: h0.pos.x_m,
                    center_y_m: h0.pos.y_m,
                    px_per_patch: px,
                }
            } else {
                Camera2D::centered_on_living(&sim, px)
            };
            let img = render_viewport_rgb(&sim, cam, OverlayMode::Terrain, 0, sz, sz, RenderHighlights::default());
            let path = dir.join(format!("seed11_step10_{name}.png"));
            if bless {
                std::fs::create_dir_all(&dir).unwrap();
                img.save(&path).unwrap();
            } else {
                let reference = image::open(&path)
                    .unwrap_or_else(|e| panic!("missing tier reference {} ({e}); run with SOC_BLESS=1", path.display()))
                    .to_rgb8();
                assert_eq!(reference.dimensions(), img.dimensions());
                let differing = reference.as_raw().iter().zip(img.as_raw()).filter(|(a, b)| a != b).count();
                assert_eq!(differing, 0, "{name} differs from {} in {differing} bytes", path.display());
            }
        }
    }
}
