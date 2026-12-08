use crate::engine::Simulation;
use serde::{Deserialize, Serialize};
use th_core::SimulationConstants;
use thiserror::Error;

/// Version 2: bodies use conserved stores and f64 age, settlements hold people and goods,
/// and stored assemblies record their enclosure.
pub const SAVE_SCHEMA_VERSION: u32 = 2;
pub const ENGINE_BUILD_TAG: &str = "twelve-humans-0.1.0";

#[derive(Debug, Error)]
pub enum SaveError {
    #[error("unsupported save schema version {found} (expected {SAVE_SCHEMA_VERSION})")]
    UnsupportedSchema { found: u32 },
    #[error("save state does not match its header")]
    StateMismatch,
    #[error("serialization error: {0}")]
    Bincode(#[from] bincode::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SaveHeader {
    pub schema_version: u32,
    pub engine_build: String,
    pub state_hash: [u8; 32],
    pub tick: u64,
    pub seed: u64,
    pub parent_run_hash: Option<[u8; 32]>,
    pub fork_note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SaveFile {
    pub header: SaveHeader,
    pub sim: Simulation,
}

impl SaveFile {
    pub fn from_sim(sim: &Simulation, parent_run_hash: Option<[u8; 32]>, fork_note: Option<String>) -> Self {
        let state_hash = sim.state_hash();
        Self {
            header: SaveHeader {
                schema_version: SAVE_SCHEMA_VERSION,
                engine_build: ENGINE_BUILD_TAG.to_string(),
                state_hash,
                tick: sim.time.tick,
                seed: sim.config.seed_value(),
                parent_run_hash,
                fork_note,
            },
            sim: sim.clone(),
        }
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>, SaveError> {
        Ok(bincode::serialize(self)?)
    }

    /// Load a save. The header is read first, so a file from another schema version fails
    /// with a clear message instead of a decoding error part-way through the world.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, SaveError> {
        let header: SaveHeader = bincode::deserialize(bytes)?;
        if header.schema_version != SAVE_SCHEMA_VERSION {
            return Err(SaveError::UnsupportedSchema {
                found: header.schema_version,
            });
        }
        let mut save: Self = bincode::deserialize(bytes)?;
        if save.sim.state_hash() != header.state_hash
            || save.sim.time.tick != header.tick
            || save.sim.seed() != header.seed
        {
            return Err(SaveError::StateMismatch);
        }
        // Derived indexes are not saved; rebuild them.
        save.sim.ecology.reindex(&save.sim.region);
        Ok(save)
    }

    pub fn save_to_path(&self, path: &std::path::Path) -> Result<(), SaveError> {
        let bytes = self.to_bytes()?;
        std::fs::write(path, bytes)?;
        Ok(())
    }

    pub fn load_from_path(path: &std::path::Path) -> Result<Self, SaveError> {
        let bytes = std::fs::read(path)?;
        Self::from_bytes(&bytes)
    }

    /// Create a labeled "What-If" fork with modified universal constants (PRD 7.3).
    pub fn fork_with_constants(&self, new_constants: SimulationConstants, note: String) -> Self {
        let mut forked = self.sim.clone();
        forked.config.constants = new_constants;
        Self::from_sim(&forked, Some(self.header.state_hash), Some(note))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use th_core::{ScenarioConfig, SeedSpec};

    fn small_sim() -> Simulation {
        Simulation::new(ScenarioConfig { seed: SeedSpec::Fixed(5), fine_grid_size: 16, ..Default::default() }).unwrap()
    }

    #[test]
    fn current_saves_round_trip_with_the_same_hash() {
        let mut sim = small_sim();
        for _ in 0..3 {
            sim.step();
        }
        let save = SaveFile::from_sim(&sim, None, None);
        let back = SaveFile::from_bytes(&save.to_bytes().unwrap()).unwrap();
        assert_eq!(back.header, save.header);
        assert_eq!(back.sim.state_hash(), sim.state_hash());
        assert_eq!(back.sim.ecology.plants_within(500.0, 500.0, 50.0), sim.ecology.plants_within(500.0, 500.0, 50.0));
    }

    #[test]
    fn saves_from_another_schema_version_fail_with_a_clear_message() {
        // An old (version 1) file: its header, then a world laid out differently.
        let old = SaveHeader {
            schema_version: 1,
            engine_build: "twelve-humans-0.0.9".into(),
            state_hash: [7; 32],
            tick: 99,
            seed: 5,
            parent_run_hash: None,
            fork_note: None,
        };
        let mut bytes = bincode::serialize(&old).unwrap();
        bytes.extend_from_slice(&[0xAB; 64]);
        let err = SaveFile::from_bytes(&bytes).unwrap_err();
        assert!(matches!(err, SaveError::UnsupportedSchema { found: 1 }), "{err}");
        assert!(err.to_string().contains("unsupported save schema version 1"));
    }

    #[test]
    fn save_header_detects_a_changed_continuation_setting() {
        let mut save = SaveFile::from_sim(&small_sim(), None, None);
        save.sim.config.constants.decay_rate_scale *= 2.0;
        assert!(matches!(SaveFile::from_bytes(&save.to_bytes().unwrap()), Err(SaveError::StateMismatch)));
    }
}
