//! 8-Compartment Functional Human Anatomy, Wearable `SkinZone` Garments & Adaptive Epitope Immunity
//! (Issue #52 Phase 3, US #25 & #26, Decision §5).
//!
//! Replaces the 3-scalar body, fixed 5-germ `immunity: [f32; 5]` array, and held-item `clothing()`
//! heuristic with 8 physically coupled anatomical compartments:
//! 1. [`HeadSenses`]: cranial thermal state, sensory precision gain, concussion/trauma.
//! 2. [`TorsoOrgans`]: authoritative conserved tissue pools (`lean_protein_kg`, `adipose_lipid_kg`,
//!    `glycogen_kg`, `bone_mineral_kg`), core temperature, and continuous `organ_function_0_1`.
//! 3. [`GutCompartment`]: digestive integrity, microbiome balance, and swallowed 24-element matter.
//! 4. [`CirculatoryImmune`]: body water, electrolyte balance, blood O2 saturation, toxin load,
//!    sepsis, active epitope-typed microbial infections, and 32-bit adaptive [`EpitopeAntibody`] memory.
//! 5. [`LimbCompartment`] (`left_manipulator`): grip force & fine motor precision degraded by local wounds/fractures.
//! 6. [`LimbCompartment`] (`right_manipulator`): independent right-hand grip force & precision.
//! 7. [`LimbCompartment`] (`legs_locomotion`): bipedal locomotion speed degraded by leg trauma.
//! 8. [`SkinZoneState; 5`] (`skin_zones`): `Head`, `Torso`, `Arms`, `Legs`, `Feet`, tracking
//!    physically attached wearable [`AssemblyId`]s and deriving conductive/wind/rain/armor protection
//!    strictly from attached parts' thickness, thermal conductivity, porosity, and hardness!

use serde::{Deserialize, Serialize};
use smallvec::SmallVec;
use soc_core::{AssemblyId, CanonicalHasher, Inventory, SkinZone};
use soc_matter::{MatterSample, MicrobeGenome, archetype_elem_fracs};
use soc_objects::AssemblyInstance;

/// Nominal adult tissue breakdown by dry mass:
/// - Lean protein (muscle + organs): 44% (archetype 31)
/// - Adipose lipid (energy reserve): 32% (archetype 37)
/// - Glycogen (fast carbohydrate): 9% (archetype 33)
/// - Structural bone mineral/collagen: 15% (archetype 40)
pub const LEAN_PROTEIN_FRAC: f64 = 0.44;
pub const ADIPOSE_LIPID_FRAC: f64 = 0.32;
pub const GLYCOGEN_FRAC: f64 = 0.09;
pub const BONE_MINERAL_FRAC: f64 = 0.15;

/// Compartment 1: Head & cranial sensory organs.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct HeadSenses {
    pub integrity_0_1: f32,
    pub temp_k: f32,
    pub concussion_0_1: f32,
    pub sensory_gain_0_1: f32,
}

impl Default for HeadSenses {
    fn default() -> Self {
        Self {
            integrity_0_1: 1.0,
            temp_k: 310.15,
            concussion_0_1: 0.0,
            sensory_gain_0_1: 1.0,
        }
    }
}

impl HeadSenses {
    pub fn is_valid(&self) -> bool {
        self.integrity_0_1.is_finite()
            && (0.0..=1.0).contains(&self.integrity_0_1)
            && self.temp_k.is_finite()
            && self.temp_k >= 2.7
            && self.concussion_0_1.is_finite()
            && (0.0..=1.0).contains(&self.concussion_0_1)
            && self.sensory_gain_0_1.is_finite()
            && (0.0..=1.5).contains(&self.sensory_gain_0_1)
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        h.write_f32(self.integrity_0_1);
        h.write_f32(self.temp_k);
        h.write_f32(self.concussion_0_1);
        h.write_f32(self.sensory_gain_0_1);
    }
}

/// Compartment 2: Core torso organs & distinct conserved tissue stores.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TorsoOrgans {
    pub integrity_0_1: f32,
    pub temp_k: f32,
    /// Lean muscle & organ protein mass (kg).
    pub lean_protein_kg: f64,
    /// Adipose lipid reserve mass (kg).
    pub adipose_lipid_kg: f64,
    /// Fast hepatic/muscle glycogen store (kg).
    pub glycogen_kg: f64,
    /// Mineralized structural bone mass (kg).
    pub bone_mineral_kg: f64,
    /// Continuous aggregate vital organ function `[0..1]`; reaches `0.0` upon lethal failure.
    pub organ_function_0_1: f32,
}

impl Default for TorsoOrgans {
    fn default() -> Self {
        Self::from_total_tissue_kg(20.0)
    }
}

impl TorsoOrgans {
    /// Initialize physiological tissue compartments from total dry tissue mass `total_kg`.
    pub fn from_total_tissue_kg(total_kg: f64) -> Self {
        let t = total_kg.max(0.0);
        Self {
            integrity_0_1: 1.0,
            temp_k: 310.15,
            lean_protein_kg: t * LEAN_PROTEIN_FRAC,
            adipose_lipid_kg: t * ADIPOSE_LIPID_FRAC,
            glycogen_kg: t * GLYCOGEN_FRAC,
            bone_mineral_kg: t * BONE_MINERAL_FRAC,
            organ_function_0_1: 1.0,
        }
    }

    #[inline]
    pub fn total_tissue_kg(&self) -> f64 {
        self.lean_protein_kg + self.adipose_lipid_kg + self.glycogen_kg + self.bone_mineral_kg
    }

    /// Synchronize compartment stores smoothly to match authoritative total dry tissue mass `target_kg`:
    /// draws down glycogen -> adipose -> lean protein sequentially under starvation (sparing bone),
    /// and rebuilds glycogen -> lean -> adipose when well-fed!
    pub fn sync_to_tissue_kg(&mut self, target_kg: f64, nominal_tissue_kg: f64) {
        let cur = self.total_tissue_kg();
        let diff = target_kg.max(0.0) - cur;
        if diff.abs() <= 1e-12 {
            return;
        }
        if diff > 0.0 {
            let mut rem = diff;
            let glyc_cap = nominal_tissue_kg * GLYCOGEN_FRAC * 1.25;
            let add_g = rem.min((glyc_cap - self.glycogen_kg).max(0.0));
            self.glycogen_kg += add_g;
            rem -= add_g;

            let bone_cap = nominal_tissue_kg * BONE_MINERAL_FRAC;
            let add_b = (rem * 0.25).min((bone_cap - self.bone_mineral_kg).max(0.0));
            self.bone_mineral_kg += add_b;
            rem -= add_b;

            let lean_cap = nominal_tissue_kg * LEAN_PROTEIN_FRAC * 1.15;
            let add_l = (rem * 0.55).min((lean_cap - self.lean_protein_kg).max(0.0));
            self.lean_protein_kg += add_l;
            rem -= add_l;

            self.adipose_lipid_kg += rem.max(0.0);
        } else {
            let mut loss = -diff;
            let take_g = loss.min(self.glycogen_kg);
            self.glycogen_kg -= take_g;
            loss -= take_g;

            let take_a = loss.min(self.adipose_lipid_kg);
            self.adipose_lipid_kg -= take_a;
            loss -= take_a;

            let take_l = loss.min(self.lean_protein_kg);
            self.lean_protein_kg -= take_l;
            loss -= take_l;

            let take_b = loss.min(self.bone_mineral_kg);
            self.bone_mineral_kg -= take_b;
        }
    }

    pub fn is_valid(&self) -> bool {
        [
            self.lean_protein_kg,
            self.adipose_lipid_kg,
            self.glycogen_kg,
            self.bone_mineral_kg,
        ]
        .iter()
        .all(|v| v.is_finite() && *v >= 0.0)
            && self.integrity_0_1.is_finite()
            && (0.0..=1.0).contains(&self.integrity_0_1)
            && self.temp_k.is_finite()
            && self.temp_k >= 2.7
            && self.organ_function_0_1.is_finite()
            && (0.0..=1.0).contains(&self.organ_function_0_1)
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        h.write_f32(self.integrity_0_1);
        h.write_f32(self.temp_k);
        h.write_f64(self.lean_protein_kg);
        h.write_f64(self.adipose_lipid_kg);
        h.write_f64(self.glycogen_kg);
        h.write_f64(self.bone_mineral_kg);
        h.write_f32(self.organ_function_0_1);
    }
}

/// Compartment 3: Gastrointestinal tract.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GutCompartment {
    pub integrity_0_1: f32,
    pub microbiome_balance_0_1: f32,
    pub contents_kg: f32,
}

impl Default for GutCompartment {
    fn default() -> Self {
        Self {
            integrity_0_1: 1.0,
            microbiome_balance_0_1: 0.85,
            contents_kg: 0.0,
        }
    }
}

impl GutCompartment {
    pub fn is_valid(&self) -> bool {
        self.integrity_0_1.is_finite()
            && (0.0..=1.0).contains(&self.integrity_0_1)
            && self.microbiome_balance_0_1.is_finite()
            && (0.0..=1.0).contains(&self.microbiome_balance_0_1)
            && self.contents_kg.is_finite()
            && self.contents_kg >= 0.0
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        h.write_f32(self.integrity_0_1);
        h.write_f32(self.microbiome_balance_0_1);
        h.write_f32(self.contents_kg);
    }
}

/// One active infectious microbial colony replicating inside the host.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ActiveInfection {
    pub genome: MicrobeGenome,
    /// Pathogen burden `[0..1]`.
    pub load_0_1: f32,
    /// Clonal adaptive antibody ramp-up during active infection `[0..1]`.
    pub active_response_0_1: f32,
}

impl ActiveInfection {
    pub fn is_valid(&self) -> bool {
        self.genome.is_valid()
            && self.load_0_1.is_finite()
            && (0.0..=1.5).contains(&self.load_0_1)
            && self.active_response_0_1.is_finite()
            && (0.0..=1.0).contains(&self.active_response_0_1)
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        self.genome.hash_into(h);
        h.write_f32(self.load_0_1);
        h.write_f32(self.active_response_0_1);
    }
}

/// One adaptive memory B/T-cell antibody pattern matched against 32-bit pathogen epitopes.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EpitopeAntibody {
    pub epitope: u32,
    pub affinity_0_1: f32,
}

impl EpitopeAntibody {
    pub fn is_valid(&self) -> bool {
        self.affinity_0_1.is_finite() && (0.0..=1.0).contains(&self.affinity_0_1)
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        h.write_u32(self.epitope);
        h.write_f32(self.affinity_0_1);
    }
}

/// Compartment 4: Circulatory, fluid/electrolyte, oxygen, toxin & adaptive epitope immune system.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CirculatoryImmune {
    pub blood_o2_0_1: f32,
    pub electrolytes_0_1: f32,
    pub toxin_load_0_1: f32,
    pub sepsis_0_1: f32,
    pub active_infections: SmallVec<[ActiveInfection; 4]>,
    pub epitope_memory: SmallVec<[EpitopeAntibody; 16]>,
}

impl Default for CirculatoryImmune {
    fn default() -> Self {
        Self {
            blood_o2_0_1: 0.98,
            electrolytes_0_1: 0.95,
            toxin_load_0_1: 0.0,
            sepsis_0_1: 0.0,
            active_infections: SmallVec::new(),
            epitope_memory: SmallVec::new(),
        }
    }
}

impl CirculatoryImmune {
    /// Peak adaptive antibody recognition `[0..1]` for an incoming 32-bit pathogen `epitope`.
    /// Requires strong Hamming overlap (`> 0.65`, i.e., `<= 11` differing bits out of 32).
    pub fn epitope_recognition(&self, epitope: u32) -> f32 {
        let mut best = 0.0f32;
        for ab in &self.epitope_memory {
            let sim = MicrobeGenome::epitope_similarity(ab.epitope, epitope);
            if sim > 0.65 {
                let match_eff = ((sim - 0.65) / 0.35).powi(2) * ab.affinity_0_1;
                best = best.max(match_eff);
            }
        }
        best.clamp(0.0, 1.0)
    }

    /// Expose the host to a microbial colony (via water, food, wound contact, or aerosol).
    /// Returns `true` if a new infection established!
    pub fn expose_microbe(&mut self, genome: MicrobeGenome, dose_0_1: f32, innate_resistance: f32, roll_0_1: f32) -> bool {
        if dose_0_1 <= 0.01 || genome.substrate_host <= 0.05 {
            return false;
        }
        // Boost existing matching infection if already colonized by a closely related epitope.
        for inf in &mut self.active_infections {
            if MicrobeGenome::epitope_similarity(inf.genome.epitope, genome.epitope) > 0.85 {
                inf.load_0_1 = (inf.load_0_1 + dose_0_1 * 0.15).min(1.0);
                return false;
            }
        }
        let memory_shield = self.epitope_recognition(genome.epitope);
        let eff_defense = (innate_resistance * 0.45 + memory_shield * 0.85).clamp(0.0, 0.97);
        let establish_prob = (dose_0_1 * genome.substrate_host * (1.0 - eff_defense)).clamp(0.0, 0.85);
        if roll_0_1 < establish_prob && self.active_infections.len() < 4 {
            self.active_infections.push(ActiveInfection {
                genome,
                load_0_1: (0.08 + 0.25 * dose_0_1 * (1.0 - memory_shield)).clamp(0.05, 0.50),
                active_response_0_1: (memory_shield * 0.65).clamp(0.0, 0.90),
            });
            return true;
        }
        // Subclinical exposure against a recognized epitope gently refreshes memory affinity.
        if memory_shield > 0.4 {
            self.record_antibody(genome.epitope, 0.15);
        }
        false
    }

    /// Store or strengthen a 32-bit [`EpitopeAntibody`] in bounded adaptive memory.
    pub fn record_antibody(&mut self, epitope: u32, gain: f32) {
        if let Some(existing) = self
            .epitope_memory
            .iter_mut()
            .find(|ab| MicrobeGenome::epitope_similarity(ab.epitope, epitope) > 0.90)
        {
            existing.affinity_0_1 = (existing.affinity_0_1 + gain).clamp(0.0, 0.98);
            return;
        }
        if self.epitope_memory.len() >= 16 {
            // Evict weakest oldest memory slot.
            if let Some((min_i, _)) = self
                .epitope_memory
                .iter()
                .enumerate()
                .min_by(|a, b| a.1.affinity_0_1.total_cmp(&b.1.affinity_0_1))
            {
                self.epitope_memory[min_i] = EpitopeAntibody {
                    epitope,
                    affinity_0_1: gain.clamp(0.15, 0.95),
                };
            }
        } else {
            self.epitope_memory.push(EpitopeAntibody {
                epitope,
                affinity_0_1: gain.clamp(0.15, 0.95),
            });
        }
    }

    /// Aggregate active illness burden `[0..1]`.
    #[inline]
    pub fn total_illness_load(&self) -> f32 {
        let mut sum = self.sepsis_0_1 * 0.8 + self.toxin_load_0_1 * 0.5;
        for inf in &self.active_infections {
            sum += inf.load_0_1;
        }
        sum.clamp(0.0, 1.0)
    }

    /// Step all active infections, adaptive clonal antibody expansion, toxin hepatic clearance,
    /// and sepsis progression over `dt_days`. Returns net physiological damage rate incurred.
    pub fn step_immune(
        &mut self,
        innate_resist: f32,
        nutrition_0_1: f32,
        core_temp_k: f32,
        virulence_scale: f32,
        dt_days: f32,
    ) -> f32 {
        let mut damage = 0.0f32;
        if dt_days <= 0.0 {
            return 0.0;
        }
        // Hepatic/renal clearance of swallowed toxins.
        if self.toxin_load_0_1 > 0.0 {
            damage += self.toxin_load_0_1 * 0.14 * dt_days;
            self.toxin_load_0_1 = (self.toxin_load_0_1 - 0.32 * nutrition_0_1 * dt_days).max(0.0);
        }

        let fever_bonus = ((core_temp_k - 310.15) / 2.2).clamp(0.0, 0.45);
        let mut cleared: SmallVec<[u32; 4]> = SmallVec::new();
        for inf in &mut self.active_infections {
            let mem = self.epitope_memory.iter().fold(0.0f32, |acc, ab| {
                let sim = MicrobeGenome::epitope_similarity(ab.epitope, inf.genome.epitope);
                if sim > 0.65 {
                    acc.max(((sim - 0.65) / 0.35).powi(2) * ab.affinity_0_1)
                } else {
                    acc
                }
            });
            // Clonal B/T-cell expansion ramps faster when memory recognizes the epitope!
            let ramp_rate = (0.14 + 0.55 * mem) * nutrition_0_1.clamp(0.25, 1.0);
            inf.active_response_0_1 = (inf.active_response_0_1 + ramp_rate * dt_days).clamp(0.0, 1.0);
            let pathogen_growth = inf.genome.virulence_0_1 * virulence_scale * (0.28 + 0.25 * inf.genome.substrate_host);
            let immune_clear = (innate_resist * 0.45 + inf.active_response_0_1 * 0.85 + mem * 0.40)
                * nutrition_0_1.clamp(0.25, 1.0)
                * (1.0 + fever_bonus);
            let delta = (pathogen_growth - immune_clear) * 0.38 * dt_days;
            inf.load_0_1 = (inf.load_0_1 + delta).clamp(0.0, 1.0);
            damage += inf.load_0_1 * inf.genome.virulence_0_1 * 0.075 * dt_days;
            if inf.load_0_1 < 0.035 {
                cleared.push(inf.genome.epitope);
            } else if inf.load_0_1 > 0.72 {
                self.sepsis_0_1 = (self.sepsis_0_1 + (inf.load_0_1 - 0.72) * 0.25 * dt_days).clamp(0.0, 1.0);
            }
        }
        self.active_infections.retain(|inf| inf.load_0_1 >= 0.035);
        for ep in cleared {
            self.record_antibody(ep, 0.75);
        }
        if self.active_infections.is_empty() && self.sepsis_0_1 > 0.0 {
            self.sepsis_0_1 = (self.sepsis_0_1 - 0.18 * nutrition_0_1 * dt_days).max(0.0);
        }
        damage += self.sepsis_0_1 * 0.22 * dt_days;
        damage
    }

    pub fn is_valid(&self) -> bool {
        [self.blood_o2_0_1, self.electrolytes_0_1, self.toxin_load_0_1, self.sepsis_0_1]
            .iter()
            .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
            && self.active_infections.iter().all(ActiveInfection::is_valid)
            && self.epitope_memory.iter().all(EpitopeAntibody::is_valid)
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        h.write_f32(self.blood_o2_0_1);
        h.write_f32(self.electrolytes_0_1);
        h.write_f32(self.toxin_load_0_1);
        h.write_f32(self.sepsis_0_1);
        h.write_u32(self.active_infections.len() as u32);
        for inf in &self.active_infections {
            inf.hash_into(h);
        }
        h.write_u32(self.epitope_memory.len() as u32);
        for ab in &self.epitope_memory {
            ab.hash_into(h);
        }
    }
}

/// Compartments 5, 6, 7: Left Manipulator, Right Manipulator, and Legs/Locomotion.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LimbCompartment {
    pub integrity_0_1: f32,
    pub wound_0_1: f32,
    pub fracture_0_1: f32,
    pub fatigue_0_1: f32,
}

impl Default for LimbCompartment {
    fn default() -> Self {
        Self {
            integrity_0_1: 1.0,
            wound_0_1: 0.0,
            fracture_0_1: 0.0,
            fatigue_0_1: 0.0,
        }
    }
}

impl LimbCompartment {
    /// Apply localized mechanical/thermal trauma to this limb (`wound`, `fracture`).
    pub fn apply_trauma(&mut self, wound: f32, fracture: f32) {
        self.wound_0_1 = (self.wound_0_1 + wound.max(0.0)).clamp(0.0, 1.0);
        self.fracture_0_1 = (self.fracture_0_1 + fracture.max(0.0)).clamp(0.0, 1.0);
        self.integrity_0_1 = (1.0 - 0.55 * self.wound_0_1 - 0.65 * self.fracture_0_1).clamp(0.05, 1.0);
    }

    /// Natural tissue healing when well-fed and hydrated.
    pub fn heal(&mut self, rate: f32) {
        let r = rate.max(0.0);
        self.wound_0_1 = (self.wound_0_1 - r).max(0.0);
        self.fracture_0_1 = (self.fracture_0_1 - r * 0.25).max(0.0);
        self.fatigue_0_1 = (self.fatigue_0_1 - r * 2.0).max(0.0);
        self.integrity_0_1 = (1.0 - 0.55 * self.wound_0_1 - 0.65 * self.fracture_0_1).clamp(0.05, 1.0);
    }

    /// Effective grip / strike force multiplier `[0.1 ..= 1.0]` for a manipulator limb.
    #[inline]
    pub fn grip_force_scale(&self) -> f32 {
        (self.integrity_0_1 * (1.0 - 0.35 * self.fatigue_0_1)).clamp(0.10, 1.0)
    }

    /// Fine motor precision multiplier `[0.15 ..= 1.0]` for delicate manipulation/knapping/joining.
    #[inline]
    pub fn precision_scale(&self) -> f32 {
        (1.0 - 0.50 * self.wound_0_1 - 0.60 * self.fracture_0_1 - 0.25 * self.fatigue_0_1).clamp(0.15, 1.0)
    }

    /// Bipedal walking/running speed multiplier `[0.15 ..= 1.0]` for `legs_locomotion`.
    #[inline]
    pub fn locomotion_speed_scale(&self) -> f32 {
        (1.0 - 0.45 * self.wound_0_1 - 0.70 * self.fracture_0_1 - 0.30 * self.fatigue_0_1).clamp(0.15, 1.0)
    }

    pub fn is_valid(&self) -> bool {
        [self.integrity_0_1, self.wound_0_1, self.fracture_0_1, self.fatigue_0_1]
            .iter()
            .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        h.write_f32(self.integrity_0_1);
        h.write_f32(self.wound_0_1);
        h.write_f32(self.fracture_0_1);
        h.write_f32(self.fatigue_0_1);
    }
}

/// Physical garment metrics derived strictly from the parts of a worn [`AssemblyInstance`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GarmentMetrics {
    /// Thermal insulation resistance `R` (m²·K/W), zero if non-insulating or empty.
    pub cover_r_m2k_w: f32,
    /// Fraction of the zone covered `[0..1]`.
    pub zone_coverage_0_1: f32,
    /// Wind convective blocking `[0..1]`.
    pub wind_block_0_1: f32,
    /// Rain wetting blocking `[0..1]`.
    pub rain_block_0_1: f32,
    /// Surface mechanical armor (Mohs × thickness factor).
    pub armor_mohs: f32,
}

/// Evaluate the physical thermal, wind, rain, and mechanical protection of an [`AssemblyInstance`]
/// worn on `zone` strictly from its parts' thickness, thermal conductivity, porosity, hardness, and area.
pub fn evaluate_garment_protection(asm: &AssemblyInstance, zone: SkinZone) -> GarmentMetrics {
    if asm.parts.is_empty() {
        return GarmentMetrics::default();
    }
    let zone_area_m2 = 1.8 * zone.area_fraction();
    let mut covered_area = 0.0f32;
    let mut r_weighted = 0.0f32;
    let mut wind_weighted = 0.0f32;
    let mut rain_weighted = 0.0f32;
    let mut armor_max = 0.0f32;

    for p in &asm.parts {
        let props = p.props();
        let a = (p.geom.length_m * p.geom.width_m).max(0.01);
        let thick = p.geom.thickness_m.max(0.001);
        // Conductive resistance `R = thickness / k`, plus still-air loft trapped in flexible low-k organic
        // hides, wool, fur, and woven fibers!
        let k = props.thermal_cond_w_mk.max(0.035);
        let loft_air_r = if props.thermal_cond_w_mk < 0.35 && props.hardness_mohs < 2.5 {
            // Flexible hide/fur/wool/cloth traps a 4..12 mm still air boundary layer (k_air ~ 0.026 W/m·K).
            (thick * 0.85 / 0.035).clamp(0.02, 0.65)
        } else {
            0.0
        };
        let wet_penalty = 1.0 - 0.55 * p.moisture.clamp(0.0, 1.0);
        let r_part = ((thick / k) + loft_air_r).clamp(0.0, 0.95) * wet_penalty;

        let seal = (1.0 - p.geom.porosity_0_1).clamp(0.05, 1.0);
        // Waterproof hide/oiled/dense low-porosity wraps shed rain; porous cloth sheds partially.
        let rain_b = (seal * (0.45 + 0.55 * (1.0 - p.geom.porosity_0_1))).clamp(0.0, 0.98);
        let wind_b = (0.35 + 0.65 * seal).clamp(0.0, 0.98);
        let armor = (props.hardness_mohs * (thick / 0.005).clamp(0.3, 3.0)).clamp(0.0, 10.0);

        covered_area += a;
        r_weighted += r_part * a;
        wind_weighted += wind_b * a;
        rain_weighted += rain_b * a;
        armor_max = armor_max.max(armor);
    }

    if covered_area <= 0.0 {
        return GarmentMetrics::default();
    }
    let frac = (covered_area / zone_area_m2.max(0.05)).clamp(0.0, 1.0);
    GarmentMetrics {
        cover_r_m2k_w: (r_weighted / covered_area).clamp(0.0, 1.2),
        zone_coverage_0_1: frac,
        wind_block_0_1: (wind_weighted / covered_area * frac).clamp(0.0, 0.98),
        rain_block_0_1: (rain_weighted / covered_area * frac).clamp(0.0, 0.98),
        armor_mohs: armor_max * frac,
    }
}

/// Compartment 8 (per zone): Skin surface zone (`Head`, `Torso`, `Arms`, `Legs`, `Feet`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SkinZoneState {
    pub temp_k: f32,
    pub wetness_0_1: f32,
    pub wound_0_1: f32,
    /// Physically attached wearable assembly on this zone (NEVER a held hand item!).
    pub worn_assembly: Option<AssemblyId>,
    /// Derived thermal resistance `R` (m²·K/W) from `worn_assembly`.
    pub cover_r_m2k_w: f32,
    /// Derived fractional zone coverage `[0..1]`.
    pub cover_frac_0_1: f32,
    /// Derived convective wind blocking `[0..1]`.
    pub wind_block_0_1: f32,
    /// Derived rain blocking `[0..1]`.
    pub rain_block_0_1: f32,
    /// Derived surface armor from worn assembly.
    pub armor_mohs: f32,
}

impl Default for SkinZoneState {
    fn default() -> Self {
        Self {
            temp_k: 306.5,
            wetness_0_1: 0.0,
            wound_0_1: 0.0,
            worn_assembly: None,
            cover_r_m2k_w: 0.0,
            cover_frac_0_1: 0.0,
            wind_block_0_1: 0.0,
            rain_block_0_1: 0.0,
            armor_mohs: 0.0,
        }
    }
}

impl SkinZoneState {
    pub fn apply_garment(&mut self, aid: AssemblyId, metrics: GarmentMetrics) {
        self.worn_assembly = Some(aid);
        self.cover_r_m2k_w = metrics.cover_r_m2k_w;
        self.cover_frac_0_1 = metrics.zone_coverage_0_1;
        self.wind_block_0_1 = metrics.wind_block_0_1;
        self.rain_block_0_1 = metrics.rain_block_0_1;
        self.armor_mohs = metrics.armor_mohs;
    }

    pub fn clear_garment(&mut self) {
        self.worn_assembly = None;
        self.cover_r_m2k_w = 0.0;
        self.cover_frac_0_1 = 0.0;
        self.wind_block_0_1 = 0.0;
        self.rain_block_0_1 = 0.0;
        self.armor_mohs = 0.0;
    }

    pub fn is_valid(&self) -> bool {
        self.temp_k.is_finite()
            && self.temp_k >= 2.7
            && [
                self.wetness_0_1,
                self.wound_0_1,
                self.cover_frac_0_1,
                self.wind_block_0_1,
                self.rain_block_0_1,
            ]
            .iter()
            .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
            && self.cover_r_m2k_w.is_finite()
            && self.cover_r_m2k_w >= 0.0
            && self.armor_mohs.is_finite()
            && self.armor_mohs >= 0.0
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        h.write_f32(self.temp_k);
        h.write_f32(self.wetness_0_1);
        h.write_f32(self.wound_0_1);
        h.write_u64(self.worn_assembly.map_or(0, AssemblyId::raw));
        h.write_f32(self.cover_r_m2k_w);
        h.write_f32(self.cover_frac_0_1);
        h.write_f32(self.wind_block_0_1);
        h.write_f32(self.rain_block_0_1);
        h.write_f32(self.armor_mohs);
    }
}

/// Complete 8-compartment functional human anatomy (Issue #52 Phase 3, US #25 & #26).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HumanAnatomy {
    pub head_senses: HeadSenses,
    pub torso_organs: TorsoOrgans,
    pub gut: GutCompartment,
    pub circulatory_immune: CirculatoryImmune,
    pub left_manipulator: LimbCompartment,
    pub right_manipulator: LimbCompartment,
    pub legs_locomotion: LimbCompartment,
    pub skin_zones: [SkinZoneState; 5],
}

impl Default for HumanAnatomy {
    fn default() -> Self {
        Self::new(20.0)
    }
}

impl HumanAnatomy {
    pub fn new(tissue_kg: f64) -> Self {
        Self {
            head_senses: HeadSenses::default(),
            torso_organs: TorsoOrgans::from_total_tissue_kg(tissue_kg),
            gut: GutCompartment::default(),
            circulatory_immune: CirculatoryImmune::default(),
            left_manipulator: LimbCompartment::default(),
            right_manipulator: LimbCompartment::default(),
            legs_locomotion: LimbCompartment::default(),
            skin_zones: [SkinZoneState::default(); 5],
        }
    }

    #[inline]
    pub fn skin_zone(&self, z: SkinZone) -> &SkinZoneState {
        &self.skin_zones[z.index()]
    }

    #[inline]
    pub fn skin_zone_mut(&mut self, z: SkinZone) -> &mut SkinZoneState {
        &mut self.skin_zones[z.index()]
    }

    /// Area-weighted whole-body garment protection `(cover_r, cover_frac, wind_block, rain_block)`
    /// computed EXCLUSIVELY from assemblies physically worn on `skin_zones` (never held items!).
    pub fn effective_skin_protection(&self) -> (f64, f64, f64, f64) {
        let mut frac_sum = 0.0f64;
        let mut r_weighted = 0.0f64;
        let mut wind_sum = 0.0f64;
        let mut rain_sum = 0.0f64;
        for z in SkinZone::ALL {
            let w = f64::from(z.area_fraction());
            let sz = &self.skin_zones[z.index()];
            let cf = f64::from(sz.cover_frac_0_1);
            frac_sum += w * cf;
            r_weighted += w * cf * f64::from(sz.cover_r_m2k_w);
            wind_sum += w * f64::from(sz.wind_block_0_1);
            rain_sum += w * f64::from(sz.rain_block_0_1);
        }
        let cover_r = if frac_sum > 1e-6 { r_weighted / frac_sum } else { 0.0 };
        (cover_r, frac_sum.clamp(0.0, 1.0), wind_sum.clamp(0.0, 0.98), rain_sum.clamp(0.0, 0.98))
    }

    /// Dominant or bilateral manipulator grip force factor `[0.1..1.0]`.
    #[inline]
    pub fn manipulator_grip_scale(&self) -> f32 {
        0.5 * (self.left_manipulator.grip_force_scale() + self.right_manipulator.grip_force_scale())
    }

    /// Fine motor precision factor `[0.15..1.0]` combining manipulators and head sensory gain.
    #[inline]
    pub fn manipulator_precision_scale(&self) -> f32 {
        let hands = 0.5 * (self.left_manipulator.precision_scale() + self.right_manipulator.precision_scale());
        (hands * self.head_senses.sensory_gain_0_1.clamp(0.3, 1.0)).clamp(0.15, 1.0)
    }

    /// Walking/running speed multiplier `[0.15..1.0]` from `legs_locomotion`.
    #[inline]
    pub fn locomotion_speed_scale(&self) -> f32 {
        self.legs_locomotion.locomotion_speed_scale()
    }

    /// Aggregate nociceptive pain `[0..1]` across all wounds, fractures, burns, and toxins.
    #[inline]
    pub fn nociceptive_pain_0_1(&self) -> f32 {
        let limb_pain = self.left_manipulator.wound_0_1 * 0.35
            + self.left_manipulator.fracture_0_1 * 0.55
            + self.right_manipulator.wound_0_1 * 0.35
            + self.right_manipulator.fracture_0_1 * 0.55
            + self.legs_locomotion.wound_0_1 * 0.40
            + self.legs_locomotion.fracture_0_1 * 0.65;
        let skin_pain: f32 = self.skin_zones.iter().map(|s| s.wound_0_1 * 0.25).sum();
        let core_pain = self.head_senses.concussion_0_1 * 0.5 + self.circulatory_immune.toxin_load_0_1 * 0.4;
        (limb_pain + skin_pain + core_pain).clamp(0.0, 1.0)
    }

    /// Update peripheral skin zone temperatures & wetness from core temp, air temp, rain, and worn garments.
    pub fn update_skin_thermal(&mut self, core_temp_k: f32, air_temp_k: f32, rain_mm_hr: f32, dt_days: f32) {
        self.torso_organs.temp_k = core_temp_k;
        self.head_senses.temp_k = core_temp_k - 0.15 * (core_temp_k - air_temp_k).clamp(-4.0, 4.0);
        for sz in &mut self.skin_zones {
            let ins = (sz.cover_r_m2k_w * sz.cover_frac_0_1).clamp(0.0, 1.2);
            // Covered insulated skin stays close to core temp; bare skin cools toward air temp!
            let weight_core = (0.45 + 0.42 * (ins / (ins + 0.25))).clamp(0.35, 0.92);
            sz.temp_k = (core_temp_k * weight_core + air_temp_k * (1.0 - weight_core)).max(2.7);
            if rain_mm_hr > 0.2 {
                let wet_in = (rain_mm_hr * 0.12 * (1.0 - sz.rain_block_0_1) * dt_days).clamp(0.0, 1.0);
                sz.wetness_0_1 = (sz.wetness_0_1 + wet_in).clamp(0.0, 1.0);
            } else {
                let dry_rate = (0.8 + 0.04 * (air_temp_k - 280.0).max(0.0)) * dt_days;
                sz.wetness_0_1 = (sz.wetness_0_1 - dry_rate).max(0.0);
            }
        }
    }

    /// Update continuous `organ_function_0_1` from core thermal stress, blood O2, dehydration,
    /// starvation, sepsis, and toxins (no scripted sudden death switches!).
    pub fn update_organ_function(
        &mut self,
        tissue_ratio: f64,
        water_ratio: f64,
        core_temp_k: f32,
        ambient_o2_frac: f32,
        immune_damage: f32,
        dt_days: f32,
    ) {
        // Blood O2 saturation tracks ambient O2 partial fraction.
        let target_o2 = ((ambient_o2_frac / 0.19).clamp(0.0, 1.0) * 0.98).clamp(0.25, 0.99);
        self.circulatory_immune.blood_o2_0_1 += (target_o2 - self.circulatory_immune.blood_o2_0_1) * (dt_days * 4.0).min(1.0);

        let hypoxia_stress = ((0.82 - self.circulatory_immune.blood_o2_0_1) / 0.35).clamp(0.0, 1.0);
        let hypo_temp = ((301.5 - core_temp_k) / 4.5).clamp(0.0, 1.0);
        let hyper_temp = ((core_temp_k - 314.5) / 2.5).clamp(0.0, 1.0);
        let starv_stress = ((0.58 - tissue_ratio as f32) / 0.10).clamp(0.0, 1.0);
        let dehyd_stress = ((0.83 - water_ratio as f32) / 0.04).clamp(0.0, 1.0);

        let total_stress = hypoxia_stress * 0.6 + (hypo_temp + hyper_temp) * 0.5 + starv_stress * 0.4 + dehyd_stress * 0.5;
        let net_loss = immune_damage + total_stress * 0.15 * dt_days.min(2.0);
        if net_loss > 1e-4 {
            self.torso_organs.organ_function_0_1 = (self.torso_organs.organ_function_0_1 - net_loss).clamp(0.0, 1.0);
        } else if tissue_ratio > 0.72 && water_ratio > 0.86 {
            self.torso_organs.organ_function_0_1 = (self.torso_organs.organ_function_0_1 + 0.06 * dt_days).clamp(0.0, 1.0);
            let heal_r = 0.08 * dt_days;
            self.left_manipulator.heal(heal_r);
            self.right_manipulator.heal(heal_r);
            self.legs_locomotion.heal(heal_r);
            self.head_senses.concussion_0_1 = (self.head_senses.concussion_0_1 - heal_r).max(0.0);
            for sz in &mut self.skin_zones {
                sz.wound_0_1 = (sz.wound_0_1 - heal_r).max(0.0);
            }
        }
        self.head_senses.sensory_gain_0_1 = (1.0 - 0.55 * self.head_senses.concussion_0_1 - 0.35 * hypoxia_stress).clamp(0.2, 1.0);
    }

    /// Tally all 4 tissue compartments (`lean_protein`, `adipose_lipid`, `glycogen`, `bone_mineral`)
    /// into exact 24-element `Inventory` (helper for diagnostic verification).
    pub fn add_tissues_to_inventory(&self, inv: &mut Inventory) {
        inv.add_scaled_elements(&archetype_elem_fracs(31), self.torso_organs.lean_protein_kg);
        inv.add_scaled_elements(&archetype_elem_fracs(37), self.torso_organs.adipose_lipid_kg);
        inv.add_scaled_elements(&archetype_elem_fracs(33), self.torso_organs.glycogen_kg);
        inv.add_scaled_elements(&archetype_elem_fracs(40), self.torso_organs.bone_mineral_kg);
    }

    /// Expose the gut & circulatory system to toxins from a swallowed `MatterSample`.
    pub fn ingest_toxin_dose(&mut self, dose_kg: f64) {
        if dose_kg > 0.0 {
            self.circulatory_immune.toxin_load_0_1 =
                (self.circulatory_immune.toxin_load_0_1 + (dose_kg * 3.5) as f32).clamp(0.0, 1.0);
            self.gut.integrity_0_1 = (self.gut.integrity_0_1 - (dose_kg * 1.2) as f32).clamp(0.2, 1.0);
        }
    }

    /// Helper to update gut contents mass mirror.
    #[inline]
    pub fn sync_gut_contents(&mut self, gut_matter: &MatterSample, legacy_gut_kg: f64) {
        self.gut.contents_kg = (gut_matter.total_kg() + legacy_gut_kg).max(0.0) as f32;
    }

    pub fn is_valid(&self) -> bool {
        self.head_senses.is_valid()
            && self.torso_organs.is_valid()
            && self.gut.is_valid()
            && self.circulatory_immune.is_valid()
            && self.left_manipulator.is_valid()
            && self.right_manipulator.is_valid()
            && self.legs_locomotion.is_valid()
            && self.skin_zones.iter().all(SkinZoneState::is_valid)
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        self.head_senses.hash_into(h);
        self.torso_organs.hash_into(h);
        self.gut.hash_into(h);
        self.circulatory_immune.hash_into(h);
        self.left_manipulator.hash_into(h);
        self.right_manipulator.hash_into(h);
        self.legs_locomotion.hash_into(h);
        for sz in &self.skin_zones {
            sz.hash_into(h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soc_core::{PartId, SplitMix64, WorldPos};
    use soc_matter::{MaterialMix, MicrobeGenome, TransmissionVector};
    use soc_objects::{PartGeometry, PhysicalPart};

    #[test]
    fn worn_skin_zone_garment_insulates_while_bare_body_does_not() {
        let mut bare = HumanAnatomy::new(20.0);
        let mut clothed = HumanAnatomy::new(20.0);

        let cloak_geom = PartGeometry::from_box_and_edge(0.95, 0.75, 0.014, 1.8, 5000.0, 1.0);
        let cloak_part = PhysicalPart::new(PartId(1), MaterialMix::pure(38), cloak_geom, 1.8, 290.0); // Hide cloak
        let cloak = AssemblyInstance::single_part(AssemblyId(10), WorldPos::default(), cloak_part, None, 0);

        let m_torso = evaluate_garment_protection(&cloak, SkinZone::Torso);
        assert!(m_torso.cover_r_m2k_w > 0.25, "hide cloak R = {}", m_torso.cover_r_m2k_w);
        assert!(m_torso.rain_block_0_1 > 0.4);
        clothed.skin_zone_mut(SkinZone::Torso).apply_garment(cloak.instance_id, m_torso);
        clothed.skin_zone_mut(SkinZone::Arms).apply_garment(cloak.instance_id, evaluate_garment_protection(&cloak, SkinZone::Arms));

        let (r_bare, f_bare, _, _) = bare.effective_skin_protection();
        let (r_clothed, f_clothed, w_clothed, rain_clothed) = clothed.effective_skin_protection();
        assert_eq!(r_bare, 0.0);
        assert_eq!(f_bare, 0.0);
        assert!(r_clothed > 0.25 && f_clothed > 0.45 && w_clothed > 0.3 && rain_clothed > 0.25);

        bare.update_skin_thermal(310.15, 260.0, 2.0, 0.25);
        clothed.update_skin_thermal(310.15, 260.0, 2.0, 0.25);
        assert!(clothed.skin_zone(SkinZone::Torso).temp_k > bare.skin_zone(SkinZone::Torso).temp_k + 4.0);
    }

    #[test]
    fn localized_limb_trauma_independently_impairs_grip_vs_locomotion() {
        let mut a = HumanAnatomy::new(20.0);
        let base_grip = a.manipulator_grip_scale();
        let base_speed = a.locomotion_speed_scale();

        a.right_manipulator.apply_trauma(0.6, 0.5);
        assert!(a.manipulator_grip_scale() < base_grip * 0.75);
        assert!((a.locomotion_speed_scale() - base_speed).abs() < 1e-6);

        a.legs_locomotion.apply_trauma(0.5, 0.6);
        assert!(a.locomotion_speed_scale() < base_speed * 0.50);
    }

    #[test]
    fn adaptive_32bit_epitope_immunity_recognizes_near_epitopes_and_misses_distant_ones() {
        let mut rng = SplitMix64::new(55);
        let mut ci = CirculatoryImmune::default();
        let g1 = MicrobeGenome::random_host_pathogen(&mut rng, TransmissionVector::Respiratory, 1.0);
        assert!(ci.expose_microbe(g1, 0.8, 0.3, 0.05));
        assert_eq!(ci.active_infections.len(), 1);

        // Simulate recovery over 14 days so adaptive memory clears and records the 32-bit epitope!
        for _ in 0..20 {
            ci.step_immune(0.65, 1.0, 311.5, 0.8, 1.0);
        }
        assert!(ci.active_infections.is_empty(), "expected clearance");
        assert!(ci.epitope_recognition(g1.epitope) > 0.65, "expected strong memory match");

        // 1-bit mutated cousin is strongly recognized; bitwise-inverted distant strain evades memory!
        let near_ep = g1.epitope ^ 1;
        let far_ep = !g1.epitope;
        assert!(ci.epitope_recognition(near_ep) > 0.50);
        assert_eq!(ci.epitope_recognition(far_ep), 0.0);
    }
}
