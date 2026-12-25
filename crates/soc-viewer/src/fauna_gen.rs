//! Deterministic Method B pixel-fauna generator following `1homsi/thehumanbox`'s native
//! integer-grid pixel art grammar (`art-palette.ts` + `pixel-fauna.ts`, MIT).
//!
//! Uses exclusively `thehumanbox`'s warm earthy palette (`INK = [43, 33, 23]`, top-left NW
//! light source, 2–3 flat tones per material, horizontal side-profile silhouettes facing right
//! with downward leg columns and automatic 4-connected warm `INK` outer contours) to synthesize
//! 5 real-life animals absent from both `thehumanbox` and `society`:
//!
//! 1. `moose`   — Boreal palmate-antlered megafauna (*Alces alces*)
//! 2. `bison`   — Shaggy-maned steppe megafauna (*Bison bison*)
//! 3. `otter`   — Cream-throated semi-aquatic riverbank carnivore (*Lontra canadensis*)
//! 4. `giraffe` — Towering reticulated savanna browser (*Giraffa camelopardalis*)
//! 5. `rhino`   — Dual-horned armored savanna megafauna (*Diceros bicornis*)

/// Exact shared `thehumanbox` warm dark outline ink (`art-palette.ts`). Never pure black.
pub const INK_RGB: [u8; 3] = [43, 33, 23];

/// Exact `thehumanbox` pixel-fauna palette lookup (`art-palette.ts` + `pixel-fauna.ts`).
pub fn humanbox_pixel_color(ch: char) -> Option<[u8; 3]> {
    Some(match ch {
        'o' | 'I' => INK_RGB,
        'B' | 'h' | 'M' => [142, 102, 66], // HIDE_LIT
        'b' | 'O' | 'Z' => [110, 77, 48],  // HIDE_MID
        'D' | 'm' | 'G' => [78, 54, 34],   // HIDE_SHADE
        'S' | 'e' | 'L' | 'T' => [205, 181, 136], // SAND.light
        's' | 'P' => [169, 148, 112],      // SAND.wet
        'w' | 'z' | 'H' => [236, 238, 228], // SNOW.lit
        'W' | 'j' => [183, 193, 192],      // SNOW.shade
        'k' => [60, 53, 46],               // ROCK.deep
        'p' => [206, 148, 136],            // SNOUT_PINK
        'r' => [176, 66, 52],              // CRIMSON_MID
        'R' => [118, 48, 30],              // CRIMSON_SHADE
        'y' | 'i' | 'E' | 'l' => [214, 174, 78], // GOLD_LIT
        'Y' | '3' => [184, 138, 54],       // GOLD_MID
        '4' => [138, 96, 36],              // GOLD_SHADE
        'Q' | 'f' => [196, 104, 62],       // FOX_LIT
        'F' => [168, 74, 44],              // FOX_MID
        'n' | '1' | 'q' => [176, 164, 139], // ROCK.lit
        'N' => [133, 123, 105],            // ROCK.mid
        '2' => [90, 81, 71],               // ROCK.shade
        'x' | 'J' => [199, 164, 104],      // SAND.desert
        'X' => [168, 133, 78],             // SAND.dune
        'v' | 'a' => [143, 156, 85],       // GRASS.light
        'K' => [107, 127, 63],             // GRASS.lush
        'V' | 'A' | 'C' => [79, 104, 56],  // FOREST.mid
        'd' => [61, 82, 48],               // FOREST.dark
        'u' => [46, 101, 105],             // OCEAN.shelf
        'U' => [35, 80, 93],               // OCEAN.open
        'g' => [95, 110, 72],              // BIOME_TONES.wetland
        't' => [52, 98, 104],              // FRESH_WATER.deep
        'c' => [96, 141, 132],             // FRESH_WATER.edge
        _ => return None,
    })
}

/// 3-tone material ramp built strictly from `thehumanbox` palette symbols (`lit`, `mid`, `shade`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MaterialRamp {
    pub lit: char,
    pub mid: char,
    pub shade: char,
}

pub const RAMP_HIDE: MaterialRamp = MaterialRamp { lit: 'B', mid: 'b', shade: 'D' };
pub const RAMP_DARK_FUR: MaterialRamp = MaterialRamp { lit: 'b', mid: 'D', shade: 'k' };
pub const RAMP_OCHRE: MaterialRamp = MaterialRamp { lit: 'y', mid: 'x', shade: 'X' };
pub const RAMP_SLATE: MaterialRamp = MaterialRamp { lit: 'n', mid: 'N', shade: '2' };

/// Continuous ecological/morphological trait anchor used to match `soc_biology::FaunaGenome`
/// vectors in `soc-viewer` without baking fixed species IDs into `soc-biology`.
#[derive(Debug, Clone, Copy)]
pub struct FaunaTraitSignature {
    pub mass_kg: f32,
    pub carnivory: f32,
    pub fur_insulation: f32,
    pub cold_tolerance: f32,
    pub aquatic: f32,
    pub limb_aspect: f32,
    pub horn_alloc: f32,
    pub coat_lightness: f32,
}

/// Complete generated pixel-fauna sprite asset (exact `thehumanbox` `Frames` format).
#[derive(Debug, Clone)]
pub struct GeneratedFauna {
    pub key: &'static str,
    pub display_name: &'static str,
    pub latin_name: &'static str,
    pub biome_note: &'static str,
    pub silhouette_cues: &'static str,
    pub width: usize,
    pub height: usize,
    pub traits: FaunaTraitSignature,
    /// Animation frames (`walk_0`, `walk_1`, and optional `rest`/`graze` frame 2).
    pub frames: Vec<Vec<String>>,
    /// Intermediate pipeline inspection layers for Frame 0 (unshaded silhouette, shaded interior, final outlined).
    pub stage_silhouette: Vec<String>,
    pub stage_shaded: Vec<String>,
}

/// Mutable integer pixel canvas implementing the 3-stage `thehumanbox` raster pipeline:
/// 1. Anatomical interior rasterization (`fill_rect`, `fill_ellipse`, `set_material`, `set_accent`)
/// 2. Automatic top-left (NW) directional 3-tone shading per material ramp
/// 3. Automatic 4-connected warm `INK` (`'o'`) outer contour pass
struct BlueprintCanvas {
    w: usize,
    h: usize,
    /// Per-cell base material ramp (`None` = transparent background).
    mat: Vec<Option<MaterialRamp>>,
    /// Explicit accent override stamped after directional shading (eyes, horns, spots, plates, throat).
    accent: Vec<Option<char>>,
    /// Optional forced shade bias (`-1` deeper shade, `0` auto NW light, `+1` highlight).
    shade_bias: Vec<i8>,
}

impl BlueprintCanvas {
    fn new(w: usize, h: usize) -> Self {
        Self {
            w,
            h,
            mat: vec![None; w * h],
            accent: vec![None; w * h],
            shade_bias: vec![0; w * h],
        }
    }

    #[inline]
    fn idx(&self, x: i32, y: i32) -> Option<usize> {
        if x >= 0 && y >= 0 && (x as usize) < self.w && (y as usize) < self.h {
            Some((y as usize) * self.w + (x as usize))
        } else {
            None
        }
    }

    fn set_mat(&mut self, x: i32, y: i32, ramp: MaterialRamp) {
        if let Some(i) = self.idx(x, y) {
            self.mat[i] = Some(ramp);
        }
    }

    fn set_bias(&mut self, x: i32, y: i32, bias: i8) {
        if let Some(i) = self.idx(x, y) {
            self.shade_bias[i] = bias;
        }
    }

    fn set_accent(&mut self, x: i32, y: i32, ch: char) {
        if let Some(i) = self.idx(x, y) {
            self.accent[i] = Some(ch);
            if self.mat[i].is_none() {
                self.mat[i] = Some(RAMP_HIDE);
            }
        }
    }

    fn fill_rect(&mut self, x0: i32, y0: i32, rw: i32, rh: i32, ramp: MaterialRamp) {
        for y in y0..(y0 + rh) {
            for x in x0..(x0 + rw) {
                self.set_mat(x, y, ramp);
            }
        }
    }

    fn fill_rect_bias(&mut self, x0: i32, y0: i32, rw: i32, rh: i32, ramp: MaterialRamp, bias: i8) {
        for y in y0..(y0 + rh) {
            for x in x0..(x0 + rw) {
                self.set_mat(x, y, ramp);
                self.set_bias(x, y, bias);
            }
        }
    }

    fn is_filled(&self, x: i32, y: i32) -> bool {
        self.idx(x, y).is_some_and(|i| self.mat[i].is_some() || self.accent[i].is_some())
    }

    /// Stage 1 export: flat unshaded silhouette (`#` where filled, `.` where empty).
    fn export_silhouette(&self) -> Vec<String> {
        let mut rows = Vec::with_capacity(self.h);
        for y in 0..self.h {
            let mut s = String::with_capacity(self.w);
            for x in 0..self.w {
                let i = y * self.w + x;
                let ch = if let Some(m) = self.mat[i] {
                    m.mid
                } else {
                    self.accent[i].unwrap_or('.')
                };
                s.push(ch);
            }
            rows.push(s);
        }
        rows
    }

    /// Stage 2: Apply top-left (NW) directional 3-tone shading across every filled material cell,
    /// then stamp explicit high-contrast anatomical landmarks (horns, spots, eyes, cream throat).
    fn shade_interior(&self) -> Vec<Vec<char>> {
        let mut grid = vec![vec!['.'; self.w]; self.h];
        for (y, row) in grid.iter_mut().enumerate() {
            for (x, cell) in row.iter_mut().enumerate() {
                let i = y * self.w + x;
                if let Some(acc) = self.accent[i] {
                    *cell = acc;
                    continue;
                }
                let Some(ramp) = self.mat[i] else {
                    continue;
                };
                let ix = x as i32;
                let iy = y as i32;
                let open_top = !self.is_filled(ix, iy - 1);
                let open_left = !self.is_filled(ix - 1, iy);
                let open_bot = !self.is_filled(ix, iy + 1);
                let open_right = !self.is_filled(ix + 1, iy);
                let bias = self.shade_bias[i];

                *cell = if bias < 0 {
                    ramp.shade
                } else if bias > 0 {
                    ramp.lit
                } else if (open_bot && !open_top) || (open_right && open_bot) {
                    ramp.shade
                } else if open_top || (open_left && !open_bot) {
                    ramp.lit
                } else {
                    ramp.mid
                };
            }
        }
        grid
    }

    /// Stage 3: Wrap interior pixels in a crisp 4-connected warm `INK` (`'o'`) silhouette contour.
    /// Guarantees every generated frame has an exact `thehumanbox` closed outline and uniform bounds.
    fn finish_with_ink(&self) -> (Vec<String>, Vec<String>, Vec<String>) {
        let sil = self.export_silhouette();
        let shaded_grid = self.shade_interior();
        let shaded: Vec<String> = shaded_grid.iter().map(|r| r.iter().collect()).collect();

        let mut outlined = shaded_grid.clone();
        for (y, row) in outlined.iter_mut().enumerate() {
            for (x, cell) in row.iter_mut().enumerate() {
                if *cell != '.' {
                    continue;
                }
                let ix = x as i32;
                let iy = y as i32;
                let touches = self.is_filled(ix - 1, iy)
                    || self.is_filled(ix + 1, iy)
                    || self.is_filled(ix, iy - 1)
                    || self.is_filled(ix, iy + 1);
                if touches {
                    *cell = 'o';
                }
            }
        }
        let final_rows: Vec<String> = outlined.into_iter().map(|r| r.into_iter().collect()).collect();
        (sil, shaded, final_rows)
    }
}

/// Build the 5 real-life animals absent from `1homsi/thehumanbox` and `society`.
pub fn generate_five_new_animals() -> Vec<GeneratedFauna> {
    vec![
        generate_moose(),
        generate_bison(),
        generate_otter(),
        generate_giraffe(),
        generate_rhino(),
    ]
}

// -------------------------------------------------------------------------------------------------
// 1. MOOSE (Alces alces) — 16×14 px, 3 frames (Walk A, Walk B, Resting)
//    Distinct landmarks: broad palmate shovel antlers, high humped shoulders, overhanging bell
//    muzzle with chin dewlap, tall pale-tan stilt legs, short bob tail.
// -------------------------------------------------------------------------------------------------
fn build_moose_frame(pose: u8) -> (Vec<String>, Vec<String>, Vec<String>) {
    let mut c = BlueprintCanvas::new(16, 14);
    let resting = pose == 2;
    let dy = if resting { 3 } else { 0 };

    // Palmate shovel antlers in SAND.light ('S') & SAND.wet ('s') above the crown
    c.set_accent(9, 1 + dy, 'S');
    c.set_accent(10, 1 + dy, 'S');
    c.set_accent(12, 1 + dy, 'S');
    c.set_accent(13, 1 + dy, 'S');
    c.set_accent(10, 2 + dy, 'S');
    c.set_accent(11, 2 + dy, 's');
    c.set_accent(12, 2 + dy, 'S');
    c.set_accent(11, 3 + dy, 's');

    // High humped shoulder & dark boreal torso
    c.fill_rect(3, 5 + dy, 7, 4, RAMP_DARK_FUR);
    c.fill_rect(6, 4 + dy, 4, 2, RAMP_DARK_FUR); // tall shoulder hump
    c.set_mat(2, 6 + dy, RAMP_DARK_FUR); // short stub tail

    // Strong neck + iconic long overhanging moose muzzle & bell dewlap
    c.fill_rect(9, 4 + dy, 3, 4, RAMP_DARK_FUR);
    c.fill_rect(11, 4 + dy, 4, 2, RAMP_HIDE); // long Roman muzzle
    c.set_mat(14, 5 + dy, RAMP_HIDE);
    c.set_bias(14, 5 + dy, -1); // rounded nose droop
    c.set_accent(12, 4 + dy, 'o'); // dark eye
    c.set_mat(11, 6 + dy, RAMP_DARK_FUR); // chin bell/dewlap
    c.set_bias(11, 6 + dy, -1);

    // Tall slender moose stilt legs (2 clean separated leg columns with open grass gap!)
    if !resting {
        let (rl, fl) = if pose == 0 { (4, 10) } else { (5, 9) };
        for lx in [rl, fl] {
            c.set_accent(lx, 9, 's');
            c.set_accent(lx, 10, 'S');
            c.set_accent(lx, 11, 's');
            c.set_accent(lx, 12, 'k'); // dark hoof
        }
    } else {
        // Folded legs under body in resting pose
        c.fill_rect_bias(4, 12, 6, 1, RAMP_DARK_FUR, -1);
    }

    c.finish_with_ink()
}

fn generate_moose() -> GeneratedFauna {
    let (sil, shd, f0) = build_moose_frame(0);
    let (_, _, f1) = build_moose_frame(1);
    let (_, _, f2) = build_moose_frame(2);
    GeneratedFauna {
        key: "moose",
        display_name: "Moose",
        latin_name: "Alces alces",
        biome_note: "Boreal forest & cold wetlands (350–420 kg browser)",
        silhouette_cues: "Broad palmate shovel antlers, tall humped shoulder, drooping bell muzzle, pale stilt legs",
        width: 16,
        height: 14,
        traits: FaunaTraitSignature {
            mass_kg: 380.0,
            carnivory: 0.04,
            fur_insulation: 0.78,
            cold_tolerance: 0.90,
            aquatic: 0.35,
            limb_aspect: 0.88,
            horn_alloc: 0.94,
            coat_lightness: 0.25,
        },
        frames: vec![f0, f1, f2],
        stage_silhouette: sil,
        stage_shaded: shd,
    }
}

// -------------------------------------------------------------------------------------------------
// 2. AMERICAN BISON (Bison bison) — 16×11 px, 3 frames (Walk A, Walk B, Grazing)
//    Distinct landmarks: massive shaggy dark-umber forequarter mane + high shoulder hump, sleek
//    tapered lighter-brown hindquarters, bearded chin, short curved pale horns, tufted tail.
// -------------------------------------------------------------------------------------------------
fn build_bison_frame(pose: u8) -> (Vec<String>, Vec<String>, Vec<String>) {
    let mut c = BlueprintCanvas::new(16, 11);
    let grazing = pose == 2;

    // Sleek tapered hindquarters (warm HIDE contrast against dark shaggy front mane!)
    c.fill_rect(3, 4, 5, 4, RAMP_HIDE);
    c.set_mat(2, 5, RAMP_HIDE); // short tail base
    c.set_accent(2, 6, 'k'); // dark tail tuft

    // Massive shaggy shoulder hump & dark forequarter cape
    c.fill_rect(7, 2, 5, 6, RAMP_DARK_FUR);
    c.fill_rect(6, 3, 2, 5, RAMP_DARK_FUR);
    c.set_bias(8, 2, 1); // sun-caught crown of shoulder hump
    c.set_bias(9, 2, 1);

    // Low broad head, shaggy beard & short upward pale horn
    if grazing {
        c.fill_rect(11, 5, 4, 4, RAMP_DARK_FUR);
        c.set_accent(13, 6, 'o'); // eye
        c.set_accent(12, 4, 'S'); // upward horn
        c.set_accent(13, 4, 'S');
        c.set_accent(12, 9, 'k'); // shaggy beard
    } else {
        c.fill_rect(11, 3, 4, 4, RAMP_DARK_FUR);
        c.set_accent(13, 4, 'o'); // eye
        c.set_accent(14, 5, 'k'); // dark nose
        c.set_accent(12, 2, 'S'); // curved pale horn
        c.set_accent(13, 1, 'S');
        c.set_accent(12, 7, 'k'); // shaggy chin beard
    }

    // Sturdy downward hooves
    let (rl, fl) = match pose {
        1 => (5, 9),
        _ => (4, 10),
    };
    c.fill_rect_bias(rl, 8, 2, 2, RAMP_DARK_FUR, -1);
    c.fill_rect_bias(fl, 8, 2, 2, RAMP_DARK_FUR, -1);

    c.finish_with_ink()
}

fn generate_bison() -> GeneratedFauna {
    let (sil, shd, f0) = build_bison_frame(0);
    let (_, _, f1) = build_bison_frame(1);
    let (_, _, f2) = build_bison_frame(2);
    GeneratedFauna {
        key: "bison",
        display_name: "American Bison",
        latin_name: "Bison bison",
        biome_note: "Temperate steppe & prairie herd megafauna (360–420 kg)",
        silhouette_cues: "High shaggy dark shoulder mane, tapered lighter hindquarters, bearded throat, curved pale horns",
        width: 16,
        height: 11,
        traits: FaunaTraitSignature {
            mass_kg: 400.0,
            carnivory: 0.05,
            fur_insulation: 0.88,
            cold_tolerance: 0.82,
            aquatic: 0.10,
            limb_aspect: 0.48,
            horn_alloc: 0.78,
            coat_lightness: 0.22,
        },
        frames: vec![f0, f1, f2],
        stage_silhouette: sil,
        stage_shaded: shd,
    }
}

// -------------------------------------------------------------------------------------------------
// 3. RIVER OTTER (Lontra canadensis) — 15×7 px, 2 frames (Scurry A, Scurry B)
//    Distinct landmarks: low-slung elongated arched mustelid body, glossy chestnut back, bright
//    cream throat/chest patch, tiny rounded ear, long horizontal rudder tail, short webbed feet.
// -------------------------------------------------------------------------------------------------
fn build_otter_frame(pose: u8) -> (Vec<String>, Vec<String>, Vec<String>) {
    let mut c = BlueprintCanvas::new(15, 7);

    // Long tapering horizontal rudder tail (cols 1..5)
    c.set_mat(1, 4, RAMP_HIDE);
    c.fill_rect(2, 3, 3, 2, RAMP_HIDE);
    c.set_bias(1, 4, -1);

    // Sleek arched mustelid torso (cols 4..11)
    c.fill_rect(4, 2, 7, 3, RAMP_HIDE);
    c.set_bias(6, 2, 1); // glossy top-left highlight along back
    c.set_bias(7, 2, 1);
    c.set_bias(8, 2, 1);

    // Rounded head, tiny ear, dark nose & bright cream throat/chest (iconic otter marker!)
    c.fill_rect(10, 1, 3, 3, RAMP_HIDE);
    c.set_mat(13, 2, RAMP_HIDE); // blunt whiskered snout
    c.set_accent(12, 2, 'o'); // dark eye
    c.set_accent(13, 2, 'k'); // dark wet nose tip
    c.set_accent(10, 1, 'D'); // tiny rounded ear
    // Bright cream throat & belly band
    c.set_accent(11, 3, 'S');
    c.set_accent(12, 3, 'S');
    c.set_accent(9, 4, 'S');
    c.set_accent(10, 4, 's');

    // Short webbed paws (2-frame scurry shift)
    let (rl, fl) = if pose == 0 { (5, 10) } else { (6, 9) };
    c.set_accent(rl, 5, 'D');
    c.set_accent(rl + 1, 5, 'k');
    c.set_accent(fl, 5, 'D');
    c.set_accent(fl + 1, 5, 'k');

    c.finish_with_ink()
}

fn generate_otter() -> GeneratedFauna {
    let (sil, shd, f0) = build_otter_frame(0);
    let (_, _, f1) = build_otter_frame(1);
    GeneratedFauna {
        key: "otter",
        display_name: "River Otter",
        latin_name: "Lontra canadensis",
        biome_note: "Freshwater rivers & marshes (8–14 kg semi-aquatic hunter)",
        silhouette_cues: "Long sleek arched body, bright cream throat & chest, long tapered rudder tail, short webbed feet",
        width: 15,
        height: 7,
        traits: FaunaTraitSignature {
            mass_kg: 11.0,
            carnivory: 0.78,
            fur_insulation: 0.65,
            cold_tolerance: 0.60,
            aquatic: 0.92,
            limb_aspect: 0.22,
            horn_alloc: 0.0,
            coat_lightness: 0.35,
        },
        frames: vec![f0, f1],
        stage_silhouette: sil,
        stage_shaded: shd,
    }
}

// -------------------------------------------------------------------------------------------------
// 4. GIRAFFE (Giraffa camelopardalis) — 13×17 px, 2 frames (Walk A, Walk B)
//    Distinct landmarks: unmistakable towering vertical silhouette, tall spotted golden-ochre
//    neck with dark chestnut mane, twin ossicones, sloping back, tall stilt legs, tufted tail.
// -------------------------------------------------------------------------------------------------
fn build_giraffe_frame(pose: u8) -> (Vec<String>, Vec<String>, Vec<String>) {
    let mut c = BlueprintCanvas::new(13, 17);

    // Twin ossicones + small head at very top of the towering neck
    c.set_accent(8, 1, 'D');
    c.set_accent(10, 1, 'D');
    c.fill_rect(8, 2, 4, 2, RAMP_OCHRE);
    c.set_accent(10, 2, 'o'); // eye
    c.set_accent(11, 3, 'S'); // light muzzle

    // Towering slender neck (rows 4..9) with dark mane edge & reticulated brown patches
    for y in 4..=9 {
        let nx = if y <= 5 { 8 } else if y <= 7 { 7 } else { 6 };
        c.fill_rect(nx, y, 2, 1, RAMP_OCHRE);
        c.set_accent(nx, y, if y % 2 == 0 { 'D' } else { 'b' }); // dark neck mane strip
        if y == 5 || y == 8 {
            c.set_accent(nx + 1, y, 'b'); // reticulated neck spot
        }
    }

    // Sloping savanna torso (higher at shoulders col 7, tapering down to rump col 3)
    c.fill_rect(3, 9, 6, 3, RAMP_OCHRE);
    c.fill_rect(5, 8, 4, 2, RAMP_OCHRE); // elevated shoulder crest
    // Reticulated giraffe spots on body
    c.set_accent(4, 10, 'b');
    c.set_accent(6, 9, 'b');
    c.set_accent(7, 10, 'b');
    c.set_accent(5, 11, 'D');
    // Hanging tail + dark tuft
    c.set_mat(2, 10, RAMP_OCHRE);
    c.set_accent(2, 11, 'D');
    c.set_accent(2, 12, 'k');

    // Tall slender stilt legs (2 clean separated columns with generous open grass gap!)
    let (rl, fl) = if pose == 0 { (3, 8) } else { (4, 7) };
    c.fill_rect(rl, 12, 1, 4, RAMP_OCHRE);
    c.fill_rect(fl, 12, 1, 4, RAMP_OCHRE);
    c.set_accent(rl, 15, 'k');
    c.set_accent(fl, 15, 'k');

    c.finish_with_ink()
}

fn generate_giraffe() -> GeneratedFauna {
    let (sil, shd, f0) = build_giraffe_frame(0);
    let (_, _, f1) = build_giraffe_frame(1);
    GeneratedFauna {
        key: "giraffe",
        display_name: "Giraffe",
        latin_name: "Giraffa camelopardalis",
        biome_note: "Warm savanna canopy browser (360–420 kg)",
        silhouette_cues: "Towering vertical neck with dark mane, twin ossicones, golden reticulated spots, stilt legs",
        width: 13,
        height: 17,
        traits: FaunaTraitSignature {
            mass_kg: 390.0,
            carnivory: 0.02,
            fur_insulation: 0.18,
            cold_tolerance: 0.12,
            aquatic: 0.05,
            limb_aspect: 0.98,
            horn_alloc: 0.35,
            coat_lightness: 0.82,
        },
        frames: vec![f0, f1],
        stage_silhouette: sil,
        stage_shaded: shd,
    }
}

// -------------------------------------------------------------------------------------------------
// 5. RHINOCEROS (Diceros bicornis) — 16×10 px, 2 frames (Walk A, Walk B)
//    Distinct landmarks: heavy barrel slate-grey armored hide with folded saddle plate seams,
//    prominent dual nasal horns (tall forward horn + smaller secondary horn), stout pillar legs.
// -------------------------------------------------------------------------------------------------
fn build_rhino_frame(pose: u8) -> (Vec<String>, Vec<String>, Vec<String>) {
    let mut c = BlueprintCanvas::new(16, 10);

    // Heavy armored barrel torso in ROCK slate ramp ('n', 'N', '2')
    c.fill_rect(3, 3, 8, 4, RAMP_SLATE);
    c.fill_rect(4, 2, 6, 1, RAMP_SLATE); // broad upper back
    c.set_mat(2, 4, RAMP_SLATE); // short tufted tail
    c.set_accent(2, 5, 'k');
    // Folded dermal armor saddle creases (subtle 1px shade seams, not ink!)
    c.set_accent(5, 3, '2');
    c.set_accent(5, 4, '2');
    c.set_accent(5, 5, '2');
    c.set_accent(9, 3, '2');
    c.set_accent(9, 4, '2');
    c.set_accent(9, 5, '2');

    // Low broad armored head + upright ear + UNMISTAKABLE SWEEPING DUAL NASAL HORNS!
    c.fill_rect(10, 4, 3, 3, RAMP_SLATE);
    c.set_accent(10, 3, '2'); // upright small ear
    c.set_accent(11, 4, 'o'); // dark eye
    // Secondary rear horn
    c.set_accent(12, 3, 's');
    // Sweeping prominent forward nasal horn jutting cleanly up-and-forward!
    c.set_accent(13, 5, 'N');
    c.set_accent(13, 4, 'S');
    c.set_accent(14, 3, 'S');
    c.set_accent(14, 2, 'w'); // bright curved tip!

    // Stout pillar legs (2px wide sturdy columns)
    let (rl, fl) = if pose == 0 { (3, 9) } else { (4, 8) };
    c.fill_rect(rl, 7, 2, 2, RAMP_SLATE);
    c.fill_rect(fl, 7, 2, 2, RAMP_SLATE);
    c.set_accent(rl, 8, 'k');
    c.set_accent(rl + 1, 8, '2');
    c.set_accent(fl, 8, 'k');
    c.set_accent(fl + 1, 8, '2');

    c.finish_with_ink()
}

fn generate_rhino() -> GeneratedFauna {
    let (sil, shd, f0) = build_rhino_frame(0);
    let (_, _, f1) = build_rhino_frame(1);
    GeneratedFauna {
        key: "rhino",
        display_name: "Black Rhinoceros",
        latin_name: "Diceros bicornis",
        biome_note: "Warm savanna & thornbush megafauna (380–420 kg)",
        silhouette_cues: "Heavy slate-grey armored hide with plate folds, prominent dual nasal horns, stout pillar legs",
        width: 16,
        height: 10,
        traits: FaunaTraitSignature {
            mass_kg: 410.0,
            carnivory: 0.05,
            fur_insulation: 0.12,
            cold_tolerance: 0.15,
            aquatic: 0.15,
            limb_aspect: 0.30,
            horn_alloc: 0.96,
            coat_lightness: 0.48,
        },
        frames: vec![f0, f1],
        stage_silhouette: sil,
        stage_shaded: shd,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_five_animals_have_valid_frames_palette_and_closed_ink_contours() {
        let animals = generate_five_new_animals();
        assert_eq!(animals.len(), 5);

        let keys: Vec<&str> = animals.iter().map(|a| a.key).collect();
        assert_eq!(keys, vec!["moose", "bison", "otter", "giraffe", "rhino"]);

        for a in &animals {
            assert!(a.frames.len() >= 2, "{} needs >= 2 frames", a.key);
            assert_ne!(a.frames[0], a.frames[1], "{} walk frames must differ", a.key);
            for (fi, frame) in a.frames.iter().enumerate() {
                assert_eq!(frame.len(), a.height, "{} frame {fi} height mismatch", a.key);
                let mut ink_count = 0usize;
                let mut fill_count = 0usize;
                for row in frame {
                    assert_eq!(row.len(), a.width, "{} frame {fi} width mismatch", a.key);
                    for ch in row.chars() {
                        if ch == '.' {
                            continue;
                        }
                        assert!(
                            humanbox_pixel_color(ch).is_some(),
                            "{} frame {fi} contains off-palette symbol '{ch}'",
                            a.key
                        );
                        if ch == 'o' {
                            ink_count += 1;
                        } else {
                            fill_count += 1;
                        }
                    }
                }
                assert!(ink_count >= 14, "{} frame {fi} missing warm ink contour ({ink_count})", a.key);
                assert!(fill_count >= 14, "{} frame {fi} interior too sparse ({fill_count})", a.key);
            }
        }
    }
}
