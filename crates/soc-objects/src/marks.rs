//! Pure Physical 2D Surface-Mark Grid (`16×16` micro-grooves & mineral/charcoal pigment film)
//! (Issue #52 Phase 4, US #30 & Decision §6).
//!
//! Replaces `bincode`-serialized internal brain structs on `PhysicalMark`:
//! - Hard styluses (`stylus_hard >= surface_hard * 0.8`) incise physical micro-grooves into
//!   `grooves_i8` (carving away conserved surface dust!).
//! - Soft friable styluses (`stylus_hard < surface_hard && stylus_hard < 3.5`, e.g., charcoal,
//!   ochre, chalk) transfer a visible mineral/carbon pigment layer into `pigment_u8`.
//! - Weathering (rain, wind, abrasion) gradually washes away soft pigments and erodes soft grooves,
//!   while incised stone/fired clay endures across generations.
//! - Observers NEVER read serialized structs or author IDs; they perceive only raw 8-D visual
//!   spatial features extracted directly from the `16×16` contrast bitmap and decode them via
//!   their own private Decentralized Collective Predictive Coding (CPC) glyph codec!

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use soc_core::{AgentId, CanonicalHasher};
use soc_matter::{Element, MatterSample};

pub const MARK_GRID_DIM: usize = 16;
pub const MARK_GRID_LEN: usize = MARK_GRID_DIM * MARK_GRID_DIM;

mod serde_i8_256 {
    use super::*;
    pub fn serialize<S: Serializer>(arr: &[i8; MARK_GRID_LEN], s: S) -> Result<S::Ok, S::Error> {
        arr.as_slice().serialize(s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[i8; MARK_GRID_LEN], D::Error> {
        let v: Vec<i8> = Vec::deserialize(d)?;
        let mut out = [0i8; MARK_GRID_LEN];
        let n = v.len().min(MARK_GRID_LEN);
        out[..n].copy_from_slice(&v[..n]);
        Ok(out)
    }
}

mod serde_u8_256 {
    use super::*;
    pub fn serialize<S: Serializer>(arr: &[u8; MARK_GRID_LEN], s: S) -> Result<S::Ok, S::Error> {
        arr.as_slice().serialize(s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; MARK_GRID_LEN], D::Error> {
        let v: Vec<u8> = Vec::deserialize(d)?;
        let mut out = [0u8; MARK_GRID_LEN];
        let n = v.len().min(MARK_GRID_LEN);
        out[..n].copy_from_slice(&v[..n]);
        Ok(out)
    }
}

/// Physical result of dragging a stylus across a solid surface (`AlterSurface` primitive).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct StrokeOutcome {
    pub incised: bool,
    pub pigmented: bool,
    /// Conserved mass fraction carved off the target surface as dust (when incising).
    pub dust_frac: f64,
    /// Conserved mass fraction transferred from a soft pigment stylus (charcoal/ochre).
    pub pigment_wear_frac: f64,
    pub contrast_gain_0_1: f32,
}

/// Physical `16×16` 2D surface-mark grid carried on marked solid assemblies.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SurfaceMarkGrid {
    /// Incised micro-groove depth (`0..=127`) carved by a harder stylus.
    #[serde(with = "serde_i8_256")]
    pub grooves_i8: [i8; MARK_GRID_LEN],
    /// Deposited soft pigment/charcoal film intensity (`0..=255`).
    #[serde(with = "serde_u8_256")]
    pub pigment_u8: [u8; MARK_GRID_LEN],
    /// RGB color of deposited mineral/carbon pigment (derived strictly from stylus chemistry).
    pub pigment_rgb: [u8; 3],
    /// Total strokes physically applied to this surface.
    pub stroke_count: u16,
    /// Observer-only lineage metadata (NEVER read by agent cognition!).
    pub last_author_id: Option<AgentId>,
    pub created_tick: u64,
}

impl Default for SurfaceMarkGrid {
    fn default() -> Self {
        Self {
            grooves_i8: [0; MARK_GRID_LEN],
            pigment_u8: [0; MARK_GRID_LEN],
            pigment_rgb: [36, 34, 32],
            stroke_count: 0,
            last_author_id: None,
            created_tick: 0,
        }
    }
}

impl SurfaceMarkGrid {
    /// Derive physical mineral/charcoal pigment RGB strictly from the stylus's 24-element composition.
    pub fn pigment_rgb_from_matter(sample: &MatterSample) -> [u8; 3] {
        let tot = sample.total_kg().max(1e-12);
        let f_c = sample.elem_kg[Element::C as usize] / tot;
        let f_fe = sample.elem_kg[Element::Fe as usize] / tot;
        let f_ca = sample.elem_kg[Element::Ca as usize] / tot;
        let f_cu = sample.elem_kg[Element::Cu as usize] / tot;
        if f_c > 0.50 {
            [30, 28, 26] // charcoal / soot black
        } else if f_fe > 0.15 {
            [168, 66, 38] // hematite / red ochre
        } else if f_cu > 0.15 {
            [52, 138, 108] // malachite green-blue
        } else if f_ca > 0.18 {
            [232, 228, 218] // chalk / lime white
        } else {
            [118, 92, 66] // clay / earth umber
        }
    }

    /// Drag a contact point across the `16×16` surface along `stroke_vec` (`[-1..1]^2`) with
    /// normalized `pressure_frac` (`0..1`).
    /// - If `stylus_hard >= surface_hard * 0.8` (or soft clay/wood `surface_hard < 1.8`), incises
    ///   grooves into `grooves_i8`.
    /// - Else if `stylus_hard < surface_hard && stylus_hard < 3.6`, transfers pigment into `pigment_u8`.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_stroke(
        &mut self,
        stroke_vec: [f32; 2],
        pressure_frac: f32,
        stylus_hard: f32,
        surface_hard: f32,
        pigment_rgb: [u8; 3],
        anchor_slot: u8,
        author_id: AgentId,
        tick: u64,
    ) -> StrokeOutcome {
        let p = pressure_frac.clamp(0.05, 1.0);
        let incise = stylus_hard >= surface_hard * 0.8 || surface_hard < 1.8;
        let deposit_pigment = !incise && stylus_hard < 3.6 && stylus_hard > 0.05;
        if !incise && !deposit_pigment {
            return StrokeOutcome::default();
        }
        if self.stroke_count == 0 {
            self.created_tick = tick;
        }
        self.last_author_id = Some(author_id);
        self.stroke_count = self.stroke_count.saturating_add(1);

        // Deterministic starting coordinate in [2..13]^2 modulated by anchor_slot + stroke_vec.
        let sx = f32::from(2 + ((anchor_slot as usize * 5 + 3) % 12) as u8);
        let sy = f32::from(2 + ((anchor_slot as usize * 7 + 5) % 12) as u8);
        let vx = stroke_vec[0].clamp(-1.0, 1.0);
        let vy = stroke_vec[1].clamp(-1.0, 1.0);
        let len = vx.hypot(vy).max(0.25);
        let dx = (vx / len) * (4.0 + 6.0 * p);
        let dy = (vy / len) * (4.0 + 6.0 * p);

        let steps = 12usize;
        let before = self.mean_contrast();
        for s in 0..=steps {
            let t = (s as f32) / (steps as f32);
            let x = (sx + dx * t).round().clamp(0.0, (MARK_GRID_DIM - 1) as f32) as usize;
            let y = (sy + dy * t).round().clamp(0.0, (MARK_GRID_DIM - 1) as f32) as usize;
            let idx = y * MARK_GRID_DIM + x;
            if incise {
                let depth = (28.0 + 70.0 * p * (stylus_hard / surface_hard.max(0.5)).clamp(0.5, 1.5)) as i16;
                self.grooves_i8[idx] = (i16::from(self.grooves_i8[idx]) + depth).clamp(0, 127) as i8;
            } else {
                let coat = (60.0 + 165.0 * p) as u16;
                self.pigment_u8[idx] = (u16::from(self.pigment_u8[idx]) + coat).min(255) as u8;
                self.pigment_rgb = pigment_rgb;
            }
        }
        let after = self.mean_contrast();
        StrokeOutcome {
            incised: incise,
            pigmented: deposit_pigment,
            dust_frac: if incise { 0.0002 * f64::from(p) } else { 0.0 },
            pigment_wear_frac: if deposit_pigment { 0.00015 * f64::from(p) } else { 0.0 },
            contrast_gain_0_1: (after - before).max(0.0),
        }
    }

    /// Physical weathering over `dt_days`: rain rapidly washes off unsealed soft pigments, while
    /// incised stone/ceramic grooves (`surface_hard >= 5.0`) endure across decades/centuries!
    pub fn weather(&mut self, rain_mm_hr: f32, wind_m_s: f32, surface_hard: f32, in_enclosure: bool, dt_days: f32) {
        if dt_days <= 0.0 || self.stroke_count == 0 {
            return;
        }
        let shield = if in_enclosure { 0.08 } else { 1.0 };
        let pig_decay = ((0.015 + 0.14 * rain_mm_hr.min(10.0) + 0.004 * wind_m_s) * shield * dt_days).clamp(0.0, 0.95);
        let groove_resist = (surface_hard / 2.0).max(0.35).powi(2);
        let groove_decay = ((0.004 + 0.012 * rain_mm_hr.min(10.0) + 0.003 * wind_m_s) * shield * dt_days / groove_resist)
            .clamp(0.0, 0.50);

        if pig_decay > 0.002 {
            let keep = 1.0 - pig_decay;
            for p in &mut self.pigment_u8 {
                if *p > 0 {
                    *p = (f32::from(*p) * keep).floor() as u8;
                }
            }
        }
        if groove_decay > 0.002 {
            let keep = 1.0 - groove_decay;
            for g in &mut self.grooves_i8 {
                if *g > 0 {
                    *g = (f32::from(*g) * keep).floor() as i8;
                }
            }
        }
    }

    /// Combined normalized visual contrast `[0..1]` at cell `(x, y)` (grooves shadow + pigment).
    #[inline]
    pub fn cell_contrast(&self, x: usize, y: usize) -> f32 {
        let idx = y * MARK_GRID_DIM + x;
        let g = (f32::from(self.grooves_i8[idx]).max(0.0) / 127.0).clamp(0.0, 1.0);
        let p = (f32::from(self.pigment_u8[idx]) / 255.0).clamp(0.0, 1.0);
        g.max(p)
    }

    pub fn mean_contrast(&self) -> f32 {
        let mut sum = 0.0f32;
        for y in 0..MARK_GRID_DIM {
            for x in 0..MARK_GRID_DIM {
                sum += self.cell_contrast(x, y);
            }
        }
        sum / (MARK_GRID_LEN as f32)
    }

    pub fn max_contrast(&self) -> f32 {
        let mut m = 0.0f32;
        for y in 0..MARK_GRID_DIM {
            for x in 0..MARK_GRID_DIM {
                m = m.max(self.cell_contrast(x, y));
            }
        }
        m
    }

    #[inline]
    pub fn has_visible_marks(&self) -> bool {
        self.stroke_count > 0 && self.max_contrast() > 0.08
    }

    /// Pure low-level 8-D visual spatial descriptor of the `16×16` glyph grid:
    /// - `[0..4]`: normalized contrast density in the 4 quadrants (NW, NE, SW, SE)
    /// - `[4]`: horizontal gradient energy (vertical strokes)
    /// - `[5]`: vertical gradient energy (horizontal strokes)
    /// - `[6]`: diagonal / cross-stroke energy
    /// - `[7]`: groove-vs-pigment tactile relief ratio
    ///
    /// NEVER contains any internal rule struct, enum, or author ID (`INV-05` strict).
    pub fn extract_visual_features(&self) -> [f32; 8] {
        let mut q = [0.0f32; 4];
        let mut gx_sum = 0.0f32;
        let mut gy_sum = 0.0f32;
        let mut diag_sum = 0.0f32;
        let mut groove_sum = 0.0f32;
        let mut total_sum = 0.0f32;

        for y in 0..MARK_GRID_DIM {
            for x in 0..MARK_GRID_DIM {
                let c = self.cell_contrast(x, y);
                let qi = ((y >= 8) as usize) * 2 + ((x >= 8) as usize);
                q[qi] += c;
                let g = (f32::from(self.grooves_i8[y * MARK_GRID_DIM + x]).max(0.0) / 127.0).clamp(0.0, 1.0);
                groove_sum += g;
                total_sum += c;
                if x + 1 < MARK_GRID_DIM {
                    gx_sum += (self.cell_contrast(x + 1, y) - c).abs();
                }
                if y + 1 < MARK_GRID_DIM {
                    gy_sum += (self.cell_contrast(x, y + 1) - c).abs();
                }
                if x + 1 < MARK_GRID_DIM && y + 1 < MARK_GRID_DIM {
                    diag_sum += (self.cell_contrast(x + 1, y + 1) - c).abs();
                }
            }
        }
        let q_scale = 1.0 / 16.0;
        let edge_scale = 1.0 / 48.0;
        [
            (q[0] * q_scale).clamp(0.0, 1.0),
            (q[1] * q_scale).clamp(0.0, 1.0),
            (q[2] * q_scale).clamp(0.0, 1.0),
            (q[3] * q_scale).clamp(0.0, 1.0),
            (gx_sum * edge_scale).clamp(0.0, 1.0),
            (gy_sum * edge_scale).clamp(0.0, 1.0),
            (diag_sum * edge_scale).clamp(0.0, 1.0),
            if total_sum > 1e-4 { (groove_sum / total_sum).clamp(0.0, 1.0) } else { 0.0 },
        ]
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        let g_bytes: [u8; MARK_GRID_LEN] = std::array::from_fn(|i| self.grooves_i8[i] as u8);
        hasher.write_bytes(&g_bytes);
        hasher.write_bytes(&self.pigment_u8);
        hasher.write_bytes(&self.pigment_rgb);
        hasher.write_u16(self.stroke_count);
        hasher.write_u64(self.last_author_id.map_or(0, AgentId::raw));
        hasher.write_u64(self.created_tick);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hard_stylus_incises_durable_grooves_while_soft_charcoal_pigment_washes_in_rain() {
        let mut stone = SurfaceMarkGrid::default();
        let mut charcoal_rock = SurfaceMarkGrid::default();

        // Flint stylus (Mohs 7.0) incises sandstone/ceramic (Mohs 5.5)
        let o1 = stone.apply_stroke([1.0, 0.4], 0.85, 7.0, 5.5, [40, 40, 40], 1, AgentId(1), 10);
        assert!(o1.incised && !o1.pigmented && o1.dust_frac > 0.0);

        // Soft charcoal (Mohs 1.2) deposits black pigment onto hard granite (Mohs 6.5)
        let o2 = charcoal_rock.apply_stroke([-0.5, 1.0], 0.90, 1.2, 6.5, [30, 28, 26], 3, AgentId(2), 10);
        assert!(!o2.incised && o2.pigmented && o2.pigment_wear_frac > 0.0);

        // Distinct stroke patterns yield distinct raw 8-D visual features!
        let f1 = stone.extract_visual_features();
        let f2 = charcoal_rock.extract_visual_features();
        let diff: f32 = f1.iter().zip(&f2).map(|(a, b)| (a - b).abs()).sum();
        assert!(diff > 0.5, "expected distinct visual glyph features, got diff={diff}");

        // Heavy outdoor rain washes away charcoal pigment while incised stone endures!
        for _ in 0..10 {
            stone.weather(8.0, 6.0, 5.5, false, 1.0);
            charcoal_rock.weather(8.0, 6.0, 6.5, false, 1.0);
        }
        assert!(stone.max_contrast() > 0.50, "incised stone should endure rain: {}", stone.max_contrast());
        assert!(charcoal_rock.max_contrast() < 0.05, "unsealed charcoal pigment should wash off: {}", charcoal_rock.max_contrast());
    }
}
