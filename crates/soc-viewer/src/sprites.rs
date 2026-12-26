//! Method B native integer-grid sprite renderer for `society-viewer`.
//!
//! - **Humans (Verbatim, Zero Procedural Drawing):** Directly embeds `1homsi/thehumanbox`'s
//!   MIT-licensed `people.png` (`1280 × 1920`, 40 cols × 60 rows of `32 × 32` RGBA cells,
//!   feet anchored at row `25`, Copyright (c) 2026 Mohamad Homsi — see
//!   `crates/soc-viewer/assets/humanbox/LICENSE-thehumanbox.txt`). Cells are blitted verbatim
//!   using strict nearest-neighbor integer scaling with zero procedural body/head/limb drawing.
//! - **Animals (32 `thehumanbox` Real-Life Models + 5 Generated Real-Life Animals = 37 Total):**
//!   Starts from all 32 real-life animal sprites in `1homsi/thehumanbox` (`fauna-layout.ts` +
//!   `pixel-fauna.ts`, MIT) and extends them with the 5 new real-life animals synthesized by
//!   [`crate::fauna_gen`] (`moose`, `bison`, `otter`, `giraffe`, `rhino`). Continuous 32-gene
//!   `FaunaGenome` individuals select their closest morphological match without introducing fixed
//!   species IDs into `soc-biology`.

use crate::fauna_gen::{
    FaunaTraitSignature, GeneratedFauna, INK_RGB, generate_five_new_animals, humanbox_pixel_color,
};
use image::{Rgb, RgbImage, RgbaImage};
use soc_biology::AnimalIndividual;
use soc_core::SkinZone;
use soc_mind::MotorPrimitive;
use soc_sim::{HumanAgent, HumanSex, Simulation};
use std::path::Path;
use std::sync::OnceLock;

/// Exact `thehumanbox` `people.png` atlas layout constants (`character-visuals.ts`).
pub const HUMAN_ATLAS_CELL: u32 = 32;
pub const HUMAN_ATLAS_FRAMES: u32 = 4;
pub const HUMAN_APPEARANCES: u32 = 6;
pub const HUMAN_FEET_ROW: i32 = 25;
pub const HUMAN_STAGE_COUNT: u32 = 5;

/// Flat translucent `thehumanbox` cast ground shadow (`art-palette.ts`).
pub const SHADOW_RGB: [u8; 3] = [28, 20, 12];
pub const SHADOW_ALPHA: f32 = 0.32;

/// Verbatim `1homsi/thehumanbox` `people.png` RGBA sprite atlas embedded at compile time.
const PEOPLE_PNG_BYTES: &[u8] = include_bytes!("../assets/humanbox/people.png");

fn people_atlas() -> &'static RgbaImage {
    static ATLAS: OnceLock<RgbaImage> = OnceLock::new();
    ATLAS.get_or_init(|| {
        image::load_from_memory(PEOPLE_PNG_BYTES)
            .expect("embedded humanbox people.png must decode cleanly")
            .to_rgba8()
    })
}

/// Exact `thehumanbox` FNV-1a appearance selector (`deterministicAppearanceIndex`).
pub fn deterministic_appearance_index(agent_id: u64) -> u32 {
    let mut hash: u32 = 2_166_136_261;
    for b in agent_id.to_le_bytes() {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(16_777_619);
    }
    hash % HUMAN_APPEARANCES
}

/// Map `HumanAgent` biological age / growth to `thehumanbox` stage index (`0..=4`):
/// `0 = infant`, `1 = child`, `2 = teen`, `3 = adult`, `4 = elder`.
pub fn human_age_stage(agent: &HumanAgent) -> u32 {
    let years = agent.age_days / 365.0;
    let sz = agent.size_factor();
    if years < 3.0 || sz < 0.45 {
        0 // infant
    } else if years < 11.0 || sz < 0.72 {
        1 // child
    } else if years < 17.0 || sz < 0.88 {
        2 // teen
    } else if years < 55.0 {
        3 // adult
    } else {
        4 // elder (grey hair + walking stick built verbatim into people.png)
    }
}

/// Map `HumanAgent`'s actual worn `SkinZone` assemblies to `thehumanbox`'s 5 clothing era banks:
/// `0 = hides/furs`, `1 = tunics/robes`, `2 = coats/shirts`, `3 = suits/uniforms`, `4 = light suits`.
pub fn human_clothing_era(sim: &Simulation, agent: &HumanAgent) -> u32 {
    let mut best_era = 0u32;
    let mut worn_count = 0u32;
    for zone in SkinZone::ALL {
        let Some(aid) = agent.anatomy.skin_zone(zone).worn_assembly else {
            continue;
        };
        worn_count += 1;
        if let Some(asm) = sim.assemblies.iter().find(|a| a.instance_id == aid)
            && let Some(p0) = asm.parts.first()
        {
            let m = &p0.matter;
            let era = if m.bonds.metallic > 0.35 && m.bonds.silicate_glass > 0.15 {
                4
            } else if m.bonds.metallic > 0.30 {
                3
            } else if m.bonds.carbohydrate > 0.50 && m.crystallinity > 0.45 {
                2
            } else if m.bonds.carbohydrate > 0.40 {
                1
            } else {
                0
            };
            best_era = best_era.max(era);
        }
    }
    if best_era == 0 && worn_count >= 3 {
        1
    } else {
        best_era
    }
}

/// Exact `thehumanbox` atlas `(col, row)` for a `HumanAgent`.
pub fn human_atlas_cell(sim: &Simulation, agent: &HumanAgent) -> (u32, u32) {
    let sex_idx: u32 = match agent.sex {
        HumanSex::Male => 0,
        HumanSex::Female => 1,
    };
    let stage_idx = human_age_stage(agent);
    let appearance = deterministic_appearance_index(agent.id.raw());
    let row = sex_idx * HUMAN_STAGE_COUNT * HUMAN_APPEARANCES
        + stage_idx * HUMAN_APPEARANCES
        + appearance;

    let era_idx = human_clothing_era(sim, agent).min(4);
    let facing_left = agent.mind.gaze_yaw_rad.cos() < 0.0;
    let is_moving = matches!(agent.mind.last_motor, MotorPrimitive::Locomote { .. });
    let walk_frame = if is_moving {
        ((sim.time.tick / 2 + agent.id.raw()) % u64::from(HUMAN_ATLAS_FRAMES)) as u32
    } else {
        0
    };
    // Facing 0 looks right, facing 1 looks left — both independently shaded from top-left!
    let col = era_idx * 2 * HUMAN_ATLAS_FRAMES
        + if facing_left { HUMAN_ATLAS_FRAMES } else { 0 }
        + walk_frame;
    (col, row)
}

#[inline]
fn blend_pixel(img: &mut RgbImage, x: i32, y: i32, rgb: [u8; 3], alpha: f32) {
    if x < 0 || y < 0 || x >= img.width() as i32 || y >= img.height() as i32 {
        return;
    }
    let px = img.get_pixel_mut(x as u32, y as u32);
    if alpha >= 0.995 {
        *px = Rgb(rgb);
        return;
    }
    let a = alpha.clamp(0.0, 1.0);
    let inv = 1.0 - a;
    px.0[0] = (f32::from(px.0[0]) * inv + f32::from(rgb[0]) * a).round() as u8;
    px.0[1] = (f32::from(px.0[1]) * inv + f32::from(rgb[1]) * a).round() as u8;
    px.0[2] = (f32::from(px.0[2]) * inv + f32::from(rgb[2]) * a).round() as u8;
}

/// Blit a flat integer-aligned translucent shadow rectangle beneath an upright pixel sprite.
pub fn draw_pixel_shadow(img: &mut RgbImage, foot_x: i32, foot_y: i32, half_w: i32, scale: i32) {
    let sh_h = scale.max(1);
    for dy in 0..sh_h {
        for dx in -half_w..=half_w {
            blend_pixel(img, foot_x + dx, foot_y + dy, SHADOW_RGB, SHADOW_ALPHA);
        }
    }
}

/// Sample the original sprite at destination pixel centers, anchored to its feet.
pub(crate) fn blit_scaled(
    img: &mut RgbImage,
    foot: (i32, i32),
    size: (u32, u32),
    feet_row: u32,
    scale: f32,
    pixel: impl Fn(u32, u32) -> [u8; 4],
) {
    let width = (size.0 as f32 * scale).round().max(1.0) as u32;
    let height = (size.1 as f32 * scale).round().max(1.0) as u32;
    let x0 = foot.0 - width as i32 / 2;
    let y0 = foot.1 - (feet_row as f32 * scale).round() as i32;
    for y in 0..height {
        let sy = (2 * y + 1) * size.1 / (2 * height);
        for x in 0..width {
            let sx = (2 * x + 1) * size.0 / (2 * width);
            let [r, g, b, a] = pixel(sx, sy);
            if a != 0 {
                blend_pixel(img, x0 + x as i32, y0 + y as i32, [r, g, b], f32::from(a) / 255.0);
            }
        }
    }
}

/// Blit one verbatim `32 × 32` cell from `thehumanbox`'s `people.png` with
/// nearest-neighbor scaling, anchoring `HUMAN_FEET_ROW` (`25`) directly on `(foot_x, foot_y)`.
pub fn blit_humanbox_cell_nn(
    img: &mut RgbImage,
    col: u32,
    row: u32,
    foot_x: i32,
    foot_y: i32,
    scale: f32,
) {
    let atlas = people_atlas();
    let src_x0 = col * HUMAN_ATLAS_CELL;
    let src_y0 = row * HUMAN_ATLAS_CELL;
    if src_x0 + HUMAN_ATLAS_CELL > atlas.width() || src_y0 + HUMAN_ATLAS_CELL > atlas.height() {
        return;
    }

    blit_scaled(img, (foot_x, foot_y), (HUMAN_ATLAS_CELL, HUMAN_ATLAS_CELL), HUMAN_FEET_ROW as u32, scale, |x, y| {
        atlas.get_pixel(src_x0 + x, src_y0 + y).0
    });
}

/// Draw a `HumanAgent` using `1homsi/thehumanbox`'s verbatim `people.png` sprite — ZERO procedural
/// human body/head/limb drawing.
#[allow(clippy::too_many_arguments)]
pub fn draw_humanbox_human(
    img: &mut RgbImage,
    sim: &Simulation,
    agent: &HumanAgent,
    sx: f32,
    sy: f32,
    scale: f32,
    band_accent: [u8; 3],
    is_selected: bool,
    full_tactical: bool,
) {
    let fx = sx.round() as i32;
    let fy = sy.round() as i32;
    let px = |distance: i32| ((distance as f32 * scale).round() as i32).max(1);

    // Subtle acoustic wave arc when speaking (Tier 3 or selected)
    if (full_tactical || is_selected)
        && let Some((_, emitted_s)) = agent.mind.last_emitted_acoustic
    {
        let age = sim.time.elapsed_s - emitted_s;
        if (0.0..=1800.0).contains(&age)
            || matches!(agent.mind.last_motor, MotorPrimitive::EmitAcoustic { .. })
        {
            let hy = fy - px(14);
            for k in 1..=2 {
                let rr = px(6 + k * 4);
                draw_pixel_arc_top(img, fx, hy, rr, [120, 224, 255], 0.65 / (k as f32));
            }
        }
    }

    // Flat grounded contact shadow (exact `thehumanbox` shadow tone)
    draw_pixel_shadow(img, fx, fy, px(4), px(1));

    // Subtle 1-pixel band ground tick beneath feet at Tier 2/3 when multiple bands exist
    if scale >= 0.9 {
        for dx in -px(2)..=px(2) {
            blend_pixel(img, fx + dx, fy + px(1), band_accent, 0.72);
        }
    }

    // Verbatim `people.png` human sprite blit!
    let (col, row) = human_atlas_cell(sim, agent);
    blit_humanbox_cell_nn(img, col, row, fx, fy, scale);

    // Minimal diegetic status pips only when injured/thermal at close zoom or selected
    if full_tactical || is_selected {
        let pip_size = px(2);
        let head_y = fy - px(18);
        if agent.injury_0_1 > 0.08
            || agent.anatomy.left_manipulator.wound_0_1 > 0.1
            || agent.anatomy.right_manipulator.wound_0_1 > 0.1
        {
            // Small crisp 2×2 crimson cross pip above right shoulder
            let pip_x = fx + px(5);
            let py = head_y + px(2);
            for dy in 0..pip_size {
                for dx in 0..pip_size {
                    blend_pixel(img, pip_x + dx, py + dy, [224, 52, 52], 0.95);
                }
            }
        }
        if agent.body_temp_k < 308.0 {
            draw_pixel_ring(img, fx, fy - px(8), px(9), [112, 206, 255], 0.72);
        } else if agent.body_temp_k > 311.5 {
            let pip_x = fx - px(5);
            let py = head_y + px(2);
            for dy in 0..pip_size {
                for dx in 0..pip_size {
                    blend_pixel(img, pip_x + dx, py + dy, [242, 194, 62], 0.92);
                }
            }
        }
    }

    // Crisp selection bracket around feet
    if is_selected {
        draw_pixel_ring(img, fx, fy - px(8), px(10), [255, 86, 86], 0.95);
    }
}

fn draw_pixel_ring(img: &mut RgbImage, cx: i32, cy: i32, r: i32, rgb: [u8; 3], alpha: f32) {
    let steps = (r * 8).max(24);
    for i in 0..steps {
        let ang = (i as f32 / steps as f32) * std::f32::consts::TAU;
        let x = cx + (ang.cos() * r as f32).round() as i32;
        let y = cy + (ang.sin() * r as f32).round() as i32;
        blend_pixel(img, x, y, rgb, alpha);
    }
}

fn draw_pixel_arc_top(img: &mut RgbImage, cx: i32, cy: i32, r: i32, rgb: [u8; 3], alpha: f32) {
    let steps = (r * 4).max(16);
    for i in 0..=steps {
        let ang = -std::f32::consts::PI * (0.82 - 0.64 * (i as f32 / steps as f32));
        let x = cx + (ang.cos() * r as f32).round() as i32;
        let y = cy + (ang.sin() * r as f32).round() as i32;
        blend_pixel(img, x, y, rgb, alpha);
    }
}

// =================================================================================================
// METHOD B PIXEL FAUNA CATALOG: ALL 32 REAL-LIFE `thehumanbox` ANIMALS + 5 GENERATED NEW ANIMALS
// =================================================================================================

/// Source origin for each animal sprite in our unified 37-animal Method B catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaunaOrigin {
    /// Verbatim from `1homsi/thehumanbox` (`fauna-layout.ts` / `pixel-fauna.ts`, MIT).
    Humanbox,
    /// Synthesized by [`crate::fauna_gen`] for a real-life animal not in `thehumanbox` or `society`.
    GeneratedNew,
}

/// Decoded native integer-grid pixel animal sprite (all frames face right by default).
#[derive(Debug, Clone)]
pub struct PixelAnimalSprite {
    pub key: &'static str,
    pub display_name: &'static str,
    pub origin: FaunaOrigin,
    pub width: usize,
    pub height: usize,
    pub traits: FaunaTraitSignature,
    /// Animation frames: `frames[f][y * width + x]`.
    pub frames: Vec<Vec<Option<[u8; 3]>>>,
}

impl PixelAnimalSprite {
    /// Blit frame `frame_idx` at strict integer nearest-neighbor scale anchored at `(foot_x, foot_y)`.
    pub fn blit_nn(
        &self,
        img: &mut RgbImage,
        foot_x: i32,
        foot_y: i32,
        scale: f32,
        flip_left: bool,
        frame_idx: usize,
    ) {
        if self.frames.is_empty() {
            return;
        }
        let frame = &self.frames[frame_idx % self.frames.len()];
        let size = (self.width as u32, self.height as u32);
        blit_scaled(img, (foot_x, foot_y), size, size.1, scale, |x, y| {
            let x = if flip_left { self.width - 1 - x as usize } else { x as usize };
            match frame[y as usize * self.width + x] {
                Some([r, g, b]) => [r, g, b, 255],
                None => [0; 4],
            }
        });
    }
}

/// Exact `fauna-layout.ts` palette (`1homsi/thehumanbox`, MIT) for the 8 base atlas grids.
fn fauna_layout_color(ch: char) -> Option<[u8; 3]> {
    Some(match ch {
        'k' => INK_RGB,
        'w' => [236, 238, 228], // SNOW.lit
        's' => [205, 181, 136], // SAND.light
        'S' => [169, 148, 112], // SAND.wet
        'd' => [199, 164, 104], // SAND.desert
        'a' => [168, 133, 78],  // SAND.dune
        'l' => [176, 164, 139], // ROCK.lit
        'm' => [133, 123, 105], // ROCK.mid
        'n' => [90, 81, 71],    // ROCK.shade
        't' => [142, 102, 66],  // HIDE_LIT
        'T' => [110, 77, 48],   // HIDE_MID
        'b' => [78, 54, 34],    // HIDE_SHADE
        'y' => [214, 174, 78],  // GOLD_LIT
        'Y' => [184, 138, 54],  // GOLD_MID
        'r' => [196, 104, 62],  // BEAK_ORANGE
        'c' => [176, 66, 52],   // COLLAR_RED
        'f' => [96, 141, 132],  // FRESH_WATER.edge
        'U' => [61, 111, 116],  // FRESH_WATER.mid
        'v' => [52, 98, 104],   // FRESH_WATER.deep
        _ => return None,
    })
}

fn decode_ascii_frames(
    raw_frames: &[&[&str]],
    color_fn: fn(char) -> Option<[u8; 3]>,
    mirror_to_right: bool,
) -> (usize, usize, Vec<Vec<Option<[u8; 3]>>>) {
    let h = raw_frames[0].len();
    let w = raw_frames
        .iter()
        .flat_map(|f| f.iter())
        .map(|r| r.len())
        .max()
        .unwrap_or(0);
    let mut frames = Vec::with_capacity(raw_frames.len());
    for frame in raw_frames {
        let mut pixels = vec![None; w * h];
        for (y, row) in frame.iter().enumerate() {
            for (x, ch) in row.chars().enumerate() {
                if ch == '.' {
                    continue;
                }
                if let Some(rgb) = color_fn(ch) {
                    let tx = if mirror_to_right { w - 1 - x } else { x };
                    pixels[y * w + tx] = Some(rgb);
                }
            }
        }
        frames.push(pixels);
    }
    (w, h, frames)
}

fn decode_generated(g: &GeneratedFauna) -> PixelAnimalSprite {
    let mut frames = Vec::with_capacity(g.frames.len());
    for frame in &g.frames {
        let mut pixels = vec![None; g.width * g.height];
        for (y, row) in frame.iter().enumerate() {
            for (x, ch) in row.chars().enumerate() {
                if ch != '.' {
                    pixels[y * g.width + x] = humanbox_pixel_color(ch);
                }
            }
        }
        frames.push(pixels);
    }
    PixelAnimalSprite {
        key: g.key,
        display_name: g.display_name,
        origin: FaunaOrigin::GeneratedNew,
        width: g.width,
        height: g.height,
        traits: g.traits,
        frames,
    }
}

fn hb_layout_entry(
    key: &'static str,
    display_name: &'static str,
    mirror_to_right: bool,
    traits: FaunaTraitSignature,
    raw_frames: &[&[&str]],
) -> PixelAnimalSprite {
    let (width, height, frames) = decode_ascii_frames(raw_frames, fauna_layout_color, mirror_to_right);
    PixelAnimalSprite {
        key,
        display_name,
        origin: FaunaOrigin::Humanbox,
        width,
        height,
        traits,
        frames,
    }
}

fn hb_pixel_entry(
    key: &'static str,
    display_name: &'static str,
    traits: FaunaTraitSignature,
    raw_frames: &[&[&str]],
) -> PixelAnimalSprite {
    let (width, height, frames) = decode_ascii_frames(raw_frames, humanbox_pixel_color, false);
    PixelAnimalSprite {
        key,
        display_name,
        origin: FaunaOrigin::Humanbox,
        width,
        height,
        traits,
        frames,
    }
}

#[allow(clippy::too_many_arguments)]
fn sig(
    mass_kg: f32,
    carnivory: f32,
    fur_insulation: f32,
    cold_tolerance: f32,
    aquatic: f32,
    limb_aspect: f32,
    horn_alloc: f32,
    coat_lightness: f32,
) -> FaunaTraitSignature {
    FaunaTraitSignature {
        mass_kg,
        carnivory,
        fur_insulation,
        cold_tolerance,
        aquatic,
        limb_aspect,
        horn_alloc,
        coat_lightness,
    }
}

/// Complete unified catalog of **37 real-life pixel animals** (`32` verbatim from
/// `1homsi/thehumanbox` + `5` generated by [`crate::fauna_gen`]).
pub fn fauna_catalog() -> &'static [PixelAnimalSprite] {
    static CATALOG: OnceLock<Vec<PixelAnimalSprite>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let mut list = Vec::with_capacity(37);

        // --- Part 1: All 8 `fauna-layout.ts` real-life sprites (normalized to face right) ---
        list.push(hb_layout_entry(
            "rabbit",
            "Rabbit",
            true, // ears/nose on left in fauna-layout.ts -> mirror so all face right
            sig(2.5, 0.04, 0.55, 0.55, 0.05, 0.35, 0.0, 0.72),
            &[&[".kk...", "ksk...", "kskkk.", ".kssSk", "kwsSSk", ".kkkkk"]],
        ));
        list.push(hb_layout_entry(
            "deer",
            "Deer",
            true, // antlers/head on left in fauna-layout.ts -> mirror so all face right
            sig(110.0, 0.04, 0.40, 0.55, 0.10, 0.84, 0.84, 0.55),
            &[&[
                "kk..kk......",
                ".kkkk.......",
                "..kdk.......",
                ".kdddkk.....",
                "kkddddk.....",
                "..kddtkkkkk.",
                "..kddttttTk.",
                "...kttTTTTkw",
                "...kTTTTTbk.",
                "...kTk..kbk.",
                "...kTk..kbk.",
                "...kkk..kkk.",
            ]],
        ));
        list.push(hb_layout_entry(
            "boar",
            "Wild Boar",
            false,
            sig(82.0, 0.48, 0.45, 0.50, 0.10, 0.28, 0.62, 0.35),
            &[&[
                ".kkkkkk...",
                "kttttTTk..",
                "ktttTTTTkk",
                "kTTTTTbkTk",
                "kTTTbbbkwk",
                ".kbbbbbbk.",
                ".kbk..kbk.",
                ".kkk..kkk.",
            ]],
        ));
        list.push(hb_layout_entry(
            "bird",
            "Songbird",
            false,
            sig(1.5, 0.25, 0.35, 0.45, 0.05, 0.20, 0.0, 0.45),
            &[&[".kkk.", "kttky", ".kTTk", "..kk."]],
        ));
        list.push(hb_layout_entry(
            "gold_bird",
            "Golden Bird",
            false,
            sig(1.6, 0.20, 0.30, 0.35, 0.05, 0.20, 0.0, 0.80),
            &[&[".kkk.", "kyykr", ".kYYk", "..kk."]],
        ));
        list.push(hb_layout_entry(
            "wolf",
            "Wolf",
            false,
            sig(48.0, 0.90, 0.62, 0.72, 0.05, 0.72, 0.0, 0.52),
            &[&[
                "........k.k.",
                ".......klkkk",
                "k......kllmk",
                "lk.kkkkklllk",
                ".kllllllmmmk",
                ".kllmmmmmnnk",
                "..kmmnnnnnk.",
                "..knk...knk.",
                "..kkk...kkk.",
            ]],
        ));
        list.push(hb_layout_entry(
            "dog",
            "Dog",
            false,
            sig(26.0, 0.72, 0.45, 0.50, 0.10, 0.58, 0.0, 0.62),
            &[&[
                "......kkk.",
                "kk...kdddk",
                "kdk..kddkk",
                ".kdddkcck.",
                ".kddaaaaTk",
                "..kaTTTTk.",
                "..kak..kTk",
                "..kkk..kkk",
            ]],
        ));
        list.push(hb_layout_entry(
            "fish",
            "River Fish",
            false,
            sig(2.0, 0.35, 0.05, 0.50, 0.98, 0.05, 0.0, 0.50),
            &[&["..kkk.", "kkffk.", "kfUUUk", "kkvvUk", "..kkk."]],
        ));

        // --- Part 2: All 24 real-life `pixel-fauna.ts` animated sprites (verbatim) ---
        list.push(hb_pixel_entry(
            "bear",
            "Brown Bear",
            sig(220.0, 0.70, 0.82, 0.76, 0.20, 0.42, 0.0, 0.32),
            &[
                &[
                    ".........oo...",
                    "..oooooooBBo..",
                    ".oBBBBBBoBBbo.",
                    "oBBBBbbbobboSo",
                    "oBBbbbbbbbbSSo",
                    "obbbbbbDDDoooo",
                    ".oDDo.oDDo....",
                    ".oooo.oooo....",
                ],
                &[
                    ".........oo...",
                    "..oooooooBBo..",
                    ".oBBBBBBoBBbo.",
                    "oBBBBbbbobboSo",
                    "oBBbbbbbbbbSSo",
                    "obbbbbbDDDoooo",
                    "..oDDooDDo....",
                    "..oooooooo....",
                ],
                &[
                    "...............",
                    "...............",
                    "..oooooooo.oo..",
                    ".oBBBBBBBooBBo.",
                    "oBBBbbbbbbbboSo",
                    "obbbbbbbbbbbSSo",
                    "oDDDDDDDDDDoooo",
                    ".ooooooooooo...",
                ],
            ],
        ));
        list.push(hb_pixel_entry(
            "sheep",
            "Sheep",
            sig(62.0, 0.04, 0.94, 0.72, 0.05, 0.40, 0.20, 0.92),
            &[
                &[
                    "..oooooo.....",
                    ".owwwwwwoooo.",
                    "owwwwwwWokkko",
                    "owwwwwWWokoko",
                    "owwwWWWWokkko",
                    ".oWWWWWWWooo.",
                    "..oko..oko...",
                    "..ooo..ooo...",
                ],
                &[
                    "..oooooo.....",
                    ".owwwwwwoooo.",
                    "owwwwwwWokkko",
                    "owwwwwWWokoko",
                    "owwwWWWWokkko",
                    ".oWWWWWWWooo.",
                    ".oko....oko..",
                    ".ooo....ooo..",
                ],
                &[
                    "..oooooo.....",
                    ".owwwwwwo....",
                    "owwwwwwWWo...",
                    "owwwwwWWWoooo",
                    "owwwWWWWokkko",
                    ".oWWWWWWokoko",
                    "..oko..ookko.",
                    "..ooo...ooo..",
                ],
            ],
        ));
        list.push(hb_pixel_entry(
            "cow",
            "Cattle",
            sig(290.0, 0.05, 0.35, 0.45, 0.10, 0.50, 0.55, 0.82),
            &[
                &[
                    ".........o.o..",
                    ".oooooooookko.",
                    "owwwkkwwwowkwo",
                    "owwkkkwwwwowpo",
                    "owwwkwwWWWoppo",
                    "oWwwwwWWWWoooo",
                    ".oWWWWWWWWo...",
                    ".oko.oko.oko..",
                    ".ooo.ooo.ooo..",
                ],
                &[
                    ".........o.o..",
                    ".oooooooookko.",
                    "owwwkkwwwowkwo",
                    "owwkkkwwwwowpo",
                    "owwwkwwWWWoppo",
                    "oWwwwwWWWWoooo",
                    ".oWWWWWWWWo...",
                    "..oko.ookoo...",
                    "..ooo..ooo....",
                ],
                &[
                    "..............",
                    ".oooooooooo...",
                    "owwwkkwwwwwo..",
                    "owwkkkwwwWWoo.",
                    "owwwkwwWWWokko",
                    "oWwwwwWWWWowko",
                    ".oWWWWWWWWoppo",
                    ".oko.oko.oooo.",
                    ".ooo.ooo......",
                ],
            ],
        ));
        list.push(hb_pixel_entry(
            "horse",
            "Horse",
            sig(260.0, 0.04, 0.35, 0.48, 0.05, 0.88, 0.05, 0.45),
            &[
                &[
                    ".........oo..",
                    "........ohmo.",
                    ".......ohhhoo",
                    "......omhhhbo",
                    ".....omhhoobo",
                    ".oooomhhbo.o.",
                    "omhhhhhhbbo..",
                    "omhhhbbbbbo..",
                    ".ohbbbbbDDo..",
                    ".obo.ob.oDo..",
                    ".obo.ob.oDo..",
                    ".ooo.oo.ooo..",
                ],
                &[
                    ".........oo..",
                    "........ohmo.",
                    ".......ohhhoo",
                    "......omhhhbo",
                    ".....omhhoobo",
                    ".oooomhhbo.o.",
                    "omhhhhhhbbo..",
                    "omhhhbbbbbo..",
                    ".ohbbbbbDDo..",
                    "..obo.obDo...",
                    "..obo.obDo...",
                    "..ooo.oooo...",
                ],
            ],
        ));
        list.push(hb_pixel_entry(
            "chicken",
            "Chicken",
            sig(2.8, 0.25, 0.35, 0.40, 0.05, 0.25, 0.0, 0.90),
            &[
                &[
                    "....oo..",
                    "...orro.",
                    "..owwwoo",
                    "..owowyo",
                    "oowwwwoo",
                    "owwwwWo.",
                    ".oWWWWo.",
                    "..oyoyo.",
                    "..oo.oo.",
                ],
                &[
                    "....oo..",
                    "...orro.",
                    "..owwwoo",
                    "..owowyo",
                    "oowwwwoo",
                    "owwwwWo.",
                    ".oWWWWo.",
                    "..oyo.o.",
                    "..oo..yo",
                ],
            ],
        ));
        list.push(hb_pixel_entry(
            "fox",
            "Fox",
            sig(8.5, 0.82, 0.65, 0.68, 0.05, 0.62, 0.0, 0.60),
            &[
                &[
                    "........o.o...",
                    ".oo.....ofofo.",
                    "owwo...offffo.",
                    "owffoooffoffwo",
                    ".offffffFFFoo.",
                    "..offFFFFFFo..",
                    "..oFo.oFo.oFo.",
                    "..ooo.ooo.ooo.",
                ],
                &[
                    "........o.o...",
                    ".oo.....ofofo.",
                    "owwo...offffo.",
                    "owffoooffoffwo",
                    ".offffffFFFoo.",
                    "..offFFFFFFo..",
                    "...oFooFo.oFo.",
                    "...oooooo.ooo.",
                ],
            ],
        ));
        list.push(hb_pixel_entry(
            "cat",
            "Wildcat",
            sig(6.0, 0.90, 0.48, 0.45, 0.05, 0.52, 0.0, 0.55),
            &[
                &[
                    ".......o.o.",
                    "oo....onono",
                    "ono...onnno",
                    ".ono.onono.",
                    ".onnnnnNNo.",
                    ".onNNN222o.",
                    ".oNo.o2o2o.",
                    ".ooo.ooooo.",
                ],
                &[
                    ".......o.o.",
                    "oo....onono",
                    "ono...onnno",
                    ".ono.onono.",
                    ".onnnnnNNo.",
                    ".onNNN222o.",
                    "..oNoo2o2o.",
                    "..oooooooo.",
                ],
            ],
        ));
        list.push(hb_pixel_entry(
            "penguin",
            "Penguin",
            sig(18.0, 0.80, 0.72, 0.96, 0.82, 0.18, 0.0, 0.60),
            &[
                &[
                    "..oooo..", ".okkkko.", ".okwwko.", "ookwwkQo", "okwwwwko", "okwWWwko", ".okkkko.",
                    ".oQo.oQo",
                ],
                &[
                    "..oooo..", ".okkkko.", ".okwwko.", "ookwwkQo", "okwwwwko", "okwWWwko", ".okkkko.",
                    "oQo..oQo",
                ],
            ],
        ));
        list.push(hb_pixel_entry(
            "duck",
            "Duck",
            sig(2.2, 0.25, 0.40, 0.52, 0.85, 0.20, 0.0, 0.78),
            &[
                &[
                    "....oooo..",
                    "...oyyyyo.",
                    "..oyyyYYQo",
                    ".oyyyYYYYo",
                    "oyyYYYYYo.",
                    ".oYYYYYo..",
                    "..oQo.oQo.",
                    "..ooo.ooo.",
                ],
                &[
                    "....oooo..",
                    "...oyyyyo.",
                    "..oyyyYYQo",
                    ".oyyyYYYYo",
                    "oyyYYYYYo.",
                    ".oYYYYYo..",
                    ".oQo...oQo",
                    ".ooo...ooo",
                ],
            ],
        ));
        list.push(hb_pixel_entry(
            "snake",
            "Snake",
            sig(3.5, 0.95, 0.08, 0.15, 0.20, 0.02, 0.0, 0.45),
            &[
                &[".ooooooo....", "oKJKJKKKooo.", ".ooooooKKVdo", "......ooooo."],
                &["..ooooooo...", ".oKJKJKKKooo", "oooooooKKVdo", ".......oooo."],
            ],
        ));
        list.push(hb_pixel_entry(
            "crocodile",
            "Crocodile",
            sig(190.0, 0.96, 0.12, 0.12, 0.90, 0.18, 0.10, 0.35),
            &[
                &[
                    "..oooo..oooo..",
                    ".oCCCCooCCCCo.",
                    "oCCCCCCCddddddo",
                    "oPPPPPPPPddddo",
                    ".oCdo....oCdo.",
                    ".oooo....oooo.",
                ],
                &[
                    "..oooo..oooo..",
                    ".oCCCCooCCCCo.",
                    "oCCCCCCCddddddo",
                    "oPPPPPPPPddddo",
                    "..oCdo..oCdo..",
                    "..oooo..oooo..",
                ],
            ],
        ));
        list.push(hb_pixel_entry(
            "monkey",
            "Monkey",
            sig(14.0, 0.35, 0.40, 0.20, 0.05, 0.65, 0.0, 0.48),
            &[
                &[
                    ".....oooo..",
                    "....oMMMMo.",
                    "...oMMMTTo.",
                    "...oMMbbTo.",
                    ".ooMMMbbbo.",
                    "oMo.oMbbDo.",
                    ".oo..oDo.oDo",
                    ".....ooo.ooo",
                ],
                &[
                    ".....oooo..",
                    "....oMMMMo.",
                    "...oMMMTTo.",
                    "...oMMbbTo.",
                    ".ooMMMbbbo.",
                    "oMo.oMbbDo.",
                    ".oo.oDo..oDo",
                    "....ooo..ooo",
                ],
            ],
        ));
        list.push(hb_pixel_entry(
            "goat",
            "Goat",
            sig(55.0, 0.06, 0.70, 0.72, 0.05, 0.56, 0.74, 0.48),
            &[
                &[
                    ".......oo..",
                    "......oSSo.",
                    ".ooooobbbbo",
                    "oSbbbbbbDDo",
                    "obbbbbDDDDo",
                    ".obDo..obDo",
                    ".oooo..oooo",
                ],
                &[
                    ".......oo..",
                    "......oSSo.",
                    ".ooooobbbbo",
                    "oSbbbbbbDDo",
                    "obbbbbDDDDo",
                    "..obDo.obDo",
                    "..oooo.oooo",
                ],
            ],
        ));
        list.push(hb_pixel_entry(
            "elephant",
            "Elephant",
            sig(420.0, 0.04, 0.14, 0.18, 0.20, 0.44, 0.72, 0.55),
            &[
                &[
                    "..oooooooo..",
                    ".o11111NNNo.",
                    "o11111NNNNNo",
                    "o111NNNN22so",
                    "o11NNNN22o.o",
                    ".oN2o..o2o..",
                    ".oooo..ooo..",
                ],
                &[
                    "..oooooooo..",
                    ".o11111NNNo.",
                    "o11111NNNNNo",
                    "o111NNNN22so",
                    "o11NNNN22o.o",
                    "..oN2o.o2o..",
                    "..oooo.ooo..",
                ],
            ],
        ));
        list.push(hb_pixel_entry(
            "lion",
            "Lion",
            sig(175.0, 0.96, 0.45, 0.18, 0.05, 0.65, 0.0, 0.72),
            &[
                &[
                    "......oooo.",
                    ".....o4444o",
                    ".oooo44334o",
                    "oyyy333444o",
                    "oyy3333XXo.",
                    ".o3Xo..oXo.",
                    ".oooo..ooo.",
                ],
                &[
                    "......oooo.",
                    ".....o4444o",
                    ".oooo44334o",
                    "oyyy333444o",
                    "oyy3333XXo.",
                    "..o3Xo.oXo.",
                    "..oooo.ooo.",
                ],
            ],
        ));
        list.push(hb_pixel_entry(
            "zebra",
            "Zebra",
            sig(240.0, 0.05, 0.22, 0.18, 0.05, 0.80, 0.05, 0.78),
            &[
                &[
                    ".......ooo.",
                    "......owkwo",
                    ".ooooowkwko",
                    "owkwkwkWWo.",
                    "owkWkWkwWo.",
                    ".okWo..okWo",
                    ".oooo..oooo",
                ],
                &[
                    ".......ooo.",
                    "......owkwo",
                    ".ooooowkwko",
                    "owkwkwkWWo.",
                    "owkWkWkwWo.",
                    "..okWo.okWo",
                    "..oooo.oooo",
                ],
            ],
        ));
        list.push(hb_pixel_entry(
            "polar_bear",
            "Polar Bear",
            sig(340.0, 0.92, 0.96, 0.98, 0.62, 0.46, 0.0, 0.96),
            &[
                &[
                    "..ooooooo...",
                    ".owwwwwWwo..",
                    "owwwwwwWWwo.",
                    "owwwwwWWWWwo",
                    "owwWWWWsssWo",
                    ".oWWo..oWWo.",
                    ".oooo..oooo.",
                ],
                &[
                    "..ooooooo...",
                    ".owwwwwWwo..",
                    "owwwwwwWWwo.",
                    "owwwwwWWWWwo",
                    "owwWWWWsssWo",
                    "..oWWo.oWWo.",
                    "..oooo.oooo.",
                ],
            ],
        ));
        list.push(hb_pixel_entry(
            "kangaroo",
            "Kangaroo",
            sig(68.0, 0.08, 0.30, 0.22, 0.05, 0.78, 0.0, 0.58),
            &[
                &[
                    ".....ooo...",
                    "....ohhbo..",
                    "...ohhhbo..",
                    "..ohhhbbbo.",
                    "ooohbbbbDo.",
                    "ohbbbbDDDo.",
                    "..oDDo.oDDo",
                    "..oooo.oooo",
                ],
                &[
                    ".....ooo...",
                    "....ohhbo..",
                    "...ohhhbo..",
                    "..ohhhbbbo.",
                    "ooohbbbbDo.",
                    "ohbbbbDDDo.",
                    ".oDDo..oDDo",
                    ".oooo..oooo",
                ],
            ],
        ));
        list.push(hb_pixel_entry(
            "owl",
            "Owl",
            sig(2.4, 0.88, 0.60, 0.68, 0.05, 0.25, 0.0, 0.55),
            &[
                &[
                    ".oo.....oo.",
                    "oOOoooooOOo",
                    "oOLLLLLLLOo",
                    "oOLEoLoELOo",
                    "oOLLLyLLGOo",
                    ".oOLLLGGGo.",
                    ".oGGGGGGGo.",
                    "..oyo.oyo..",
                ],
                &[
                    ".oo.....oo.",
                    "oOOoooooOOo",
                    "oOLLLLLLLOo",
                    "oOLEoLoELOo",
                    "oOLLLyLLGOo",
                    "ooOLLLGGGoo",
                    ".oGGGGGGGo.",
                    "..oyo.oyo..",
                ],
            ],
        ));
        list.push(hb_pixel_entry(
            "eagle",
            "Eagle",
            sig(5.5, 0.94, 0.52, 0.64, 0.15, 0.32, 0.0, 0.48),
            &[
                &[
                    ".oo.......oo.",
                    "oZZoo.ooo.oZo",
                    "oZZZZoHHHoZZo",
                    "oZZZZoHHyoZZo",
                    ".oZZZZGGGZZo.",
                    "..oGGGGGGGo..",
                    "...oyo.oyo...",
                    "...ooo.ooo...",
                ],
                &[
                    ".............",
                    ".oo.......oo.",
                    "oZZoo.ooo.oZo",
                    "oZZZZoHHHoZZo",
                    "oZZZZoHHyoZZo",
                    ".oZZZZGGGZZo.",
                    "..oGGGGGGGo..",
                    "...oyo.oyo...",
                ],
            ],
        ));
        list.push(hb_pixel_entry(
            "bee",
            "Bee",
            sig(1.5, 0.05, 0.10, 0.30, 0.0, 0.10, 0.0, 0.85),
            &[
                &[".oo...oo.", "ojjo.ojjo", "oiIiIiIio", ".oIiIiIo.", "..ooooo.."],
                &["..oo.oo..", ".ojjjjjo.", "oiIiIiIio", ".oIiIiIo.", "..ooooo.."],
            ],
        ));
        list.push(hb_pixel_entry(
            "camel",
            "Camel",
            sig(320.0, 0.04, 0.38, 0.12, 0.02, 0.82, 0.05, 0.78),
            &[
                &[
                    "..ooo..ooo..",
                    ".oxxxooxxxo.",
                    ".oxxxxxXXXoo",
                    "oxxxxxXXXXXo",
                    "oxxxXXXXXXo.",
                    ".oXXo..oXXo.",
                    ".oXXo..oXXo.",
                    ".oooo..oooo.",
                ],
                &[
                    "..ooo..ooo..",
                    ".oxxxooxxxo.",
                    ".oxxxxxXXXoo",
                    "oxxxxxXXXXXo",
                    "oxxxXXXXXXo.",
                    "..oXXo.oXXo.",
                    "..oXXo.oXXo.",
                    "..oooo.oooo.",
                ],
            ],
        ));
        list.push(hb_pixel_entry(
            "frog",
            "Frog",
            sig(1.6, 0.65, 0.05, 0.35, 0.90, 0.25, 0.0, 0.45),
            &[
                &[".ooo..ooo.", "ovwvoovwvo", "ovvvvvVVVo", "ovVVVVdddo", ".ovVVdddo.", ".oVo..oVo."],
                &[".ooo..ooo.", "ovwvoovwvo", "ovvvvvVVVo", "ovVVVVdddo", ".ovVVdddo.", "oVVo..oVVo"],
            ],
        ));
        list.push(hb_pixel_entry(
            "whale",
            "Whale",
            sig(420.0, 0.65, 0.50, 0.80, 1.00, 0.02, 0.0, 0.40),
            &[
                &[
                    ".....oo........",
                    "...ouuuoo......",
                    ".ouuuuuuUUo.oo.",
                    "ouuuuuUUUUUouUo",
                    "ououuUUUUUUUUo.",
                    ".ozzzzzzzzzUo..",
                    "..oooooooooo...",
                ],
                &[
                    ".....oo........",
                    "...ouuuoo......",
                    ".ouuuuuuUUo.oo.",
                    "ouuuuuUUUUUouUo",
                    "ououuUUUUUUUUo.",
                    ".ozzzzzzzzzUo..",
                    "..oooooooooo...",
                ],
            ],
        ));

        // --- Part 3: The 5 newly generated real-life animals from `fauna_gen.rs` ---
        for g in generate_five_new_animals() {
            list.push(decode_generated(&g));
        }

        list
    })
}

/// Select the closest matching Method B pixel animal from the full 37-animal catalog using
/// purely the continuous `FaunaGenome` trait vector (no species enum in `soc-biology`!).
pub fn select_animal_for_genome(a: &AnimalIndividual) -> &'static PixelAnimalSprite {
    let g = &a.genome;
    let log_mass = g.adult_mass_kg().max(1.0).ln();
    let carn = g.carnivory_0_1();
    let fur = g.genes[3];
    let cold = g.genes[7];
    let aquatic = g.genes[27];
    let limb = g.limb_aspect();
    let horn = g.horn_bone_alloc();
    let light = g.coat_lightness();

    let catalog = fauna_catalog();
    let mut best_idx = 0usize;
    let mut best_dist = f32::INFINITY;

    for (idx, spr) in catalog.iter().enumerate() {
        // Keep purely marine whale/fish off dry land unless aquatic tolerance is high
        if (spr.key == "whale" || spr.key == "fish") && aquatic < 0.72 {
            continue;
        }
        let s = spr.traits;
        let dm = (log_mass - s.mass_kg.max(1.0).ln()) * 0.55;
        let dc = (carn - s.carnivory) * 2.2;
        let df = (fur - s.fur_insulation) * 1.1;
        let dk = (cold - s.cold_tolerance) * 0.9;
        let da = (aquatic - s.aquatic) * 1.6;
        let dl = (limb - s.limb_aspect) * 1.3;
        let dh = (horn - s.horn_alloc) * 1.5;
        let dw = (light - s.coat_lightness) * 0.75;
        let dist = dm * dm + dc * dc + df * df + dk * dk + da * da + dl * dl + dh * dh + dw * dw;
        if dist < best_dist {
            best_dist = dist;
            best_idx = idx;
        }
    }
    &catalog[best_idx]
}

/// Draw an `AnimalIndividual` on the 2D map using Method B native pixel stamps (side-profile,
/// horizontal flip, 2-frame stride animation, grounded shadow).
pub fn draw_pixel_fauna_animal(
    img: &mut RgbImage,
    a: &AnimalIndividual,
    sx: f32,
    sy: f32,
    scale: f32,
    sim_tick: u64,
) {
    let spr = select_animal_for_genome(a);
    let fx = sx.round() as i32;
    let fy = sy.round() as i32;

    // Deterministic horizontal facing (right or left) + per-ID stride phase so herds never lockstep
    let flip_left = (a.id.wrapping_mul(2_654_435_761) >> 16) & 1 == 1;
    let frame_count = spr.frames.len().clamp(1, 2); // cycle walk frames 0..1
    let frame_idx = ((sim_tick / 3 + a.id) % frame_count as u64) as usize;

    let half_w = ((spr.width as f32 * 0.5 - 1.0) * scale).round().max(1.0) as i32;
    draw_pixel_shadow(img, fx, fy, half_w, scale.round() as i32);
    spr.blit_nn(img, fx, fy, scale, flip_left, frame_idx);
}

// =================================================================================================
// DECK SHOWCASE PLATE EXPORTER (100% genuine compiled output for `deckgen` PDF presentation!)
// =================================================================================================

fn fill_rect_rgb(img: &mut RgbImage, x0: i32, y0: i32, w: i32, h: i32, rgb: [u8; 3]) {
    for y in y0..(y0 + h) {
        for x in x0..(x0 + w) {
            blend_pixel(img, x, y, rgb, 1.0);
        }
    }
}

fn draw_rect_border(img: &mut RgbImage, x0: i32, y0: i32, w: i32, h: i32, rgb: [u8; 3]) {
    for x in x0..(x0 + w) {
        blend_pixel(img, x, y0, rgb, 1.0);
        blend_pixel(img, x, y0 + h - 1, rgb, 1.0);
    }
    for y in y0..(y0 + h) {
        blend_pixel(img, x0, y, rgb, 1.0);
        blend_pixel(img, x0 + w - 1, y, rgb, 1.0);
    }
}

fn blit_ascii_grid_nn(
    img: &mut RgbImage,
    rows: &[String],
    x0: i32,
    y0: i32,
    scale: i32,
    flip_left: bool,
) {
    let h = rows.len();
    let w = rows.first().map_or(0, String::len);
    for (y, row) in rows.iter().enumerate() {
        for (x, ch) in row.chars().enumerate() {
            if ch == '.' {
                continue;
            }
            if let Some(rgb) = humanbox_pixel_color(ch) {
                let dx = if flip_left { w - 1 - x } else { x };
                let bx = x0 + (dx as i32) * scale;
                let by = y0 + (y as i32) * scale;
                for oy in 0..scale {
                    for ox in 0..scale {
                        blend_pixel(img, bx + ox, by + oy, rgb, 1.0);
                    }
                }
            }
        }
    }
    let _ = h;
}

/// Paint a crisp 5×7 bitmap micro-label directly onto an `RgbImage` (zero external font deps).
fn draw_micro_text(img: &mut RgbImage, x0: i32, y0: i32, text: &str, scale: i32, rgb: [u8; 3]) {
    let mut cx = x0;
    for ch in text.chars() {
        let bits = glyph_5x7(ch.to_ascii_uppercase());
        for (row, &mask) in bits.iter().enumerate() {
            for col in 0..5 {
                if (mask >> (4 - col)) & 1 == 1 {
                    fill_rect_rgb(img, cx + col * scale, y0 + (row as i32) * scale, scale, scale, rgb);
                }
            }
        }
        cx += 6 * scale;
    }
}

fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch {
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x12, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x06, 0x08, 0x10, 0x1F],
        '3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x0E, 0x10, 0x1E, 0x11, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x1C],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        ':' => [0x00, 0x04, 0x00, 0x00, 0x00, 0x04, 0x00],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04],
        '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        _ => [0x00; 7],
    }
}

/// Export all crisp nearest-neighbor showcase PNG plates directly from the compiled Rust Method B
/// renderer and `fauna_gen` generator into `out_dir` (for visual verification and `deckgen`).
pub fn export_method_b_deck_plates(out_dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(out_dir).map_err(|e| format!("create_dir_all: {e}"))?;
    let catalog = fauna_catalog();
    let generated = generate_five_new_animals();

    let grass_bg = [125, 139, 74]; // exact `thehumanbox` GRASS.base
    let grass_lt = [136, 150, 82];
    let card_bg = [238, 232, 218]; // warm parchment studio backdrop
    let card_border = [184, 174, 154];

    // 1. Plate: All 32 `thehumanbox` starting real-life animals (8 cols × 4 rows, exact 16:9 1280×720)
    {
        let (pw, ph) = (1280u32, 720u32);
        let mut img = RgbImage::from_pixel(pw, ph, Rgb(card_bg));
        let hb_only: Vec<&PixelAnimalSprite> =
            catalog.iter().filter(|s| s.origin == FaunaOrigin::Humanbox).collect();
        let cols = 8i32;
        let cell_w = 152i32;
        let cell_h = 166i32;
        let pad_x = 32i32;
        let pad_y = 28i32;
        for (i, spr) in hb_only.iter().enumerate() {
            let c = (i as i32) % cols;
            let r = (i as i32) / cols;
            let bx = pad_x + c * cell_w;
            let by = pad_y + r * cell_h;
            fill_rect_rgb(&mut img, bx + 5, by + 5, cell_w - 10, cell_h - 34, grass_bg);
            draw_rect_border(&mut img, bx + 5, by + 5, cell_w - 10, cell_h - 34, card_border);
            let scale = if spr.height >= 12 || spr.width >= 14 { 5 } else if spr.width >= 10 { 6 } else { 8 };
            let cx = bx + cell_w / 2;
            let fy = by + cell_h - 46;
            draw_pixel_shadow(&mut img, cx, fy, ((spr.width as i32 * scale) / 2 - scale).max(6), (scale / 2).max(2));
            spr.blit_nn(&mut img, cx, fy, scale as f32, false, 0);
            draw_micro_text(&mut img, bx + 10, by + cell_h - 22, spr.display_name, 2, INK_RGB);
        }
        img.save(out_dir.join("plate_humanbox_32_fauna.png"))
            .map_err(|e| format!("save plate_humanbox_32_fauna: {e}"))?;
    }

    // 2. Plate: Verbatim `people.png` humans showcase (5 ages × 5 clothing eras, exact 16:9 1280×720)
    {
        let (pw, ph) = (1280u32, 720u32);
        let mut img = RgbImage::from_pixel(pw, ph, Rgb(card_bg));
        let era_names = ["ERA 0: HIDES", "ERA 1: ROBES", "ERA 2: COATS", "ERA 3: SUITS", "ERA 4: SPACE"];
        let stage_names = ["INFANT", "CHILD", "TEEN", "ADULT", "ELDER"];
        let col_w = 240i32;
        let row_h = 124i32;
        for (era, ename) in era_names.iter().enumerate() {
            let ex = 40 + (era as i32) * col_w;
            draw_micro_text(&mut img, ex + 10, 22, ename, 2, INK_RGB);
            for (stage, sname) in stage_names.iter().enumerate() {
                let ey = 54 + (stage as i32) * row_h;
                fill_rect_rgb(&mut img, ex + 6, ey + 5, col_w - 14, row_h - 12, grass_bg);
                draw_rect_border(&mut img, ex + 6, ey + 5, col_w - 14, row_h - 12, card_border);
                let row_m = (stage as u32) * HUMAN_APPEARANCES + ((era as u32) % HUMAN_APPEARANCES);
                let row_f = HUMAN_STAGE_COUNT * HUMAN_APPEARANCES
                    + (stage as u32) * HUMAN_APPEARANCES
                    + ((era as u32 + 2) % HUMAN_APPEARANCES);
                let col_r = (era as u32) * 8;
                let col_l = (era as u32) * 8 + 4 + 1;
                let scale = 4;
                let fy = ey + row_h - 24;
                draw_pixel_shadow(&mut img, ex + 74, fy, 14, 3);
                blit_humanbox_cell_nn(&mut img, col_r, row_m, ex + 74, fy, scale as f32);
                draw_pixel_shadow(&mut img, ex + 162, fy, 14, 3);
                blit_humanbox_cell_nn(&mut img, col_l, row_f, ex + 162, fy, scale as f32);
                if era == 0 {
                    draw_micro_text(&mut img, ex + 12, ey + row_h - 20, sname, 2, [242, 238, 224]);
                }
            }
        }
        img.save(out_dir.join("plate_humanbox_people_verbatim.png"))
            .map_err(|e| format!("save plate_humanbox_people_verbatim: {e}"))?;
    }

    // 3. Plate: 3-Stage Generator Pipeline Anatomy (Moose, Giraffe, Rhino — exact 16:9 1280×720)
    {
        let (pw, ph) = (1280u32, 720u32);
        let mut img = RgbImage::from_pixel(pw, ph, Rgb(card_bg));
        let stages = ["1. FORM HULL", "2. NW 3-TONE SHADE", "3. 4-CONN INK", "4. STRIDE + FLIP"];
        for (ci, st) in stages.iter().enumerate() {
            draw_micro_text(&mut img, 40 + (ci as i32) * 308, 22, st, 2, INK_RGB);
        }
        for (ri, idx) in [0usize, 3, 4].iter().enumerate() {
            let g = &generated[*idx];
            let ry = 54 + (ri as i32) * 218;
            let scale = if g.height >= 16 { 9 } else { 10 };
            let grids: [(&[String], bool); 4] = [
                (&g.stage_silhouette, false),
                (&g.stage_shaded, false),
                (&g.frames[0], false),
                (&g.frames[1], true),
            ];
            for (ci, (rows, flip)) in grids.iter().enumerate() {
                let bx = 30 + (ci as i32) * 308;
                fill_rect_rgb(&mut img, bx, ry, 286, 184, if ci == 0 { [218, 212, 198] } else { grass_bg });
                draw_rect_border(&mut img, bx, ry, 286, 184, card_border);
                let gw = (g.width as i32) * scale;
                let gh = (g.height as i32) * scale;
                let ox = bx + (286 - gw) / 2;
                let oy = ry + (174 - gh) / 2;
                if ci >= 2 {
                    draw_pixel_shadow(&mut img, bx + 143, oy + gh, (gw / 2 - scale).max(16), 4);
                }
                blit_ascii_grid_nn(&mut img, rows, ox, oy, scale, *flip);
            }
            draw_micro_text(&mut img, 34, ry + 190, g.display_name, 2, INK_RGB);
        }
        img.save(out_dir.join("plate_generator_pipeline.png"))
            .map_err(|e| format!("save plate_generator_pipeline: {e}"))?;
    }

    // 4. Hero Showcase Plate: All 5 Newly Generated Real-Life Animals + Verbatim Humans (exact 16:9 1280×720)
    {
        let (pw, ph) = (1280u32, 720u32);
        let mut img = RgbImage::from_pixel(pw, ph, Rgb(grass_bg));
        fill_rect_rgb(&mut img, 0, 0, pw as i32, 200, grass_lt);
        fill_rect_rgb(&mut img, 0, 490, pw as i32, 230, [143, 156, 85]);
        fill_rect_rgb(&mut img, 910, 0, 370, 265, [96, 141, 132]);
        fill_rect_rgb(&mut img, 950, 0, 330, 225, [61, 111, 116]);

        let people_spots = [(150, 340, 0u32, 18u32), (285, 375, 8, 49), (1085, 425, 4, 20)];
        for (px, py, col, row) in people_spots {
            draw_pixel_shadow(&mut img, px, py, 24, 6);
            blit_humanbox_cell_nn(&mut img, col, row, px, py, 6.0);
        }

        let animal_spots: [(usize, i32, i32, i32, bool); 5] = [
            (0, 520, 285, 10, false),  // Moose
            (1, 235, 620, 10, false),  // Bison
            (2, 1040, 245, 10, true),  // Otter by river
            (3, 845, 550, 10, true),   // Giraffe
            (4, 575, 635, 10, false),  // Rhino
        ];
        for (idx, ax, ay, sc, flip) in animal_spots {
            let g = &generated[idx];
            let gw = (g.width as i32) * sc;
            let gh = (g.height as i32) * sc;
            draw_pixel_shadow(&mut img, ax, ay, (gw / 2 - sc).max(20), sc / 2);
            blit_ascii_grid_nn(&mut img, &g.frames[0], ax - gw / 2, ay - gh, sc, flip);
            let label_w = (g.display_name.len() as i32) * 12 + 22;
            fill_rect_rgb(&mut img, ax - label_w / 2, ay + 10, label_w, 26, [238, 232, 218]);
            draw_rect_border(&mut img, ax - label_w / 2, ay + 10, label_w, 26, INK_RGB);
            draw_micro_text(&mut img, ax - label_w / 2 + 12, ay + 16, g.display_name, 2, INK_RGB);
        }
        img.save(out_dir.join("plate_hero_5_generated.png"))
            .map_err(|e| format!("save plate_hero_5_generated: {e}"))?;
    }

    // 5. Dedicated Widescreen 16:9 Card Plate for EACH of the 5 Newly Generated Real-Life Animals
    //    Left: Hero 24x magnification + verbatim human scale ref. Right: 2x2 grid of animation poses!
    for g in &generated {
        let (pw, ph) = (1280u32, 720u32);
        let mut img = RgbImage::from_pixel(pw, ph, Rgb(card_bg));

        // Left Hero panel (740 x 664)
        fill_rect_rgb(&mut img, 28, 28, 740, 664, grass_bg);
        draw_rect_border(&mut img, 28, 28, 740, 664, card_border);
        let hero_sc = if g.height >= 16 { 26 } else if g.height >= 13 { 28 } else { 30 };
        let gw = (g.width as i32) * hero_sc;
        let gh = (g.height as i32) * hero_sc;
        let hx = 472 - gw / 2;
        let hy = 28 + (620 - gh) / 2 + 14;
        draw_pixel_shadow(&mut img, 472, hy + gh, (gw / 2 - hero_sc).max(40), hero_sc / 3);
        blit_ascii_grid_nn(&mut img, &g.frames[0], hx, hy, hero_sc, false);

        // Verbatim `people.png` adult scale reference on left edge
        let ref_sc = (hero_sc / 2).clamp(10, 13);
        draw_pixel_shadow(&mut img, 126, hy + gh, 4 * ref_sc, ref_sc / 2);
        blit_humanbox_cell_nn(&mut img, 0, 18, 126, hy + gh, ref_sc as f32);
        draw_micro_text(&mut img, 50, 658, "HUMAN SCALE REF", 2, [242, 238, 224]);

        // Right 2×2 grid of Walk 0, Stride 1, Left Flip, Rest/Graze (or 3× Map Scale)
        let sub_w = 226i32;
        let sub_h = 320i32;
        let sub_sc = if g.height >= 16 { 11 } else { 12 };
        let labels = [
            "WALK FRAME 0",
            "STRIDE FRAME 1",
            "LEFT FLIP",
            if g.frames.len() >= 3 { "REST / GRAZE" } else { "3X MAP SCALE" },
        ];
        for (i, lbl) in labels.iter().enumerate() {
            let col = (i as i32) % 2;
            let row = (i as i32) / 2;
            let sx = 790 + col * (sub_w + 18);
            let sy = 28 + row * (sub_h + 24);
            fill_rect_rgb(&mut img, sx, sy, sub_w, sub_h, grass_bg);
            draw_rect_border(&mut img, sx, sy, sub_w, sub_h, card_border);
            let (rows, flip, sc) = match i {
                0 => (&g.frames[0], false, sub_sc),
                1 => (&g.frames[1], false, sub_sc),
                2 => (&g.frames[0], true, sub_sc),
                _ => {
                    if g.frames.len() >= 3 {
                        (&g.frames[2], false, sub_sc)
                    } else {
                        (&g.frames[0], false, 5)
                    }
                }
            };
            let sw = (g.width as i32) * sc;
            let sh = (g.height as i32) * sc;
            let ox = sx + (sub_w - sw) / 2;
            let oy = sy + (sub_h - 46 - sh) / 2 + 4;
            draw_pixel_shadow(&mut img, sx + sub_w / 2, oy + sh, (sw / 2 - sc).max(8), (sc / 3).max(2));
            blit_ascii_grid_nn(&mut img, rows, ox, oy, sc, flip);
            fill_rect_rgb(&mut img, sx + 1, sy + sub_h - 38, sub_w - 2, 37, card_bg);
            draw_micro_text(&mut img, sx + 14, sy + sub_h - 26, lbl, 2, INK_RGB);
        }

        img.save(out_dir.join(format!("plate_gen_{}.png", g.key)))
            .map_err(|e| format!("save plate_gen_{}: {e}", g.key))?;
    }

    // Write structured metadata manifest for all 5 generated animals (latin name, biome, cues, grids)
    let manifest: Vec<serde_json::Value> = generated
        .iter()
        .map(|g| {
            serde_json::json!({
                "key": g.key,
                "display_name": g.display_name,
                "latin_name": g.latin_name,
                "biome_note": g.biome_note,
                "silhouette_cues": g.silhouette_cues,
                "width": g.width,
                "height": g.height,
                "frame_count": g.frames.len(),
                "frames": g.frames,
            })
        })
        .collect();
    let json_text = serde_json::to_string_pretty(&manifest)
        .map_err(|e| format!("serialize manifest: {e}"))?;
    std::fs::write(out_dir.join("generated_animals.json"), json_text)
        .map_err(|e| format!("write manifest: {e}"))?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn humanbox_people_atlas_decodes_exact_verbatim_dimensions() {
        let atlas = people_atlas();
        assert_eq!(atlas.dimensions(), (1280, 1920));
        // Spot-check that adult male hide cell (col=0, row=18) has non-transparent pixels.
        let mut opaque = 0usize;
        for y in 0..HUMAN_ATLAS_CELL {
            for x in 0..HUMAN_ATLAS_CELL {
                if atlas.get_pixel(x, 18 * HUMAN_ATLAS_CELL + y).0[3] > 0 {
                    opaque += 1;
                }
            }
        }
        assert!(opaque >= 90, "expected full verbatim adult pixel sprite, found {opaque} opaque px");
    }

    #[test]
    fn unified_catalog_contains_32_humanbox_and_5_unique_generated_animals() {
        let cat = fauna_catalog();
        assert_eq!(cat.len(), 37);

        let mut hb_keys = HashSet::new();
        let mut gen_keys = HashSet::new();
        for s in cat {
            assert!(!s.frames.is_empty(), "{} has no frames", s.key);
            assert!(s.width >= 4 && s.height >= 4, "{} tiny bounds", s.key);
            match s.origin {
                FaunaOrigin::Humanbox => assert!(hb_keys.insert(s.key), "dup humanbox {}", s.key),
                FaunaOrigin::GeneratedNew => assert!(gen_keys.insert(s.key), "dup gen {}", s.key),
            }
        }
        assert_eq!(hb_keys.len(), 32);
        assert_eq!(gen_keys.len(), 5);
        for gk in &gen_keys {
            assert!(
                !hb_keys.contains(gk),
                "generated real-life animal '{gk}' must not already exist in humanbox!"
            );
        }
    }
}
