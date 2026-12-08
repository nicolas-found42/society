//! Subsystem I: human bodies.
//!
//! A body is made of real matter: `tissue_kg` of a fixed tissue blend (muscle, fat, skin, bone
//! from the material table), `water_kg` of body water, and `heat_j` of sensible heat. Everything
//! a person does moves matter and energy between these stores and the world:
//!
//! - metabolism oxidizes tissue with the patch's oxygen (CO2 to the air, water to the body, heat to
//!   the body);
//! - eating turns food into tissue at a fixed assimilation efficiency, the rest is oxidized;
//! - drinking moves patch water into the body, sweating and breathing move it out as vapor with
//!   its latent heat;
//! - pregnancy grows a fetus out of the mother's tissue and nursing moves her tissue to the infant;
//! - at death the body becomes a corpse object that rots under Subsystem E.
//!
//! Temperatures, reserves and drives are derived from the stores, never set directly.

use serde::{Deserialize, Serialize};
use soc_biology::HumanAnatomy;
use soc_core::{AgentId, CanonicalHasher, Inventory, SplitMix64, WorldPos};
use soc_matter::{MaterialTable, chem};
use soc_mind::{AgentMind, Interoception};

/// Body tissue blend (non-water mass): muscle/organs, fat, skin, bone (material IDs and mass
/// fractions). About a third of the dry mass is fat, as in a healthy adult (~12 kg of 68 kg).
pub const TISSUE: [(u16, f64); 4] = [(31, 0.42), (37, 0.33), (38, 0.10), (40, 0.15)];
/// Fraction of digestible food energy that becomes tissue (the rest is oxidized as heat).
pub const ASSIMILATION: f64 = 0.8;
/// Digestible food the gut holds at most for a nominal adult (kg); a full stomach stops eating.
pub const GUT_CAPACITY_KG: f64 = 1.5;
/// Time constant of digestion (s): about two thirds of a meal is absorbed within four hours.
pub const DIGESTION_TAU_S: f64 = 4.0 * 3600.0;
/// Muscle efficiency: share of metabolic energy that becomes mechanical work.
pub const MUSCLE_EFFICIENCY: f64 = 0.25;
/// Resting metabolic power of a nominal adult (W), about 1,950 kcal per day.
pub const BASAL_POWER_W: f64 = 94.0;
/// Core temperature the body defends (K).
pub const CORE_SET_POINT_K: f64 = 310.15;
/// Tissue fraction of nominal below which starvation kills.
pub const STARVATION_FLOOR: f64 = 0.55;
/// Body-water fraction of nominal below which dehydration kills (about 15% loss).
pub const DEHYDRATION_FLOOR: f64 = 0.85;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HumanSex {
    Female,
    Male,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(usize)]
pub enum DeathCause {
    Starvation = 0,
    Dehydration = 1,
    Thermal = 2,
    Illness = 3,
    Wildlife = 4,
    Homicide = 5,
    Accident = 6,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct InheritedTraits {
    pub stature: f32,
    pub strength: f32,
    pub disease_resistance: f32,
    pub inbreeding_coeff: f32,
    pub emotional_sensitivity: f32,
}

impl InheritedTraits {
    pub fn random_founder(rng: &mut SplitMix64) -> Self {
        Self::random_founder_with_variance(1.0, rng)
    }

    pub fn random_founder_with_variance(variance_scale: f32, rng: &mut SplitMix64) -> Self {
        let s = variance_scale.clamp(0.0, 3.0);
        Self {
            stature: (1.0 + rng.range_f32(-0.12, 0.12) * s).clamp(0.65, 1.35),
            strength: (1.0 + rng.range_f32(-0.15, 0.15) * s).clamp(0.50, 1.40),
            disease_resistance: (0.575 + rng.range_f32(-0.175, 0.175) * s).clamp(0.10, 0.95),
            inbreeding_coeff: 0.0,
            emotional_sensitivity: (1.0 + rng.range_f32(-0.25, 0.25) * s).clamp(0.25, 1.75),
        }
    }

    pub fn inherit(a: &Self, b: &Self, relatedness: f32, inbreeding_harm: bool, rng: &mut SplitMix64) -> Self {
        let penalty = if inbreeding_harm { (relatedness * 0.35).clamp(0.0, 0.45) } else { 0.0 };
        Self {
            stature: (0.5 * (a.stature + b.stature) + rng.next_normal_f32() * 0.04 - penalty * 0.15).clamp(0.65, 1.35),
            strength: (0.5 * (a.strength + b.strength) + rng.next_normal_f32() * 0.05 - penalty * 0.25).clamp(0.50, 1.40),
            disease_resistance: (0.5 * (a.disease_resistance + b.disease_resistance) + rng.next_normal_f32() * 0.05
                - penalty * 0.40)
                .clamp(0.10, 0.95),
            inbreeding_coeff: relatedness.clamp(0.0, 1.0),
            emotional_sensitivity: ((a.emotional_sensitivity + b.emotional_sensitivity) * 0.5
                + rng.next_normal_f32() * 0.03).clamp(0.25, 1.75),
        }
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_f32(self.stature);
        hasher.write_f32(self.strength);
        hasher.write_f32(self.disease_resistance);
        hasher.write_f32(self.inbreeding_coeff);
        hasher.write_f32(self.emotional_sensitivity);
    }
}

/// Chemical energy of one kilogram of body tissue (J/kg), cached for the builtin table.
#[inline]
pub fn tissue_energy_j_per_kg(table: &MaterialTable) -> f64 {
    use std::sync::OnceLock;
    static CACHED: OnceLock<f64> = OnceLock::new();
    *CACHED.get_or_init(|| {
        TISSUE
            .iter()
            .map(|&(id, f)| f * chem::chemical_energy_j_per_kg(&table.get(id).props))
            .sum()
    })
}

/// Specific heat of body tissue (J/kg/K), cached for the builtin table.
#[inline]
pub fn tissue_specific_heat(table: &MaterialTable) -> f64 {
    use std::sync::OnceLock;
    static CACHED: OnceLock<f64> = OnceLock::new();
    *CACHED.get_or_init(|| {
        TISSUE
            .iter()
            .map(|&(id, f)| f * chem::specific_heat_j_kg_k(&table.get(id).props))
            .sum()
    })
}

/// Lean adult tissue and water mass for a given stature and age (kg).
pub fn nominal_body_kg(stature: f32, age_days: f64) -> (f64, f64) {
    let years = age_days / 365.0;
    // Birth 3.4 kg total, adult about 68 kg at stature 1.0; growth roughly linear to 18 years.
    let growth = (years / 18.0).clamp(0.0, 1.0);
    let total = 3.4 + (68.0 * f64::from(stature) - 3.4) * growth;
    (total * 0.40, total * 0.60)
}

/// Complete physical + cognitive state of one human (Subsystems I and J).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HumanAgent {
    pub id: AgentId,
    pub pos: WorldPos,
    pub sex: HumanSex,
    /// Kept in f64 so minute-sized steps still advance an older adult's age.
    pub age_days: f64,
    pub alive: bool,
    pub death_cause: Option<DeathCause>,
    pub death_tick: Option<u64>,
    pub parent_a: Option<AgentId>,
    pub parent_b: Option<AgentId>,
    pub generation: u16,
    #[serde(default)]
    pub band_id: u16,
    pub traits: InheritedTraits,

    // --- Authoritative body stores ---
    /// Body tissue (blend [`TISSUE`]), kg.
    pub tissue_kg: f64,
    /// Body water, kg.
    pub water_kg: f64,
    /// Sensible heat of tissue and water (J).
    pub heat_j: f64,
    /// Fetal tissue carried during pregnancy (same blend), kg.
    pub fetus_kg: f64,
    /// Swallowed digestible food not yet absorbed (material, kg). It is digested over hours, so
    /// the heat of digestion is released gradually rather than all at the moment of eating.
    #[serde(default)]
    pub gut: Vec<(u16, f64)>,
    /// Swallowed 24-element digestible matter from [`PhysicalPart`]s (conserved identically).
    #[serde(default)]
    pub gut_matter: soc_matter::MatterSample,

    // --- Derived from the stores by `sync` ---
    /// Usable energy reserve above the starvation floor (kcal).
    pub energy_kcal: f32,
    /// Body water above the dehydration floor (kg, about liters).
    pub water_liters: f32,
    /// Core temperature (K).
    pub body_temp_k: f32,

    pub health_0_1: f32,
    pub injury_0_1: f32,
    pub fatigue_0_1: f32,
    pub illness_load_0_1: f32,
    /// Full 8-compartment functional anatomy: Head/Senses, Torso Organs, Gut, Circulatory/Immune
    /// (with 32-bit adaptive epitope memory), Left/Right Manipulators, Legs/Locomotion, and 5 SkinZones.
    pub anatomy: HumanAnatomy,
    /// Days pregnant (real 270-day gestation).
    pub pregnant_days: Option<f32>,
    pub partner_id: Option<AgentId>,
    pub guardian: Option<AgentId>,
    pub bond: Option<AgentId>,
    /// Muscle work done in the last action (J), for fatigue.
    pub last_work_j: f32,
    /// Seconds since the last meal reached the gut (for diagnostics only).
    pub since_meal_s: f64,
    /// Simulated time (s) up to which this person's body, mind and hands have been run. People
    /// in a fast situation run every fine step; the rest catch up once an action slot is owed.
    #[serde(default)]
    pub paced_to_s: f64,
    /// Raw 8-channel physiological interoceptive drive vector (zero leaked goals!).
    pub intero: Interoception,
    pub mind: AgentMind,
    /// Isolated per-person SplitMix64 stream (PRD 6.1).
    pub rng: SplitMix64,
}

impl HumanAgent {
    fn blank(id: AgentId, pos: WorldPos, sex: HumanSex, age_days: f64, traits: InheritedTraits, mut rng: SplitMix64) -> Self {
        let mind = AgentMind::new_with_rng(&mut rng);
        Self {
            id,
            pos,
            sex,
            age_days,
            alive: true,
            death_cause: None,
            death_tick: None,
            parent_a: None,
            parent_b: None,
            generation: 0,
            band_id: 0,
            traits,
            tissue_kg: 0.0,
            water_kg: 0.0,
            heat_j: 0.0,
            fetus_kg: 0.0,
            gut: Vec::new(),
            gut_matter: soc_matter::MatterSample::default(),
            energy_kcal: 0.0,
            water_liters: 0.0,
            body_temp_k: CORE_SET_POINT_K as f32,
            health_0_1: 1.0,
            injury_0_1: 0.0,
            fatigue_0_1: 0.1,
            illness_load_0_1: 0.0,
            anatomy: HumanAnatomy::new(0.0),
            pregnant_days: None,
            partner_id: None,
            guardian: None,
            bond: None,
            last_work_j: 0.0,
            since_meal_s: 0.0,
            paced_to_s: 0.0,
            intero: Interoception::default(),
            mind,
            rng,
        }
    }

    /// A founder adult. Their body mass is part of the world's starting inventory.
    pub fn new_founder(id: AgentId, pos: WorldPos, sex: HumanSex, mut rng: SplitMix64, table: &MaterialTable) -> Self {
        let traits = InheritedTraits::random_founder(&mut rng);
        let age_days = f64::from(rng.range_f32(20.0 * 365.0, 28.0 * 365.0));
        Self::new_founder_configured(id, pos, sex, age_days, traits, 0, rng, table)
    }

    /// A founder configured by a `FoundingBandConfig` (explicit age, variance-scaled traits, band ID).
    #[allow(clippy::too_many_arguments)]
    pub fn new_founder_configured(
        id: AgentId,
        pos: WorldPos,
        sex: HumanSex,
        age_days: f64,
        traits: InheritedTraits,
        band_id: u16,
        rng: SplitMix64,
        table: &MaterialTable,
    ) -> Self {
        let mut h = Self::blank(id, pos, sex, age_days.max(0.0), traits, rng);
        h.band_id = band_id;
        let (t, w) = nominal_body_kg(traits.stature, h.age_days);
        h.tissue_kg = t;
        h.water_kg = w;
        h.heat_j = h.heat_capacity_j_k(table) * CORE_SET_POINT_K;
        h.sync(table);
        h
    }

    /// A newborn made of the matter, water and heat its mother hands over at birth.
    #[allow(clippy::too_many_arguments)]
    pub fn new_infant(
        id: AgentId,
        pos: WorldPos,
        sex: HumanSex,
        parent_a: AgentId,
        parent_b: AgentId,
        generation: u16,
        traits: InheritedTraits,
        tissue_kg: f64,
        water_kg: f64,
        heat_j: f64,
        rng: SplitMix64,
        table: &MaterialTable,
    ) -> Self {
        let mut h = Self::blank(id, pos, sex, 0.0, traits, rng);
        h.parent_a = Some(parent_a);
        h.parent_b = Some(parent_b);
        h.generation = generation;
        h.fatigue_0_1 = 0.2;
        h.tissue_kg = tissue_kg;
        h.water_kg = water_kg;
        h.heat_j = heat_j;
        h.sync(table);
        h
    }

    #[inline]
    pub fn is_adult(&self) -> bool {
        self.age_days >= 16.0 * 365.0
    }

    /// Infants under two cannot walk far or feed themselves; they ride with their mother.
    #[inline]
    pub fn is_infant(&self) -> bool {
        self.age_days < 2.0 * 365.0
    }

    /// A well-fed adult has more interest in seeking a partner.
    pub fn reproductive_drive(&self) -> f32 {
        let age_limit = match self.sex {
            HumanSex::Female => 45.0 * 365.0,
            HumanSex::Male => 70.0 * 365.0,
        };
        if !self.alive || !self.is_adult() || self.age_days >= age_limit || self.pregnant_days.is_some() {
            return 0.0;
        }
        let reserve = ((self.tissue_ratio() - 0.82) / 0.18).clamp(0.0, 1.0) as f32;
        reserve * self.health_0_1 * self.intero.surplus_margin
    }

    pub fn nominal_kg(&self) -> (f64, f64) {
        nominal_body_kg(self.traits.stature, self.age_days)
    }

    /// Size of this body relative to a nominal adult (scales metabolism and surface area).
    pub fn size_factor(&self) -> f64 {
        ((self.tissue_kg + self.water_kg) / 68.0).max(0.05)
    }

    pub fn heat_capacity_j_k(&self, table: &MaterialTable) -> f64 {
        (self.tissue_kg + self.fetus_kg + self.gut_kg()) * tissue_specific_heat(table) + self.water_kg * chem::WATER_SPECIFIC_HEAT
    }

    pub fn total_kg(&self) -> f64 {
        self.tissue_kg + self.fetus_kg + self.water_kg + self.gut_kg()
    }

    /// Mass of food in the gut (kg).
    pub fn gut_kg(&self) -> f64 {
        self.gut.iter().map(|g| g.1).sum::<f64>() + self.gut_matter.total_kg()
    }

    /// Room left in the gut for more food (kg).
    pub fn gut_room_kg(&self) -> f64 {
        (GUT_CAPACITY_KG * self.size_factor().min(1.2) - self.gut_kg()).max(0.0)
    }

    /// Chemical energy of the food in the gut (J).
    pub fn gut_energy_j(&self, table: &MaterialTable) -> f64 {
        self.gut
            .iter()
            .map(|&(id, kg)| kg * chem::chemical_energy_j_per_kg(&table.get(id).props))
            .sum::<f64>()
            + self.gut_matter.chemical_energy_j()
    }

    /// How fed the body feels: tissue plus the tissue the gut's contents will become, as a
    /// fraction of nominal. A full stomach is felt before the food is absorbed.
    pub fn fed_ratio(&self, table: &MaterialTable) -> f64 {
        let e_t = tissue_energy_j_per_kg(table).max(1.0);
        (self.tissue_kg + ASSIMILATION * self.gut_energy_j(table) / e_t) / self.nominal_kg().0.max(0.1)
    }

    /// Body surface area (m^2), Du Bois-like scaling with mass.
    pub fn surface_area_m2(&self) -> f64 {
        1.8 * self.size_factor().powf(0.67)
    }

    /// Refresh derived values from the stores and synchronize 8-compartment anatomical mirrors.
    pub fn sync(&mut self, table: &MaterialTable) {
        let c = self.heat_capacity_j_k(table);
        self.heat_j = self.heat_j.max(0.0);
        self.body_temp_k = if c > 0.0 { ((self.heat_j / c) as f32).max(2.7) } else { 2.7 };
        let (nt, nw) = self.nominal_kg();
        let e = tissue_energy_j_per_kg(table);
        self.energy_kcal = ((self.tissue_kg - STARVATION_FLOOR * nt).max(0.0) * e / 4184.0) as f32;
        self.water_liters = (self.water_kg - DEHYDRATION_FLOOR * nw).max(0.0) as f32;
        self.anatomy.torso_organs.sync_to_tissue_kg(self.tissue_kg, nt);
        self.anatomy.torso_organs.temp_k = self.body_temp_k;
        let legacy_gut_kg: f64 = self.gut.iter().map(|g| g.1).sum();
        self.anatomy.sync_gut_contents(&self.gut_matter, legacy_gut_kg);
    }

    /// Refresh legacy scalar projections (`health_0_1`, `injury_0_1`, `illness_load_0_1`) strictly
    /// from the 8-compartment [`HumanAnatomy`].
    #[inline]
    pub fn sync_anatomy_scalars(&mut self) {
        self.health_0_1 = self.anatomy.torso_organs.organ_function_0_1;
        self.injury_0_1 = self.anatomy.nociceptive_pain_0_1();
        self.illness_load_0_1 = self.anatomy.circulatory_immune.total_illness_load();
    }

    /// Fraction of nominal tissue present (1.0 = well fed lean body).
    pub fn tissue_ratio(&self) -> f64 {
        self.tissue_kg / self.nominal_kg().0.max(0.1)
    }

    /// Core temperature or body water outside the band where the body copes on its own: its
    /// physics then needs finer steps.
    pub fn body_in_trouble(&self) -> bool {
        self.body_temp_k < 307.0 || self.body_temp_k > 312.5 || self.water_ratio() < 0.9
    }

    pub fn water_ratio(&self) -> f64 {
        self.water_kg / self.nominal_kg().1.max(0.1)
    }

    pub fn add_to_inventory(&self, inv: &mut Inventory) {
        if !self.alive {
            return;
        }
        for (id, f) in TISSUE {
            inv.add_scaled_elements(&soc_matter::archetype_elem_fracs(id), (self.tissue_kg + self.fetus_kg) * f);
        }
        for &(id, kg) in &self.gut {
            inv.add_scaled_elements(&soc_matter::archetype_elem_fracs(id), kg);
        }
        self.gut_matter.add_to_inventory(inv);
        inv.add_scaled_elements(&soc_matter::FRACS_WATER, self.water_kg);
    }

    pub fn chemical_energy_j(&self, table: &MaterialTable) -> f64 {
        if !self.alive {
            return 0.0;
        }
        (self.tissue_kg + self.fetus_kg) * tissue_energy_j_per_kg(table) + self.gut_energy_j(table)
    }

    pub fn stored_energy_j(&self, table: &MaterialTable) -> f64 {
        if !self.alive {
            return 0.0;
        }
        self.heat_j + self.chemical_energy_j(table)
    }

    pub fn is_valid(&self) -> bool {
        self.pos.is_valid()
            && self.age_days.is_finite()
            && self.age_days >= 0.0
            && [self.tissue_kg, self.water_kg, self.heat_j, self.fetus_kg]
                .iter()
                .all(|v| v.is_finite() && *v >= 0.0)
            && self.gut.iter().all(|g| g.1.is_finite() && g.1 >= 0.0)
            && self.body_temp_k.is_finite()
            && self.body_temp_k >= 2.7
            && self.health_0_1.is_finite()
            && self.injury_0_1.is_finite()
            && self.fatigue_0_1.is_finite()
            && self.illness_load_0_1.is_finite()
            && self.anatomy.is_valid()
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u64(self.id.raw());
        hasher.write_f64(self.pos.x_m);
        hasher.write_f64(self.pos.y_m);
        hasher.write_i8(self.pos.layer);
        hasher.write_u8(self.sex as u8);
        hasher.write_f64(self.age_days);
        hasher.write_f64(self.paced_to_s);
        hasher.write_u8(u8::from(self.alive));
        hasher.write_u8(self.death_cause.map_or(255, |c| c as u8));
        hasher.write_u64(self.death_tick.unwrap_or(u64::MAX));
        hasher.write_u64(self.parent_a.map_or(0, AgentId::raw));
        hasher.write_u64(self.parent_b.map_or(0, AgentId::raw));
        hasher.write_u16(self.generation);
        hasher.write_u16(self.band_id);
        self.traits.hash_into(hasher);
        hasher.write_f64(self.tissue_kg);
        hasher.write_f64(self.water_kg);
        hasher.write_f64(self.heat_j);
        hasher.write_f64(self.fetus_kg);
        hasher.write_u32(self.gut.len() as u32);
        for &(id, kg) in &self.gut {
            hasher.write_u16(id);
            hasher.write_f64(kg);
        }
        self.gut_matter.hash_into(hasher);
        hasher.write_f32(self.health_0_1);
        hasher.write_f32(self.injury_0_1);
        hasher.write_f32(self.fatigue_0_1);
        hasher.write_f32(self.illness_load_0_1);
        self.anatomy.hash_into(hasher);
        hasher.write_f32(self.pregnant_days.unwrap_or(-1.0));
        hasher.write_u64(self.partner_id.map_or(0, AgentId::raw));
        hasher.write_u64(self.guardian.map_or(0, AgentId::raw));
        hasher.write_u64(self.bond.map_or(0, AgentId::raw));
        self.intero.hash_into(hasher);
        self.mind.hash_into(hasher);
        hasher.write_u64(self.rng.state());
    }
}
