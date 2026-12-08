//! Unified Continuous-Genome Microbial Dynamics (Issue #52 Phase 3, US #23 & #24).
//!
//! Replaces fixed 5-germ species tables and linear `water_foulness_0_1` scalars with a single
//! heritable, epitope-typed [`MicrobeGenome`] + [`MicrobePopulation`] primitive governing:
//! - Waterborne fouling & solar UV / boiling sterilization (`WorldPatch::GroundState::water_microbes`)
//! - Food spoilage, salting/drying/acid preservation & thermal cooking sterilization (`PhysicalPart::microbes`)
//! - Anaerobic yeast/lactic sugar fermentation (`gibbs::step_fermentation`)
//! - Soil composting & organic decomposition
//! - Infectious host colonization & 32-bit surface-epitope adaptive immunity matching

use crate::elements::{Element, MatterSample};
use serde::{Deserialize, Serialize};
use soc_core::{CanonicalHasher, SplitMix64};

/// Primary environmental transmission pathway of a microbial lineage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[repr(u8)]
pub enum TransmissionVector {
    #[default]
    Waterborne = 0,
    Foodborne = 1,
    Contact = 2,
    Respiratory = 3,
}

impl TransmissionVector {
    #[inline]
    pub const fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Waterborne,
            1 => Self::Foodborne,
            2 => Self::Contact,
            _ => Self::Respiratory,
        }
    }
}

/// Continuous heritable microbial genome with a 32-bit surface-antigen epitope bitstring.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MicrobeGenome {
    /// Affinity for simple sugars / carbohydrates (yeasts, lactic fermenters, fruit rot) [0..1].
    pub substrate_sugar: f32,
    /// Affinity for protein / animal tissue (meat spoilage, wound saprophytes) [0..1].
    pub substrate_protein: f32,
    /// Affinity for lignocellulose (soil composting, wood rot) [0..1].
    pub substrate_cellulose: f32,
    /// Affinity for colonizing living warm host tissue (pathogenicity) [0..1].
    pub substrate_host: f32,
    /// Optimal metabolic growth temperature (K), typically 293..313 K.
    pub opt_temp_k: f32,
    /// Thermal kill / pasteurization threshold (K), typically 340..365 K (boiling 373 K kills cleanly).
    pub thermal_kill_k: f32,
    /// Optimal pH (2.5..8.5; acidophiles like lactic bacteria tolerate low pH, spoilage bacteria prefer ~7).
    pub opt_ph: f32,
    /// Maximum salinity mass fraction tolerated before osmotic collapse [0.01..0.35].
    pub salinity_tol: f32,
    /// Minimum moisture fraction required for active growth [0.05..0.55].
    pub moisture_min: f32,
    /// Oxygen affinity [-1 = obligate anaerobe/fermenter, 0 = facultative, +1 = obligate aerobe].
    pub o2_affinity: f32,
    /// Host tissue harm & endotoxin production rate [0..1].
    pub virulence_0_1: f32,
    /// Dominant environmental transmission route.
    pub vector: TransmissionVector,
    /// 32-bit surface-antigen epitope bitstring matched via Hamming similarity against host antibodies.
    pub epitope: u32,
}

impl Default for MicrobeGenome {
    fn default() -> Self {
        Self {
            substrate_sugar: 0.4,
            substrate_protein: 0.4,
            substrate_cellulose: 0.2,
            substrate_host: 0.1,
            opt_temp_k: 303.0,
            thermal_kill_k: 348.0,
            opt_ph: 6.8,
            salinity_tol: 0.04,
            moisture_min: 0.08,
            o2_affinity: 0.4,
            virulence_0_1: 0.15,
            vector: TransmissionVector::Waterborne,
            epitope: 0x5A3C_96A5,
        }
    }
}

impl MicrobeGenome {
    /// Fractional epitope similarity in `[0, 1]` via 32-bit Hamming distance (`1.0` = exact match).
    #[inline]
    pub fn epitope_similarity(a: u32, b: u32) -> f32 {
        1.0 - ((a ^ b).count_ones() as f32 / 32.0)
    }

    /// Whether this lineage operates primarily as an anaerobic/facultative sugar fermenter
    /// (yeast / lactic acid bacteria) rather than putrefactive spoilage.
    #[inline]
    pub fn is_fermenter(&self) -> bool {
        self.substrate_sugar > 0.55 && self.o2_affinity <= 0.15 && self.virulence_0_1 < 0.25
    }

    /// Seed a randomized continuous waterborne microbial strain (e.g., river/pond enteric flora).
    pub fn random_waterborne(rng: &mut SplitMix64, virulence_scale: f32) -> Self {
        let ep = (rng.next_u64() as u32).max(1);
        Self {
            substrate_sugar: rng.range_f32(0.35, 0.75),
            substrate_protein: rng.range_f32(0.30, 0.70),
            substrate_cellulose: rng.range_f32(0.15, 0.45),
            substrate_host: rng.range_f32(0.25, 0.65),
            opt_temp_k: rng.range_f32(296.0, 310.0),
            thermal_kill_k: rng.range_f32(342.0, 358.0),
            opt_ph: rng.range_f32(6.2, 7.6),
            salinity_tol: rng.range_f32(0.025, 0.06),
            moisture_min: rng.range_f32(0.35, 0.55),
            o2_affinity: rng.range_f32(-0.2, 0.5),
            virulence_0_1: (rng.range_f32(0.22, 0.55) * virulence_scale.max(0.0)).clamp(0.02, 0.95),
            vector: TransmissionVector::Waterborne,
            epitope: ep,
        }
    }

    /// Seed a randomized continuous putrefactive food/organic spoilage strain.
    pub fn random_food_spoilage(rng: &mut SplitMix64, virulence_scale: f32) -> Self {
        let ep = (rng.next_u64() as u32).max(1);
        Self {
            substrate_sugar: rng.range_f32(0.35, 0.80),
            substrate_protein: rng.range_f32(0.55, 0.95),
            substrate_cellulose: rng.range_f32(0.10, 0.40),
            substrate_host: rng.range_f32(0.20, 0.55),
            opt_temp_k: rng.range_f32(298.0, 312.0),
            thermal_kill_k: rng.range_f32(342.0, 360.0),
            opt_ph: rng.range_f32(6.0, 7.4),
            salinity_tol: rng.range_f32(0.03, 0.065),
            moisture_min: rng.range_f32(0.08, 0.15),
            o2_affinity: rng.range_f32(0.2, 0.9),
            virulence_0_1: (rng.range_f32(0.25, 0.60) * virulence_scale.max(0.0)).clamp(0.02, 0.95),
            vector: TransmissionVector::Foodborne,
            epitope: ep,
        }
    }

    /// Seed an anaerobic/facultative yeast or lactic acid fermenter (acid-tolerant, sugar-loving, non-pathogenic).
    pub fn random_fermenter(rng: &mut SplitMix64) -> Self {
        let ep = (rng.next_u64() as u32).max(1);
        Self {
            substrate_sugar: rng.range_f32(0.80, 0.98),
            substrate_protein: rng.range_f32(0.05, 0.20),
            substrate_cellulose: rng.range_f32(0.02, 0.15),
            substrate_host: 0.02,
            opt_temp_k: rng.range_f32(292.0, 306.0),
            thermal_kill_k: rng.range_f32(338.0, 350.0),
            opt_ph: rng.range_f32(3.8, 5.4),
            salinity_tol: rng.range_f32(0.04, 0.10),
            moisture_min: rng.range_f32(0.22, 0.35),
            o2_affinity: rng.range_f32(-0.85, -0.10),
            virulence_0_1: 0.02,
            vector: TransmissionVector::Foodborne,
            epitope: ep,
        }
    }

    /// Seed a wound / contact or respiratory pathogen with distinct 32-bit surface epitope.
    pub fn random_host_pathogen(rng: &mut SplitMix64, vector: TransmissionVector, virulence_scale: f32) -> Self {
        let ep = (rng.next_u64() as u32).max(1);
        Self {
            substrate_sugar: rng.range_f32(0.20, 0.55),
            substrate_protein: rng.range_f32(0.45, 0.85),
            substrate_cellulose: 0.05,
            substrate_host: rng.range_f32(0.65, 0.98),
            opt_temp_k: rng.range_f32(308.0, 312.5),
            thermal_kill_k: rng.range_f32(342.0, 358.0),
            opt_ph: rng.range_f32(6.8, 7.6),
            salinity_tol: rng.range_f32(0.02, 0.05),
            moisture_min: 0.40,
            o2_affinity: rng.range_f32(0.1, 0.8),
            virulence_0_1: (rng.range_f32(0.30, 0.72) * virulence_scale.max(0.0)).clamp(0.05, 0.95),
            vector,
            epitope: ep,
        }
    }

    /// Mutate continuous microbial niche genes and apply antigenic drift (flipping 1..=2 epitope bits).
    pub fn mutate(&self, rate: f32, rng: &mut SplitMix64) -> Self {
        let s = rate.clamp(0.01, 1.0);
        let mut g = *self;
        let step = |v: f32, lo: f32, hi: f32, rng: &mut SplitMix64| -> f32 {
            (v + rng.next_normal_f32() * 0.06 * s).clamp(lo, hi)
        };
        g.substrate_sugar = step(g.substrate_sugar, 0.0, 1.0, rng);
        g.substrate_protein = step(g.substrate_protein, 0.0, 1.0, rng);
        g.substrate_cellulose = step(g.substrate_cellulose, 0.0, 1.0, rng);
        g.substrate_host = step(g.substrate_host, 0.0, 1.0, rng);
        g.opt_temp_k = (g.opt_temp_k + rng.next_normal_f32() * 1.5 * s).clamp(278.0, 335.0);
        g.thermal_kill_k = (g.thermal_kill_k + rng.next_normal_f32() * 1.5 * s).clamp(g.opt_temp_k + 15.0, 372.0);
        g.opt_ph = step(g.opt_ph, 2.5, 9.0, rng);
        g.salinity_tol = step(g.salinity_tol, 0.01, 0.35, rng);
        g.moisture_min = step(g.moisture_min, 0.05, 0.60, rng);
        g.o2_affinity = step(g.o2_affinity, -1.0, 1.0, rng);
        g.virulence_0_1 = step(g.virulence_0_1, 0.01, 0.95, rng);
        // Antigenic drift: flip 1..=3 epitope bits probabilistically.
        let flips = if rng.next_f32() < 0.35 * s { 2 } else { 1 };
        for _ in 0..flips {
            let bit = (rng.next_u64() % 32) as u32;
            g.epitope ^= 1u32 << bit;
        }
        if g.epitope == 0 {
            g.epitope = 1;
        }
        g
    }

    pub fn is_valid(&self) -> bool {
        [
            self.substrate_sugar,
            self.substrate_protein,
            self.substrate_cellulose,
            self.substrate_host,
            self.opt_temp_k,
            self.thermal_kill_k,
            self.opt_ph,
            self.salinity_tol,
            self.moisture_min,
            self.o2_affinity,
            self.virulence_0_1,
        ]
        .iter()
        .all(|v| v.is_finite())
            && self.opt_temp_k > 250.0
            && self.thermal_kill_k > self.opt_temp_k
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        h.write_f32(self.substrate_sugar);
        h.write_f32(self.substrate_protein);
        h.write_f32(self.substrate_cellulose);
        h.write_f32(self.substrate_host);
        h.write_f32(self.opt_temp_k);
        h.write_f32(self.thermal_kill_k);
        h.write_f32(self.opt_ph);
        h.write_f32(self.salinity_tol);
        h.write_f32(self.moisture_min);
        h.write_f32(self.o2_affinity);
        h.write_f32(self.virulence_0_1);
        h.write_u8(self.vector as u8);
        h.write_u32(self.epitope);
    }
}

/// Result of stepping a [`MicrobePopulation`] over an environmental interval.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MicrobeStepOutcome {
    /// Net fractional organic mass decomposed aerobically (for spoilage / soil composting).
    pub decomposition_frac: f64,
    /// Net anaerobic fermentation drive (for `gibbs::step_fermentation`).
    pub fermentation_drive: f64,
    /// True when high temperature actively sterilized the colony this step.
    pub thermally_sterilized: bool,
}

/// Active microbial colony living in water, on an object surface/food item, or in soil.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MicrobePopulation {
    pub genome: MicrobeGenome,
    /// Normalized density `[0.0 ..= 3.0]` (`0.0` = sterile; `> 0.5` = high spoilage / infection risk).
    pub load_0_1: f32,
}

impl Default for MicrobePopulation {
    fn default() -> Self {
        Self {
            genome: MicrobeGenome::default(),
            load_0_1: 0.0,
        }
    }
}

impl MicrobePopulation {
    pub const fn new(genome: MicrobeGenome, load_0_1: f32) -> Self {
        Self { genome, load_0_1 }
    }

    /// Estimate surface salinity `[0..1]` and effective pH `[2.5..8.5]` from a `MatterSample`.
    pub fn sample_chemistry_niche(sample: &MatterSample) -> (f32, f32) {
        let tot = sample.total_kg();
        if tot <= 1e-15 {
            return (0.0, 7.0);
        }
        let inv = 1.0 / tot;
        let salt_frac = ((sample.elem_kg[Element::Na.idx()] + sample.elem_kg[Element::Cl.idx()]) * inv) as f32;
        let acid_frac = ((sample.elem_kg[Element::S.idx()] + 0.5 * sample.elem_kg[Element::Cl.idx()]) * inv
            * f64::from(sample.bonds.ionic)) as f32;
        let base_frac = ((sample.elem_kg[Element::Ca.idx()] + sample.elem_kg[Element::K.idx()]) * inv
            * f64::from(sample.bonds.ionic)) as f32;
        // Fermented hydrocarbon/organic acid lowers pH toward ~4.2!
        let ferm_acid = (sample.bonds.hydrocarbon * (1.0 - sample.bonds.metallic) * 2.5).min(2.6);
        let ph = (7.0 - acid_frac * 18.0 - ferm_acid + base_frac * 6.0).clamp(2.5, 9.0);
        (salt_frac.clamp(0.0, 1.0), ph)
    }

    /// Step a waterborne microbial colony inside a `WorldPatch` surface water body (replaces linear
    /// `water_foulness_0_1`!). Fast oxygenated flowing rivers flush & suppress blooms; warm stagnant
    /// organic-rich pools bloom; solar UV and boiling (`>= thermal_kill_k`) kill microbes.
    pub fn step_water(
        &mut self,
        temp_k: f32,
        water_speed_m_s: f32,
        organic_nutrient_0_1: f32,
        salinity_0_1: f32,
        uv_w_m2: f32,
        dt_days: f32,
    ) {
        if dt_days <= 0.0 {
            return;
        }
        let g = &self.genome;
        // 1. Thermal kill curve (boiling / geothermal / fire heating).
        if temp_k >= g.thermal_kill_k - 10.0 {
            let excess = (temp_k - (g.thermal_kill_k - 10.0)).max(0.0);
            let kill_rate_per_day = 120.0 * (1.0 + 1.5 * excess); // >99.99% killed in minutes at 373 K!
            let survive = (-kill_rate_per_day * dt_days).exp();
            self.load_0_1 *= survive;
            if self.load_0_1 < 1e-4 {
                self.load_0_1 = 0.0;
            }
            return;
        }
        // 2. Temperature suitability bell around opt_temp_k (dormant below freezing).
        let temp_f = if temp_k <= 273.15 {
            0.01
        } else {
            (1.0 - ((temp_k - g.opt_temp_k).abs() / 32.0)).clamp(0.02, 1.0)
        };
        // 3. Salinity osmotic suppression.
        let salt_kill = if salinity_0_1 > g.salinity_tol {
            ((salinity_0_1 - g.salinity_tol) / g.salinity_tol.max(0.01)).clamp(0.0, 4.0)
        } else {
            0.0
        };
        // 4. Solar UV photolysis in shallow clear water.
        let uv_kill = (uv_w_m2 / 900.0).clamp(0.0, 1.0) * 0.22;
        // 5. Hydraulic flushing & aeration from real MaCE river flow velocity!
        let flush_kill = (water_speed_m_s * 3.2).clamp(0.0, 2.5);
        // 6. Nutrient-driven logistic carrying capacity (stagnant organic pools support blooms).
        let stagnation = (1.0 / (1.0 + water_speed_m_s * 12.0)).clamp(0.05, 1.0);
        let substrate = (0.5 * g.substrate_sugar + 0.5 * g.substrate_protein).clamp(0.1, 1.0);
        let carry_cap = (0.04 + 0.92 * organic_nutrient_0_1.clamp(0.05, 1.0) * stagnation).clamp(0.02, 1.0);
        let growth = 1.65 * temp_f * organic_nutrient_0_1.clamp(0.05, 1.0) * stagnation * substrate;
        let loss = 0.08 + salt_kill * 0.6 + uv_kill + flush_kill;

        // Seed trace environmental inoculum when stagnant warm organic water is re-colonized.
        let seed_in = if self.load_0_1 < 0.01 && stagnation > 0.3 && temp_f > 0.2 {
            0.015 * dt_days
        } else {
            0.0
        };
        let logistic = growth * (self.load_0_1 + 0.02) * (1.0 - self.load_0_1 / carry_cap.max(0.02)).max(-0.5);
        let delta = (logistic - loss * self.load_0_1 + seed_in) * dt_days;
        self.load_0_1 = (self.load_0_1 + delta).clamp(0.0, 1.0);
    }

    /// Step a microbial colony living on a physical solid/food/liquid part.
    /// Governs thermal sterilization (boiling/cooking), osmotic salting & drying preservation,
    /// acid pickling, anaerobic sugar fermentation, and aerobic organic spoilage!
    #[allow(clippy::too_many_arguments)]
    pub fn step_on_part(
        &mut self,
        sample: &MatterSample,
        temp_k: f32,
        moisture_0_1: f32,
        o2_frac: f32,
        uv_w_m2: f32,
        decay_rate_scale: f32,
        in_enclosure: bool,
        dt_s: f64,
    ) -> MicrobeStepOutcome {
        let mut out = MicrobeStepOutcome::default();
        if dt_s <= 0.0 || sample.total_kg() <= 1e-12 {
            return out;
        }
        let dt_days = (dt_s / 86_400.0) as f32;
        let g = &self.genome;

        // 1. Boiling / cooking thermal sterilization (`T >= thermal_kill_k - 8 K`).
        if temp_k >= g.thermal_kill_k - 8.0 {
            let excess = (temp_k - (g.thermal_kill_k - 8.0)).max(0.0);
            let kill_per_s = 0.018 * (1.0 + 0.12 * excess);
            let survive = (-kill_per_s * (dt_s as f32)).exp();
            self.load_0_1 *= survive;
            if self.load_0_1 < 1e-4 {
                self.load_0_1 = 0.0;
            }
            out.thermally_sterilized = true;
            return out;
        }

        // 2. Substrate match from exact `MatterSample` bond topology & crystallinity.
        let soft = (1.0 - 0.85 * sample.crystallinity).clamp(0.05, 1.0);
        let avail_sugar = sample.bonds.carbohydrate * soft;
        let avail_protein = (sample.bonds.protein + 0.4 * sample.bonds.lipid) * soft;
        let avail_cell = sample.bonds.carbohydrate * sample.crystallinity;
        let substrate_score = (avail_sugar * g.substrate_sugar
            + avail_protein * g.substrate_protein
            + avail_cell * g.substrate_cellulose)
            .clamp(0.0, 1.5);
        if substrate_score <= 0.02 {
            // Inert stone/metal/ceramic cannot sustain organic microbial growth.
            self.load_0_1 = (self.load_0_1 * (1.0 - 0.3 * dt_days).max(0.0)).max(0.0);
            return out;
        }

        // 3. Salting, drying, and pH osmotic/chemical preservation checks!
        let (salinity, ph) = Self::sample_chemistry_niche(sample);
        let dry_stress = if moisture_0_1 < g.moisture_min {
            ((g.moisture_min - moisture_0_1) / g.moisture_min.max(0.05)).clamp(0.0, 3.0)
        } else {
            0.0
        };
        let salt_stress = if salinity > g.salinity_tol {
            ((salinity - g.salinity_tol) / g.salinity_tol.max(0.02)).clamp(0.0, 5.0)
        } else {
            0.0
        };
        let ph_stress = ((ph - g.opt_ph).abs() - 1.4).max(0.0);
        let uv_kill = if in_enclosure { 0.0 } else { (uv_w_m2 / 900.0).clamp(0.0, 1.0) * 0.15 };

        // 4. Temperature & O2 niche fit.
        let temp_f = if temp_k <= 274.0 {
            0.01
        } else {
            (1.0 - ((temp_k - g.opt_temp_k).abs() / 34.0)).clamp(0.02, 1.0)
        };
        let o2_norm = (o2_frac / 0.21).clamp(0.0, 1.2);
        let o2_fit = if g.o2_affinity >= 0.0 {
            (1.0 - g.o2_affinity) + g.o2_affinity * o2_norm
        } else {
            let ana = -g.o2_affinity;
            (1.0 - ana) + ana * (1.0 - 0.75 * o2_norm).clamp(0.1, 1.0)
        };

        let moist_f = ((moisture_0_1 - g.moisture_min * 0.5) * 3.2).clamp(0.02, 1.0);
        let enc_shield = if in_enclosure { 0.50 } else { 1.0 };

        let inhibit = (1.0 / (1.0 + 2.5 * salt_stress + 2.2 * dry_stress + 0.9 * ph_stress)).clamp(0.01, 1.0);
        let growth = 0.55 * substrate_score * temp_f * moist_f * o2_fit * inhibit * enc_shield * decay_rate_scale;
        let death = (0.35 * salt_stress + 0.25 * dry_stress + 0.15 * ph_stress + uv_kill) * dt_days;

        self.load_0_1 = (self.load_0_1 + growth * dt_days - self.load_0_1 * death.min(0.95)).clamp(0.0, 3.0);

        // 5. Metabolic consequence: anaerobic sugar fermentation vs. aerobic spoilage decomposition!
        if self.load_0_1 > 0.25 && avail_sugar > 0.25 && (g.is_fermenter() || o2_norm < 0.35) && inhibit > 0.3 {
            out.fermentation_drive = (f64::from(self.load_0_1) * f64::from(temp_f) * f64::from(inhibit)).clamp(0.0, 2.0);
        } else if self.load_0_1 > 0.5 && inhibit > 0.25 {
            out.decomposition_frac =
                (f64::from(self.load_0_1 - 0.5) * 0.05 * f64::from(temp_f) * f64::from(inhibit) * f64::from(dt_days))
                    .clamp(0.0, 0.35);
        }
        out
    }

    pub fn is_valid(&self) -> bool {
        self.genome.is_valid() && self.load_0_1.is_finite() && self.load_0_1 >= 0.0 && self.load_0_1 <= 3.5
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        self.genome.hash_into(h);
        h.write_f32(self.load_0_1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::elements::{BondTopology, PhaseState, archetype_sample};

    #[test]
    fn boiling_sterilizes_waterborne_microbes_while_stagnant_warm_water_blooms() {
        let mut rng = SplitMix64::new(77);
        let mut stagnant = MicrobePopulation::new(MicrobeGenome::random_waterborne(&mut rng, 1.0), 0.05);
        let mut river = stagnant;
        for _ in 0..20 {
            stagnant.step_water(303.0, 0.0, 0.85, 0.0, 100.0, 1.0);
            river.step_water(290.0, 1.2, 0.25, 0.0, 350.0, 1.0);
        }
        assert!(stagnant.load_0_1 > river.load_0_1 * 3.0, "stagnant {} vs river {}", stagnant.load_0_1, river.load_0_1);
        assert!(stagnant.load_0_1 > 0.25);

        // Boiling at 373 K for 10 minutes sterilizes the colony cleanly!
        stagnant.step_water(373.0, 0.0, 0.85, 0.0, 0.0, 600.0 / 86_400.0);
        assert!(stagnant.load_0_1 < 0.01, "expected boiled water sterile, got {}", stagnant.load_0_1);
    }

    #[test]
    fn salting_and_drying_suppress_meat_spoilage_while_fermenter_drives_sugar_fermentation() {
        let mut rng = SplitMix64::new(99);
        let fresh_meat = archetype_sample(31, 1.0, 300.0);
        let mut salted_meat = fresh_meat;
        salted_meat.merge_from(&archetype_sample(72, 0.14, 300.0)); // 12% NaCl salt cure!

        let base_spoil = MicrobePopulation::new(MicrobeGenome::random_food_spoilage(&mut rng, 1.0), 0.12);
        let mut wet_raw = base_spoil;
        let mut salted = base_spoil;
        let mut dried = base_spoil;

        for _ in 0..10 {
            wet_raw.step_on_part(&fresh_meat, 303.0, 0.65, 0.21, 0.0, 1.0, true, 86_400.0);
            salted.step_on_part(&salted_meat, 303.0, 0.65, 0.21, 0.0, 1.0, true, 86_400.0);
            dried.step_on_part(&fresh_meat, 303.0, 0.06, 0.21, 0.0, 1.0, true, 86_400.0);
        }
        assert!(wet_raw.load_0_1 > 0.8, "raw warm wet meat should spoil: {}", wet_raw.load_0_1);
        assert!(salted.load_0_1 < wet_raw.load_0_1 * 0.15, "salted {} vs raw {}", salted.load_0_1, wet_raw.load_0_1);
        assert!(dried.load_0_1 < wet_raw.load_0_1 * 0.25, "dried {} vs raw {}", dried.load_0_1, wet_raw.load_0_1);

        // Moist warm anaerobic fruit mash + yeast/lactic fermenter produces fermentation_drive!
        let fruit = MatterSample::from_fracs(
            crate::elements::archetype_elem_fracs(34),
            1.0,
            BondTopology::carbohydrate(),
            PhaseState::Solid,
            298.0,
        );
        let mut yeast = MicrobePopulation::new(MicrobeGenome::random_fermenter(&mut rng), 0.20);
        let mut total_ferm = 0.0;
        for _ in 0..5 {
            let out = yeast.step_on_part(&fruit, 299.0, 0.65, 0.02, 0.0, 1.0, true, 86_400.0);
            total_ferm += out.fermentation_drive;
        }
        assert!(total_ferm > 0.5, "expected anaerobic sugar fermentation, got {total_ferm}");
    }
}
