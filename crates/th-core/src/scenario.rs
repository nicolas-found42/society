use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const CURRENT_SCENARIO_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Error)]
pub enum ScenarioError {
    #[error("unsupported scenario schema version {0} (expected {CURRENT_SCENARIO_SCHEMA_VERSION})")]
    UnsupportedVersion(u32),
    #[error("invalid scenario parameter: {0}")]
    InvalidParameter(String),
    #[error("failed to parse scenario TOML: {0}")]
    Parse(#[from] toml::de::Error),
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartKit {
    /// Bare hands: no clothing, no food, no shelter, no tools.
    Nothing,
    /// Small physical cache of 5 assemblies with zero leaked knowledge.
    SmallCache,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarshnessConfig {
    pub predator_density: f32,
    pub disease_strength: f32,
    pub resource_richness: f32,
    pub inbreeding_harm: bool,
}

impl Default for HarshnessConfig {
    fn default() -> Self {
        Self {
            predator_density: 1.0,
            disease_strength: 1.0,
            resource_richness: 1.0,
            inbreeding_harm: true,
        }
    }
}

/// Universal physical and cognitive constants — never material- or invention-specific (PRD 2.3).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimulationConstants {
    /// Maximum curiosity weight when survival surplus == 1.0.
    pub curiosity_w_max: f32,
    /// Novelty bonus for rules with < 3 samples.
    pub curiosity_beta_novel: f32,
    /// Threshold for waking a hidden sense channel on physical exposure.
    pub hidden_sense_wake_threshold: f32,
    /// Universal decay/spoilage rate multiplier.
    pub decay_rate_scale: f32,
    /// Universal foraging energy cost multiplier.
    pub foraging_cost_scale: f32,
    /// Universal airflow-to-combustion temperature boost factor.
    pub airflow_heat_boost: f32,
    /// Universal lexicon coinage rate multiplier.
    pub lexicon_coin_rate: f32,
    /// Stall window in simulated days (OQ-12).
    pub stall_window_days: u32,
    /// Stall frontier velocity threshold (OQ-12).
    pub stall_velocity_threshold: f32,
    /// Energy conservation relative tolerance (INV-02 / OQ-12).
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScenarioConfig {
    pub schema_version: u32,
    pub seed: u64,
    pub climate: ClimatePreset,
    /// Day of year at drop (0..365). Default 110 (late spring).
    pub start_day_of_year: u16,
    pub start_kit: StartKit,
    /// Always 12 starting adults; female_count must be in 0..=12.
    pub starting_females: u8,
    pub harshness: HarshnessConfig,
    /// Fine-detail grid side length in patches (fixed before run, OQ-05).
    pub fine_grid_size: u16,
    /// Patch size in meters (default 16.0 m).
    pub patch_size_m: f64,
    /// Universal constants (can be forked for diagnosis).
    #[serde(default)]
    pub constants: SimulationConstants,
}

impl Default for ScenarioConfig {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCENARIO_SCHEMA_VERSION,
            seed: 1,
            climate: ClimatePreset::Mild,
            start_day_of_year: 110,
            start_kit: StartKit::Nothing,
            starting_females: 6,
            harshness: HarshnessConfig::default(),
            fine_grid_size: 64,
            patch_size_m: 16.0,
            constants: SimulationConstants::default(),
        }
    }
}

impl ScenarioConfig {
    pub fn from_toml(src: &str) -> Result<Self, ScenarioError> {
        let cfg: Self = toml::from_str(src)?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&self) -> Result<(), ScenarioError> {
        if self.schema_version != CURRENT_SCENARIO_SCHEMA_VERSION {
            return Err(ScenarioError::UnsupportedVersion(self.schema_version));
        }
        if self.start_day_of_year >= 365 {
            return Err(ScenarioError::InvalidParameter(
                "start_day_of_year must be in 0..365".into(),
            ));
        }
        if self.starting_females > 12 {
            return Err(ScenarioError::InvalidParameter(
                "starting_females must be in 0..=12".into(),
            ));
        }
        if !(0.0..=5.0).contains(&self.harshness.predator_density)
            || !(0.0..=5.0).contains(&self.harshness.disease_strength)
            || !(0.1..=5.0).contains(&self.harshness.resource_richness)
        {
            return Err(ScenarioError::InvalidParameter(
                "harshness multipliers out of physical bounds".into(),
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
    fn rejects_unknown_fields_and_invalid_bounds() {
        let bad_toml = r#"
            schema_version = 1
            seed = 7
            climate = "mild"
            start_day_of_year = 110
            start_kit = "nothing"
            starting_females = 6
            fine_grid_size = 64
            patch_size_m = 16.0
            unknown_extra_field = true
            [harshness]
            predator_density = 1.0
            disease_strength = 1.0
            resource_richness = 1.0
            inbreeding_harm = true
        "#;
        assert!(ScenarioConfig::from_toml(bad_toml).is_err());

        let cfg = ScenarioConfig {
            starting_females: 13,
            ..Default::default()
        };
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn default_scenario_is_valid() {
        assert!(ScenarioConfig::default().validate().is_ok());
    }
}
