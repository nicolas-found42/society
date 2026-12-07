use crate::engine::Simulation;
use serde::{Deserialize, Serialize};
use th_core::SimulationConstants;
use thiserror::Error;

pub const SAVE_SCHEMA_VERSION: u32 = 1;
pub const ENGINE_BUILD_TAG: &str = "twelve-humans-0.1.0";

#[derive(Debug, Error)]
pub enum SaveError {
    #[error("unsupported save schema version {found} (expected {SAVE_SCHEMA_VERSION})")]
    UnsupportedSchema { found: u32 },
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
                seed: sim.config.seed,
                parent_run_hash,
                fork_note,
            },
            sim: sim.clone(),
        }
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>, SaveError> {
        Ok(bincode::serialize(self)?)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, SaveError> {
        let save: Self = bincode::deserialize(bytes)?;
        if save.header.schema_version != SAVE_SCHEMA_VERSION {
            return Err(SaveError::UnsupportedSchema {
                found: save.header.schema_version,
            });
        }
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
