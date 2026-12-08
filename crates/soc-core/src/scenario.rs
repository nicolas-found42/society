use crate::CanonicalHasher;
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const CURRENT_SCENARIO_SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Error)]
pub enum ScenarioError {
    #[error("unsupported scenario schema version {0} (expected {CURRENT_SCENARIO_SCHEMA_VERSION})")]
    UnsupportedVersion(u32),
    #[error("invalid scenario parameter: {0}")]
    InvalidParameter(String),
    #[error("failed to parse scenario TOML: {0}")]
    Parse(#[from] toml::de::Error),
}

/// Master seed choice. Scenario files write either an integer (`seed = 42`) or `seed = "random"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SeedSpec {
    Fixed(u64),
    #[default]
    Random,
}

impl Serialize for SeedSpec {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if s.is_human_readable() {
            match self {
                Self::Fixed(v) if i64::try_from(*v).is_ok() => s.serialize_u64(*v),
                Self::Fixed(v) => s.serialize_str(&v.to_string()),
                Self::Random => s.serialize_str("random"),
            }
        } else {
            self.fixed().serialize(s)
        }
    }
}

impl<'de> Deserialize<'de> for SeedSpec {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Text {
            Int(u64),
            Word(String),
        }
        if d.is_human_readable() {
            match Text::deserialize(d)? {
                Text::Int(v) => Ok(Self::Fixed(v)),
                Text::Word(w) if w.eq_ignore_ascii_case("random") => Ok(Self::Random),
                Text::Word(w) if w.parse::<u64>().is_ok() => Ok(Self::Fixed(w.parse().unwrap_or_default())),
                Text::Word(_) => Err(serde::de::Error::custom("seed must be an integer or \"random\"")),
            }
        } else {
            Ok(Option::<u64>::deserialize(d)?.map_or(Self::Random, Self::Fixed))
        }
    }
}

impl std::fmt::Display for SeedSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Fixed(v) => write!(f, "{v}"),
            Self::Random => f.write_str("random"),
        }
    }
}

impl SeedSpec {
    pub fn resolve(self) -> u64 {
        match self {
            Self::Fixed(v) => v,
            Self::Random => {
                use std::hash::{BuildHasher, Hasher};
                let mut h = std::collections::hash_map::RandomState::new().build_hasher();
                h.write_u64(0x5EED_50C1_E771);
                h.finish()
            }
        }
    }

    pub fn fixed(self) -> Option<u64> {
        match self {
            Self::Fixed(v) => Some(v),
            Self::Random => None,
        }
    }
}

impl From<u64> for SeedSpec {
    fn from(v: u64) -> Self {
        Self::Fixed(v)
    }
}

/// Canonical strictly zero-intervention observer vs. explicitly watermarked Physics Sandbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunMode {
    #[default]
    CanonicalObserver,
    PhysicsSandbox,
}

impl RunMode {
    pub const fn is_sandbox(self) -> bool {
        matches!(self, Self::PhysicsSandbox)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClimatePreset {
    Mild,
    CoolTemperate,
    WarmSavanna,
    HarshWinter,
    AridSteppe,
}

impl ClimatePreset {
    pub const ALL: [ClimatePreset; 5] = [
        Self::Mild,
        Self::CoolTemperate,
        Self::WarmSavanna,
        Self::HarshWinter,
        Self::AridSteppe,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Mild => "Mild Temperate",
            Self::CoolTemperate => "Cool Temperate",
            Self::WarmSavanna => "Warm Savanna",
            Self::HarshWinter => "Harsh Winter",
            Self::AridSteppe => "Arid Steppe",
        }
    }

    /// Returns (latitude_deg, mean_temp_k, seasonal_amp_k, base_humidity, rainfall_scale).
    pub const fn climate_params(self) -> (f64, f32, f32, f32, f32) {
        match self {
            Self::Mild => (42.0, 287.0, 14.0, 0.58, 1.0),
            Self::CoolTemperate => (54.0, 281.0, 16.0, 0.65, 1.1),
            Self::WarmSavanna => (18.0, 299.0, 6.0, 0.42, 0.75),
            Self::HarshWinter => (61.0, 275.0, 22.0, 0.55, 0.9),
            Self::AridSteppe => (34.0, 293.0, 18.0, 0.25, 0.35),
        }
    }
}

/// Custom physical item specification permitted exclusively in `RunMode::PhysicsSandbox`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SandboxKitItem {
    /// Material/element basis identifier (raw or synthesized in sandbox).
    pub material_id: u16,
    pub mass_kg: f32,
    pub edge_radius_um: f32,
    pub cavity_vol_m3: f32,
    pub temp_k: f32,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub enum StartKit {
    /// Bare hands: no clothing, no food, no shelter, no tools.
    #[default]
    Nothing,
    /// Small physical cache of 5 assemblies with zero leaked knowledge.
    SmallCache,
    /// Custom physical parts kit (only valid in `RunMode::PhysicsSandbox`).
    CustomSandbox { items: Vec<SandboxKitItem> },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum StartKitHuman {
    Nothing,
    SmallCache,
    CustomSandbox { items: Vec<SandboxKitItem> },
}

#[derive(Serialize, Deserialize)]
enum StartKitBinary {
    Nothing,
    SmallCache,
    CustomSandbox(Vec<SandboxKitItem>),
}

impl Serialize for StartKit {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if s.is_human_readable() {
            match self {
                Self::Nothing => StartKitHuman::Nothing.serialize(s),
                Self::SmallCache => StartKitHuman::SmallCache.serialize(s),
                Self::CustomSandbox { items } => StartKitHuman::CustomSandbox { items: items.clone() }.serialize(s),
            }
        } else {
            match self {
                Self::Nothing => StartKitBinary::Nothing.serialize(s),
                Self::SmallCache => StartKitBinary::SmallCache.serialize(s),
                Self::CustomSandbox { items } => StartKitBinary::CustomSandbox(items.clone()).serialize(s),
            }
        }
    }
}

impl<'de> Deserialize<'de> for StartKit {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        if d.is_human_readable() {
            Ok(match StartKitHuman::deserialize(d)? {
                StartKitHuman::Nothing => Self::Nothing,
                StartKitHuman::SmallCache => Self::SmallCache,
                StartKitHuman::CustomSandbox { items } => Self::CustomSandbox { items },
            })
        } else {
            Ok(match StartKitBinary::deserialize(d)? {
                StartKitBinary::Nothing => Self::Nothing,
                StartKitBinary::SmallCache => Self::SmallCache,
                StartKitBinary::CustomSandbox(items) => Self::CustomSandbox { items },
            })
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SexDistribution {
    ExactFemales { females: u16 },
    Binomial { female_prob: f32 },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum SexDistributionHuman {
    ExactFemales { females: u16 },
    Binomial { female_prob: f32 },
}

#[derive(Serialize, Deserialize)]
enum SexDistributionBinary {
    ExactFemales(u16),
    Binomial(f32),
}

impl Serialize for SexDistribution {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if s.is_human_readable() {
            match *self {
                Self::ExactFemales { females } => SexDistributionHuman::ExactFemales { females }.serialize(s),
                Self::Binomial { female_prob } => SexDistributionHuman::Binomial { female_prob }.serialize(s),
            }
        } else {
            match *self {
                Self::ExactFemales { females } => SexDistributionBinary::ExactFemales(females).serialize(s),
                Self::Binomial { female_prob } => SexDistributionBinary::Binomial(female_prob).serialize(s),
            }
        }
    }
}

impl<'de> Deserialize<'de> for SexDistribution {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        if d.is_human_readable() {
            Ok(match SexDistributionHuman::deserialize(d)? {
                SexDistributionHuman::ExactFemales { females } => Self::ExactFemales { females },
                SexDistributionHuman::Binomial { female_prob } => Self::Binomial { female_prob },
            })
        } else {
            Ok(match SexDistributionBinary::deserialize(d)? {
                SexDistributionBinary::ExactFemales(females) => Self::ExactFemales { females },
                SexDistributionBinary::Binomial(female_prob) => Self::Binomial { female_prob },
            })
        }
    }
}

impl Default for SexDistribution {
    fn default() -> Self {
        Self::Binomial { female_prob: 0.5 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum AgeProfile {
    /// Young adults (18–26 years).
    #[default]
    YoungAdults,
    /// Multi-generational families (infants, juveniles, adults, elders).
    MixedFamilies,
    /// Uniform random age within `[min_years, max_years]`.
    CustomRange { min_years: f32, max_years: f32 },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum AgeProfileHuman {
    YoungAdults,
    MixedFamilies,
    CustomRange { min_years: f32, max_years: f32 },
}

#[derive(Serialize, Deserialize)]
enum AgeProfileBinary {
    YoungAdults,
    MixedFamilies,
    CustomRange(f32, f32),
}

impl Serialize for AgeProfile {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if s.is_human_readable() {
            match *self {
                Self::YoungAdults => AgeProfileHuman::YoungAdults.serialize(s),
                Self::MixedFamilies => AgeProfileHuman::MixedFamilies.serialize(s),
                Self::CustomRange { min_years, max_years } => {
                    AgeProfileHuman::CustomRange { min_years, max_years }.serialize(s)
                }
            }
        } else {
            match *self {
                Self::YoungAdults => AgeProfileBinary::YoungAdults.serialize(s),
                Self::MixedFamilies => AgeProfileBinary::MixedFamilies.serialize(s),
                Self::CustomRange { min_years, max_years } => {
                    AgeProfileBinary::CustomRange(min_years, max_years).serialize(s)
                }
            }
        }
    }
}

impl<'de> Deserialize<'de> for AgeProfile {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        if d.is_human_readable() {
            Ok(match AgeProfileHuman::deserialize(d)? {
                AgeProfileHuman::YoungAdults => Self::YoungAdults,
                AgeProfileHuman::MixedFamilies => Self::MixedFamilies,
                AgeProfileHuman::CustomRange { min_years, max_years } => {
                    Self::CustomRange { min_years, max_years }
                }
            })
        } else {
            Ok(match AgeProfileBinary::deserialize(d)? {
                AgeProfileBinary::YoungAdults => Self::YoungAdults,
                AgeProfileBinary::MixedFamilies => Self::MixedFamilies,
                AgeProfileBinary::CustomRange(min_years, max_years) => {
                    Self::CustomRange { min_years, max_years }
                }
            })
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum DropZoneSpec {
    #[default]
    AutoHabitableValley,
    /// Normalized region coordinate in `[0.0, 1.0] x [0.0, 1.0]`.
    NormalizedCoord { x: f32, y: f32 },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum DropZoneSpecHuman {
    AutoHabitableValley,
    NormalizedCoord { x: f32, y: f32 },
}

#[derive(Serialize, Deserialize)]
enum DropZoneSpecBinary {
    AutoHabitableValley,
    NormalizedCoord(f32, f32),
}

impl Serialize for DropZoneSpec {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if s.is_human_readable() {
            match *self {
                Self::AutoHabitableValley => DropZoneSpecHuman::AutoHabitableValley.serialize(s),
                Self::NormalizedCoord { x, y } => DropZoneSpecHuman::NormalizedCoord { x, y }.serialize(s),
            }
        } else {
            match *self {
                Self::AutoHabitableValley => DropZoneSpecBinary::AutoHabitableValley.serialize(s),
                Self::NormalizedCoord { x, y } => DropZoneSpecBinary::NormalizedCoord(x, y).serialize(s),
            }
        }
    }
}

impl<'de> Deserialize<'de> for DropZoneSpec {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        if d.is_human_readable() {
            Ok(match DropZoneSpecHuman::deserialize(d)? {
                DropZoneSpecHuman::AutoHabitableValley => Self::AutoHabitableValley,
                DropZoneSpecHuman::NormalizedCoord { x, y } => Self::NormalizedCoord { x, y },
            })
        } else {
            Ok(match DropZoneSpecBinary::deserialize(d)? {
                DropZoneSpecBinary::AutoHabitableValley => Self::AutoHabitableValley,
                DropZoneSpecBinary::NormalizedCoord(x, y) => Self::NormalizedCoord { x, y },
            })
        }
    }
}

/// One founding human band configured on the World Setup Screen or in TOML.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FoundingBandConfig {
    pub name: String,
    pub count: u16,
    #[serde(default)]
    pub sex_distribution: SexDistribution,
    #[serde(default)]
    pub age_profile: AgeProfile,
    #[serde(default = "default_one_f32")]
    pub trait_variance_scale: f32,
    #[serde(default)]
    pub start_kit: StartKit,
    #[serde(default)]
    pub drop_zone: DropZoneSpec,
}

const fn default_one_f32() -> f32 {
    1.0
}

impl Default for FoundingBandConfig {
    fn default() -> Self {
        Self {
            name: "Band 1".to_string(),
            count: 12,
            sex_distribution: SexDistribution::ExactFemales { females: 6 },
            age_profile: AgeProfile::YoungAdults,
            trait_variance_scale: 1.0,
            start_kit: StartKit::Nothing,
            drop_zone: DropZoneSpec::AutoHabitableValley,
        }
    }
}

impl FoundingBandConfig {
    pub fn hash_into(&self, hash: &mut CanonicalHasher) {
        hash.write_u32(self.name.len() as u32);
        for b in self.name.as_bytes() {
            hash.write_u8(*b);
        }
        hash.write_u16(self.count);
        match self.sex_distribution {
            SexDistribution::ExactFemales { females } => {
                hash.write_u8(0);
                hash.write_u16(females);
            }
            SexDistribution::Binomial { female_prob } => {
                hash.write_u8(1);
                hash.write_f32(female_prob);
            }
        }
        match self.age_profile {
            AgeProfile::YoungAdults => hash.write_u8(0),
            AgeProfile::MixedFamilies => hash.write_u8(1),
            AgeProfile::CustomRange { min_years, max_years } => {
                hash.write_u8(2);
                hash.write_f32(min_years);
                hash.write_f32(max_years);
            }
        }
        hash.write_f32(self.trait_variance_scale);
        match &self.start_kit {
            StartKit::Nothing => hash.write_u8(0),
            StartKit::SmallCache => hash.write_u8(1),
            StartKit::CustomSandbox { items } => {
                hash.write_u8(2);
                hash.write_u32(items.len() as u32);
                for it in items {
                    hash.write_u16(it.material_id);
                    hash.write_f32(it.mass_kg);
                    hash.write_f32(it.edge_radius_um);
                    hash.write_f32(it.cavity_vol_m3);
                    hash.write_f32(it.temp_k);
                }
            }
        }
        match self.drop_zone {
            DropZoneSpec::AutoHabitableValley => hash.write_u8(0),
            DropZoneSpec::NormalizedCoord { x, y } => {
                hash.write_u8(1);
                hash.write_f32(x);
                hash.write_f32(y);
            }
        }
    }
}

/// Planetary physics and atmospheric composition dials.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanetPhysicsConfig {
    pub gravity_m_s2: f32,
    pub day_length_s: f64,
    pub year_days: u16,
    pub axial_tilt_deg: f32,
    pub solar_constant_w_m2: f32,
    pub surface_pressure_pa: f32,
    pub o2_mass_fraction: f32,
    pub co2_mass_fraction: f32,
    pub tectonic_activity: f32,
    pub mineral_richness: f32,
}

impl Default for PlanetPhysicsConfig {
    fn default() -> Self {
        Self {
            gravity_m_s2: 9.80665,
            day_length_s: 86_400.0,
            year_days: 365,
            axial_tilt_deg: 23.44,
            solar_constant_w_m2: 1361.0,
            surface_pressure_pa: 101_325.0,
            o2_mass_fraction: 0.2314,
            co2_mass_fraction: 0.0006,
            tectonic_activity: 1.0,
            mineral_richness: 1.0,
        }
    }
}

impl PlanetPhysicsConfig {
    pub fn hash_into(&self, hash: &mut CanonicalHasher) {
        hash.write_f32(self.gravity_m_s2);
        hash.write_f64(self.day_length_s);
        hash.write_u16(self.year_days);
        hash.write_f32(self.axial_tilt_deg);
        hash.write_f32(self.solar_constant_w_m2);
        hash.write_f32(self.surface_pressure_pa);
        hash.write_f32(self.o2_mass_fraction);
        hash.write_f32(self.co2_mass_fraction);
        hash.write_f32(self.tectonic_activity);
        hash.write_f32(self.mineral_richness);
    }
}

/// Ecological biomass, predator, pathogen, and genetic pressure dials.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EcologyDialConfig {
    pub flora_biomass_richness: f32,
    pub predator_density: f32,
    pub pathogen_diversity: f32,
    pub pathogen_virulence: f32,
    pub inbreeding_harm: bool,
}

impl Default for EcologyDialConfig {
    fn default() -> Self {
        Self {
            flora_biomass_richness: 1.0,
            predator_density: 1.0,
            pathogen_diversity: 1.0,
            pathogen_virulence: 1.0,
            inbreeding_harm: true,
        }
    }
}

impl EcologyDialConfig {
    pub fn hash_into(&self, hash: &mut CanonicalHasher) {
        hash.write_f32(self.flora_biomass_richness);
        hash.write_f32(self.predator_density);
        hash.write_f32(self.pathogen_diversity);
        hash.write_f32(self.pathogen_virulence);
        hash.write_u8(u8::from(self.inbreeding_harm));
    }
}

/// Optional long-horizon geophysical and biological hazard dials.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HazardConfig {
    pub volcanic_ash_events: bool,
    pub climate_drift_enabled: bool,
    pub novel_pathogen_mutation_rate: f32,
}

impl Default for HazardConfig {
    fn default() -> Self {
        Self {
            volcanic_ash_events: false,
            climate_drift_enabled: false,
            novel_pathogen_mutation_rate: 1.0,
        }
    }
}

impl HazardConfig {
    pub fn hash_into(&self, hash: &mut CanonicalHasher) {
        hash.write_u8(u8::from(self.volcanic_ash_events));
        hash.write_u8(u8::from(self.climate_drift_enabled));
        hash.write_f32(self.novel_pathogen_mutation_rate);
    }
}

/// Universal physical and cognitive constants — never material- or invention-specific.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimulationConstants {
    pub curiosity_w_max: f32,
    pub curiosity_beta_novel: f32,
    pub hidden_sense_wake_threshold: f32,
    pub decay_rate_scale: f32,
    pub foraging_cost_scale: f32,
    pub airflow_heat_boost: f32,
    pub lexicon_coin_rate: f32,
    pub stall_window_days: u32,
    pub stall_velocity_threshold: f32,
    pub energy_tolerance_rel: f64,
}

impl Default for SimulationConstants {
    fn default() -> Self {
        Self {
            curiosity_w_max: 1.0,
            curiosity_beta_novel: 0.35,
            hidden_sense_wake_threshold: 0.15,
            decay_rate_scale: 1.0,
            foraging_cost_scale: 1.0,
            airflow_heat_boost: 1.0,
            lexicon_coin_rate: 1.0,
            stall_window_days: 180,
            stall_velocity_threshold: 0.002,
            energy_tolerance_rel: 1e-4,
        }
    }
}

/// One-click presets shared by the World Setup Screen and `society-cli`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScenarioPreset {
    DefaultTemperate12,
    SoloSurvivor,
    TwoRivalBands,
    LargeFoundingPop100,
    HarshWinter,
    HighGravityWorld,
    PhysicsSandbox,
}

impl ScenarioPreset {
    pub const ALL: [ScenarioPreset; 7] = [
        Self::DefaultTemperate12,
        Self::SoloSurvivor,
        Self::TwoRivalBands,
        Self::LargeFoundingPop100,
        Self::HarshWinter,
        Self::HighGravityWorld,
        Self::PhysicsSandbox,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::DefaultTemperate12 => "Default Temperate (12)",
            Self::SoloSurvivor => "Solo Survivor (1)",
            Self::TwoRivalBands => "Two Bands (24)",
            Self::LargeFoundingPop100 => "Large Colony (100)",
            Self::HarshWinter => "Harsh Winter (12)",
            Self::HighGravityWorld => "High-G Alien World (16)",
            Self::PhysicsSandbox => "Physics Sandbox",
        }
    }

    pub fn parse_slug(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "default" | "temperate" | "default_12" => Some(Self::DefaultTemperate12),
            "solo" | "solo_survivor" => Some(Self::SoloSurvivor),
            "two_bands" | "rival_bands" => Some(Self::TwoRivalBands),
            "colony_100" | "large_100" | "large" => Some(Self::LargeFoundingPop100),
            "harsh_winter" | "winter" => Some(Self::HarshWinter),
            "high_gravity" | "high_g" => Some(Self::HighGravityWorld),
            "sandbox" | "physics_sandbox" => Some(Self::PhysicsSandbox),
            _ => None,
        }
    }

    pub fn build(self, seed: SeedSpec) -> ScenarioConfig {
        let mut cfg = ScenarioConfig {
            seed,
            ..Default::default()
        };
        match self {
            Self::DefaultTemperate12 => cfg,
            Self::SoloSurvivor => {
                cfg.bands = vec![FoundingBandConfig {
                    name: "Solo".into(),
                    count: 1,
                    sex_distribution: SexDistribution::ExactFemales { females: 1 },
                    age_profile: AgeProfile::YoungAdults,
                    trait_variance_scale: 1.0,
                    start_kit: StartKit::Nothing,
                    drop_zone: DropZoneSpec::AutoHabitableValley,
                }];
                cfg
            }
            Self::TwoRivalBands => {
                cfg.bands = vec![
                    FoundingBandConfig {
                        name: "North Valley".into(),
                        count: 12,
                        sex_distribution: SexDistribution::ExactFemales { females: 6 },
                        age_profile: AgeProfile::MixedFamilies,
                        trait_variance_scale: 1.0,
                        start_kit: StartKit::Nothing,
                        drop_zone: DropZoneSpec::NormalizedCoord { x: 0.35, y: 0.25 },
                    },
                    FoundingBandConfig {
                        name: "South River".into(),
                        count: 12,
                        sex_distribution: SexDistribution::ExactFemales { females: 6 },
                        age_profile: AgeProfile::MixedFamilies,
                        trait_variance_scale: 1.0,
                        start_kit: StartKit::Nothing,
                        drop_zone: DropZoneSpec::NormalizedCoord { x: 0.65, y: 0.75 },
                    },
                ];
                cfg
            }
            Self::LargeFoundingPop100 => {
                cfg.bands = vec![
                    FoundingBandConfig {
                        name: "River Clan".into(),
                        count: 40,
                        sex_distribution: SexDistribution::ExactFemales { females: 20 },
                        age_profile: AgeProfile::MixedFamilies,
                        trait_variance_scale: 1.2,
                        start_kit: StartKit::Nothing,
                        drop_zone: DropZoneSpec::NormalizedCoord { x: 0.45, y: 0.40 },
                    },
                    FoundingBandConfig {
                        name: "Highland Clan".into(),
                        count: 30,
                        sex_distribution: SexDistribution::ExactFemales { females: 15 },
                        age_profile: AgeProfile::MixedFamilies,
                        trait_variance_scale: 1.2,
                        start_kit: StartKit::Nothing,
                        drop_zone: DropZoneSpec::NormalizedCoord { x: 0.25, y: 0.60 },
                    },
                    FoundingBandConfig {
                        name: "Delta Clan".into(),
                        count: 30,
                        sex_distribution: SexDistribution::ExactFemales { females: 15 },
                        age_profile: AgeProfile::MixedFamilies,
                        trait_variance_scale: 1.2,
                        start_kit: StartKit::Nothing,
                        drop_zone: DropZoneSpec::NormalizedCoord { x: 0.72, y: 0.65 },
                    },
                ];
                cfg
            }
            Self::HarshWinter => {
                cfg.climate = ClimatePreset::HarshWinter;
                cfg.start_day_of_year = 140;
                cfg.ecology.predator_density = 1.3;
                cfg.ecology.pathogen_virulence = 1.1;
                cfg.ecology.flora_biomass_richness = 0.85;
                cfg.planet.mineral_richness = 0.9;
                cfg
            }
            Self::HighGravityWorld => {
                cfg.climate = ClimatePreset::CoolTemperate;
                cfg.planet.gravity_m_s2 = 14.5;
                cfg.planet.surface_pressure_pa = 145_000.0;
                cfg.planet.o2_mass_fraction = 0.27;
                cfg.planet.tectonic_activity = 1.8;
                cfg.planet.mineral_richness = 1.6;
                cfg.hazards.volcanic_ash_events = true;
                cfg.bands = vec![FoundingBandConfig {
                    name: "High-G Pioneers".into(),
                    count: 16,
                    sex_distribution: SexDistribution::ExactFemales { females: 8 },
                    age_profile: AgeProfile::YoungAdults,
                    trait_variance_scale: 1.35,
                    start_kit: StartKit::Nothing,
                    drop_zone: DropZoneSpec::AutoHabitableValley,
                }];
                cfg
            }
            Self::PhysicsSandbox => {
                cfg.run_mode = RunMode::PhysicsSandbox;
                cfg.bands = vec![FoundingBandConfig {
                    name: "Testbench".into(),
                    count: 4,
                    sex_distribution: SexDistribution::ExactFemales { females: 2 },
                    age_profile: AgeProfile::YoungAdults,
                    trait_variance_scale: 0.5,
                    start_kit: StartKit::SmallCache,
                    drop_zone: DropZoneSpec::AutoHabitableValley,
                }];
                cfg
            }
        }
    }
}

/// Complete v2 Scenario configuration mirrored 1:1 across World Setup Screen, TOML, and CLI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScenarioConfig {
    pub schema_version: u32,
    #[serde(default)]
    pub seed: SeedSpec,
    #[serde(default)]
    pub run_mode: RunMode,
    pub climate: ClimatePreset,
    /// Temperature offset applied on top of `climate` (K).
    #[serde(default)]
    pub custom_temp_offset_k: f32,
    /// Moisture multiplier applied on top of `climate`.
    #[serde(default = "default_one_f32")]
    pub custom_moisture_scale: f32,
    /// Day of year at drop (`0..planet.year_days`). Default 110 (late spring).
    pub start_day_of_year: u16,
    /// Fine-detail grid side length in patches (fixed before run).
    pub fine_grid_size: u16,
    /// Patch size in meters (default 16.0 m).
    pub patch_size_m: f64,
    /// One or more founding bands (`1..N` bands; UI exposes `1..=500` total, TOML supports higher).
    #[serde(default = "default_bands")]
    pub bands: Vec<FoundingBandConfig>,
    /// Planetary & atmospheric physics dials.
    #[serde(default)]
    pub planet: PlanetPhysicsConfig,
    /// Ecology & pathogen dials.
    #[serde(default)]
    pub ecology: EcologyDialConfig,
    /// Long-horizon geophysical & climate hazard dials.
    #[serde(default)]
    pub hazards: HazardConfig,
    /// Universal physical and cognitive constants.
    #[serde(default)]
    pub constants: SimulationConstants,
}

fn default_bands() -> Vec<FoundingBandConfig> {
    vec![FoundingBandConfig::default()]
}

impl Default for ScenarioConfig {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCENARIO_SCHEMA_VERSION,
            seed: SeedSpec::Random,
            run_mode: RunMode::CanonicalObserver,
            climate: ClimatePreset::Mild,
            custom_temp_offset_k: 0.0,
            custom_moisture_scale: 1.0,
            start_day_of_year: 110,
            fine_grid_size: 64,
            patch_size_m: 16.0,
            bands: default_bands(),
            planet: PlanetPhysicsConfig::default(),
            ecology: EcologyDialConfig::default(),
            hazards: HazardConfig::default(),
            constants: SimulationConstants::default(),
        }
    }
}

impl ScenarioConfig {
    pub fn total_founders(&self) -> u32 {
        self.bands.iter().map(|b| u32::from(b.count)).sum()
    }

    pub fn hash_into(&self, hash: &mut CanonicalHasher) {
        hash.write_u32(self.schema_version);
        match self.seed {
            SeedSpec::Fixed(seed) => {
                hash.write_u8(1);
                hash.write_u64(seed);
            }
            SeedSpec::Random => hash.write_u8(0),
        }
        hash.write_u8(self.run_mode as u8);
        hash.write_u8(self.climate as u8);
        hash.write_f32(self.custom_temp_offset_k);
        hash.write_f32(self.custom_moisture_scale);
        hash.write_u16(self.start_day_of_year);
        hash.write_u16(self.fine_grid_size);
        hash.write_f64(self.patch_size_m);
        hash.write_u32(self.bands.len() as u32);
        for band in &self.bands {
            band.hash_into(hash);
        }
        self.planet.hash_into(hash);
        self.ecology.hash_into(hash);
        self.hazards.hash_into(hash);

        let c = self.constants;
        hash.write_f32(c.curiosity_w_max);
        hash.write_f32(c.curiosity_beta_novel);
        hash.write_f32(c.hidden_sense_wake_threshold);
        hash.write_f32(c.decay_rate_scale);
        hash.write_f32(c.foraging_cost_scale);
        hash.write_f32(c.airflow_heat_boost);
        hash.write_f32(c.lexicon_coin_rate);
        hash.write_u32(c.stall_window_days);
        hash.write_f32(c.stall_velocity_threshold);
        hash.write_f64(c.energy_tolerance_rel);
    }

    /// Parse a v2 scenario TOML. Explicitly reports `UnsupportedVersion` if `schema_version != 2`
    /// even when v1 fields differ from v2.
    pub fn from_toml(src: &str) -> Result<Self, ScenarioError> {
        #[derive(Deserialize)]
        struct VersionPeek {
            schema_version: u32,
        }
        if let Ok(peek) = toml::from_str::<VersionPeek>(src)
            && peek.schema_version != CURRENT_SCENARIO_SCHEMA_VERSION
        {
            return Err(ScenarioError::UnsupportedVersion(peek.schema_version));
        }
        let cfg: Self = toml::from_str(src)?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn to_toml_string(&self) -> Result<String, toml::ser::Error> {
        toml::to_string_pretty(self)
    }

    pub fn resolve_seed(&mut self) -> u64 {
        let v = self.seed.resolve();
        self.seed = SeedSpec::Fixed(v);
        v
    }

    pub fn seed_value(&self) -> u64 {
        self.seed.fixed().expect("scenario seed must be resolved before use")
    }

    pub fn validate(&self) -> Result<(), ScenarioError> {
        if self.schema_version != CURRENT_SCENARIO_SCHEMA_VERSION {
            return Err(ScenarioError::UnsupportedVersion(self.schema_version));
        }
        if !(30..=2000).contains(&self.planet.year_days) {
            return Err(ScenarioError::InvalidParameter(
                "planet.year_days must be in 30..=2000".into(),
            ));
        }
        if self.start_day_of_year >= self.planet.year_days {
            return Err(ScenarioError::InvalidParameter(format!(
                "start_day_of_year must be in 0..{}",
                self.planet.year_days
            )));
        }
        if !self.custom_temp_offset_k.is_finite() || !(-40.0..=40.0).contains(&self.custom_temp_offset_k) {
            return Err(ScenarioError::InvalidParameter(
                "custom_temp_offset_k must be in -40.0..=40.0".into(),
            ));
        }
        if !self.custom_moisture_scale.is_finite() || !(0.1..=3.0).contains(&self.custom_moisture_scale) {
            return Err(ScenarioError::InvalidParameter(
                "custom_moisture_scale must be in 0.1..=3.0".into(),
            ));
        }
        if self.bands.is_empty() {
            return Err(ScenarioError::InvalidParameter(
                "scenario must define at least one founding band".into(),
            ));
        }
        let total = self.total_founders();
        if total == 0 {
            return Err(ScenarioError::InvalidParameter(
                "total founding population must be at least 1".into(),
            ));
        }
        for (idx, b) in self.bands.iter().enumerate() {
            if b.count == 0 {
                return Err(ScenarioError::InvalidParameter(format!(
                    "band[{idx}] '{}' count must be >= 1",
                    b.name
                )));
            }
            match b.sex_distribution {
                SexDistribution::ExactFemales { females } if females > b.count => {
                    return Err(ScenarioError::InvalidParameter(format!(
                        "band[{idx}] females ({females}) exceeds count ({})",
                        b.count
                    )));
                }
                SexDistribution::Binomial { female_prob }
                    if !female_prob.is_finite() || !(0.0..=1.0).contains(&female_prob) =>
                {
                    return Err(ScenarioError::InvalidParameter(format!(
                        "band[{idx}] female_prob must be in 0.0..=1.0"
                    )));
                }
                _ => {}
            }
            if let AgeProfile::CustomRange { min_years, max_years } = b.age_profile
                && (!min_years.is_finite()
                    || !max_years.is_finite()
                    || min_years < 0.0
                    || max_years > 110.0
                    || min_years > max_years)
            {
                return Err(ScenarioError::InvalidParameter(format!(
                    "band[{idx}] invalid custom age range [{min_years}, {max_years}]"
                )));
            }
            if !b.trait_variance_scale.is_finite() || !(0.0..=3.0).contains(&b.trait_variance_scale) {
                return Err(ScenarioError::InvalidParameter(format!(
                    "band[{idx}] trait_variance_scale must be in 0.0..=3.0"
                )));
            }
            if let DropZoneSpec::NormalizedCoord { x, y } = b.drop_zone
                && (!x.is_finite() || !y.is_finite() || !(0.0..=1.0).contains(&x) || !(0.0..=1.0).contains(&y))
            {
                return Err(ScenarioError::InvalidParameter(format!(
                    "band[{idx}] drop_zone coordinates must be in 0.0..=1.0"
                )));
            }
            if let StartKit::CustomSandbox { items } = &b.start_kit {
                if !self.run_mode.is_sandbox() {
                    return Err(ScenarioError::InvalidParameter(
                        "StartKit::CustomSandbox is only permitted when run_mode = \"physics_sandbox\"".into(),
                    ));
                }
                for it in items {
                    if !it.mass_kg.is_finite()
                        || it.mass_kg <= 0.0
                        || !it.edge_radius_um.is_finite()
                        || it.edge_radius_um <= 0.0
                        || !it.cavity_vol_m3.is_finite()
                        || it.cavity_vol_m3 < 0.0
                        || !it.temp_k.is_finite()
                        || !(10.0..=6000.0).contains(&it.temp_k)
                    {
                        return Err(ScenarioError::InvalidParameter(
                            "invalid sandbox kit item parameters".into(),
                        ));
                    }
                }
            }
        }

        let p = self.planet;
        if !(1.0..=30.0).contains(&p.gravity_m_s2)
            || !(3_600.0..=864_000.0).contains(&p.day_length_s)
            || !(0.0..=65.0).contains(&p.axial_tilt_deg)
            || !(200.0..=5_000.0).contains(&p.solar_constant_w_m2)
            || !(10_000.0..=500_000.0).contains(&p.surface_pressure_pa)
            || !(0.05..=0.45).contains(&p.o2_mass_fraction)
            || !(0.0001..=0.15).contains(&p.co2_mass_fraction)
            || (p.o2_mass_fraction + p.co2_mass_fraction) >= 0.95
            || !(0.0..=3.0).contains(&p.tectonic_activity)
            || !(0.1..=5.0).contains(&p.mineral_richness)
        {
            return Err(ScenarioError::InvalidParameter(
                "planet physics dials out of physical bounds".into(),
            ));
        }

        let e = self.ecology;
        if !(0.1..=5.0).contains(&e.flora_biomass_richness)
            || !(0.0..=5.0).contains(&e.predator_density)
            || !(0.0..=5.0).contains(&e.pathogen_diversity)
            || !(0.0..=5.0).contains(&e.pathogen_virulence)
        {
            return Err(ScenarioError::InvalidParameter(
                "ecology dials out of physical bounds".into(),
            ));
        }

        if !self.hazards.novel_pathogen_mutation_rate.is_finite()
            || !(0.0..=5.0).contains(&self.hazards.novel_pathogen_mutation_rate)
        {
            return Err(ScenarioError::InvalidParameter(
                "hazards.novel_pathogen_mutation_rate must be in 0.0..=5.0".into(),
            ));
        }

        if !(16..=256).contains(&self.fine_grid_size) {
            return Err(ScenarioError::InvalidParameter(
                "fine_grid_size must be in 16..=256".into(),
            ));
        }
        if !(2.0..=100.0).contains(&self.patch_size_m) {
            return Err(ScenarioError::InvalidParameter(
                "patch_size_m must be in 2.0..=100.0".into(),
            ));
        }
        if !self.constants.curiosity_w_max.is_finite()
            || self.constants.curiosity_w_max < 0.0
            || !self.constants.decay_rate_scale.is_finite()
            || self.constants.decay_rate_scale <= 0.0
            || !self.constants.foraging_cost_scale.is_finite()
            || self.constants.foraging_cost_scale <= 0.0
            || !self.constants.airflow_heat_boost.is_finite()
            || self.constants.airflow_heat_boost < 0.0
            || !self.constants.energy_tolerance_rel.is_finite()
            || self.constants.energy_tolerance_rel < 0.0
            || self.constants.stall_window_days == 0
        {
            return Err(ScenarioError::InvalidParameter(
                "simulation constants out of valid bounds".into(),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_v1_schema_explicitly() {
        let v1_toml = r#"
            schema_version = 1
            seed = 7
            climate = "mild"
            start_day_of_year = 110
            start_kit = "nothing"
            starting_females = 6
            fine_grid_size = 64
            patch_size_m = 16.0
            [harshness]
            predator_density = 1.0
            disease_strength = 1.0
            resource_richness = 1.0
            inbreeding_harm = true
        "#;
        let err = ScenarioConfig::from_toml(v1_toml).unwrap_err();
        assert!(matches!(err, ScenarioError::UnsupportedVersion(1)), "{err}");
    }

    #[test]
    fn rejects_unknown_fields_and_invalid_bounds() {
        let bad_toml = r#"
            schema_version = 2
            seed = 7
            climate = "mild"
            start_day_of_year = 110
            fine_grid_size = 64
            patch_size_m = 16.0
            unknown_extra_field = true
        "#;
        assert!(ScenarioConfig::from_toml(bad_toml).is_err());

        let mut cfg = ScenarioConfig::default();
        cfg.bands[0].sex_distribution = SexDistribution::ExactFemales { females: 13 };
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn supports_solo_to_over_500_multi_band_and_toml_roundtrip() {
        for preset in ScenarioPreset::ALL {
            let mut cfg = preset.build(SeedSpec::Fixed(42));
            assert!(cfg.validate().is_ok(), "preset {:?} invalid", preset);
            let txt = cfg.to_toml_string().unwrap();
            let parsed = ScenarioConfig::from_toml(&txt).unwrap();
            assert_eq!(parsed, cfg);
            cfg.resolve_seed();
            assert_eq!(cfg.seed_value(), 42);
        }

        // Custom TOML supports > 500 founders (e.g. 600 across 2 bands)
        let huge = ScenarioConfig {
            bands: vec![
                FoundingBandConfig {
                    name: "Alpha".into(),
                    count: 350,
                    sex_distribution: SexDistribution::Binomial { female_prob: 0.5 },
                    ..Default::default()
                },
                FoundingBandConfig {
                    name: "Beta".into(),
                    count: 250,
                    sex_distribution: SexDistribution::ExactFemales { females: 125 },
                    drop_zone: DropZoneSpec::NormalizedCoord { x: 0.75, y: 0.25 },
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert_eq!(huge.total_founders(), 600);
        let txt = huge.to_toml_string().unwrap();
        assert_eq!(ScenarioConfig::from_toml(&txt).unwrap(), huge);
    }

    #[test]
    fn custom_sandbox_kit_requires_sandbox_mode() {
        let mut cfg = ScenarioConfig::default();
        cfg.bands[0].start_kit = StartKit::CustomSandbox {
            items: vec![SandboxKitItem {
                material_id: 1,
                mass_kg: 1.0,
                edge_radius_um: 500.0,
                cavity_vol_m3: 0.0,
                temp_k: 293.0,
            }],
        };
        assert!(cfg.validate().is_err());
        cfg.run_mode = RunMode::PhysicsSandbox;
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn seed_defaults_to_random_and_roundtrips_max_u64() {
        assert_eq!(ScenarioConfig::default().seed, SeedSpec::Random);
        let big = ScenarioConfig {
            seed: SeedSpec::Fixed(u64::MAX),
            ..Default::default()
        };
        let text = big.to_toml_string().unwrap();
        assert_eq!(ScenarioConfig::from_toml(&text).unwrap().seed, SeedSpec::Fixed(u64::MAX));
    }
}
