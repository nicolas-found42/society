use crate::engine::Simulation;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::Path;
use std::time::Instant;
use soc_core::observability::{EventLevel, OpContext, build_version, events, record_event};
use soc_core::{RunMode, SimulationConstants};
use thiserror::Error;

/// Version 4: Phase 2 24-element matter basis, 6-strata MaCE world, 3D flood-fill cavities,
/// Port-Hamiltonian/MNA physics, and embodied operators. Rejects earlier save versions cleanly.
pub const SAVE_SCHEMA_VERSION: u32 = 4;
pub const ENGINE_BUILD_TAG: &str = "society-0.1.0";

fn hex_hash(h: &[u8; 32]) -> String {
    h.iter().map(|b| format!("{b:02x}")).collect()
}

fn save_error_kind(err: &SaveError) -> (&'static str, &'static str) {
    match err {
        SaveError::UnsupportedSchema { .. } => ("save_decoder", "unsupported_schema"),
        SaveError::StateMismatch => ("save_decoder", "state_mismatch"),
        SaveError::Bincode(_) => ("save_decoder", "bincode"),
        SaveError::Io(_) => ("filesystem", "io"),
    }
}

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
    pub run_mode: RunMode,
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
                engine_build: build_version(),
                run_mode: sim.config.run_mode,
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

    /// Load a save. The schema version is read first, so a file from another schema version fails
    /// with a clear message instead of a decoding error part-way through the world.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, SaveError> {
        let found_version: u32 = bincode::deserialize(bytes)?;
        if found_version != SAVE_SCHEMA_VERSION {
            return Err(SaveError::UnsupportedSchema {
                found: found_version,
            });
        }
        let header: SaveHeader = bincode::deserialize(bytes)?;
        let mut save: Self = bincode::deserialize(bytes)?;
        if save.sim.state_hash() != header.state_hash
            || save.sim.time.tick != header.tick
            || save.sim.seed() != header.seed
            || save.sim.config.run_mode != header.run_mode
        {
            return Err(SaveError::StateMismatch);
        }
        // Derived indexes are not saved; rebuild them.
        save.sim.ecology.reindex(&save.sim.region);
        Ok(save)
    }

    pub fn save_to_path(&self, path: &Path) -> Result<(), SaveError> {
        let ctx = self
            .sim
            .op_ctx
            .as_ref()
            .map(|c| c.for_component("soc-sim.save"))
            .unwrap_or_else(|| OpContext::new("soc-sim.save"));
        self.save_to_path_with_ctx(path, &ctx)
    }

    /// Atomically write a save file (write temp sibling, then rename) and emit structured audit events.
    pub fn save_to_path_with_ctx(&self, path: &Path, ctx: &OpContext) -> Result<(), SaveError> {
        let ctx = ctx.for_component("soc-sim.save");
        let t0 = Instant::now();
        record_event(
            &ctx,
            events::SAVE_STARTED,
            EventLevel::Info,
            json!({
                "path": path.display().to_string(),
                "tick": self.header.tick,
                "seed": self.header.seed,
                "schema_version": self.header.schema_version,
                "run_mode": format!("{:?}", self.header.run_mode),
                "state_hash": hex_hash(&self.header.state_hash),
            }),
        );

        let result: Result<usize, SaveError> = (|| {
            let bytes = self.to_bytes()?;
            let len = bytes.len();
            let tmp_name = format!(
                "{}.tmp.{}",
                path.file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| "save".to_string()),
                std::process::id()
            );
            let tmp_path = path.with_file_name(tmp_name);
            if let Err(e) = std::fs::write(&tmp_path, &bytes) {
                let _ = std::fs::remove_file(&tmp_path);
                return Err(SaveError::Io(e));
            }
            if let Err(e) = std::fs::rename(&tmp_path, path) {
                let _ = std::fs::remove_file(&tmp_path);
                return Err(SaveError::Io(e));
            }
            Ok(len)
        })();

        let duration_ms = t0.elapsed().as_millis() as u64;
        match result {
            Ok(bytes_written) => {
                record_event(
                    &ctx,
                    events::SAVE_COMPLETED,
                    EventLevel::Info,
                    json!({
                        "path": path.display().to_string(),
                        "bytes": bytes_written,
                        "tick": self.header.tick,
                        "seed": self.header.seed,
                        "state_hash": hex_hash(&self.header.state_hash),
                        "duration_ms": duration_ms,
                    }),
                );
                Ok(())
            }
            Err(err) => {
                let (dependency, error_kind) = save_error_kind(&err);
                record_event(
                    &ctx,
                    events::SAVE_FAILED,
                    EventLevel::Error,
                    json!({
                        "path": path.display().to_string(),
                        "tick": self.header.tick,
                        "seed": self.header.seed,
                        "dependency": dependency,
                        "error_kind": error_kind,
                        "error": err.to_string(),
                        "duration_ms": duration_ms,
                    }),
                );
                Err(err)
            }
        }
    }

    pub fn load_from_path(path: &Path) -> Result<Self, SaveError> {
        let ctx = OpContext::new("soc-sim.save");
        Self::load_from_path_with_ctx(path, &ctx)
    }

    /// Load a save file from disk and emit structured start/complete/failure audit events.
    pub fn load_from_path_with_ctx(path: &Path, ctx: &OpContext) -> Result<Self, SaveError> {
        let ctx = ctx.for_component("soc-sim.save");
        let t0 = Instant::now();
        record_event(
            &ctx,
            events::LOAD_STARTED,
            EventLevel::Info,
            json!({
                "path": path.display().to_string(),
                "expected_schema_version": SAVE_SCHEMA_VERSION,
            }),
        );

        let result: Result<Self, SaveError> = (|| {
            let bytes = std::fs::read(path)?;
            Self::from_bytes(&bytes)
        })();

        let duration_ms = t0.elapsed().as_millis() as u64;
        match result {
            Ok(save) => {
                record_event(
                    &ctx,
                    events::LOAD_COMPLETED,
                    EventLevel::Info,
                    json!({
                        "path": path.display().to_string(),
                        "schema_version": save.header.schema_version,
                        "engine_build": save.header.engine_build,
                        "tick": save.header.tick,
                        "seed": save.header.seed,
                        "state_hash": hex_hash(&save.header.state_hash),
                        "duration_ms": duration_ms,
                    }),
                );
                Ok(save)
            }
            Err(err) => {
                let (dependency, error_kind) = save_error_kind(&err);
                let found_schema = match &err {
                    SaveError::UnsupportedSchema { found } => Some(*found),
                    _ => None,
                };
                record_event(
                    &ctx,
                    events::LOAD_FAILED,
                    EventLevel::Error,
                    json!({
                        "path": path.display().to_string(),
                        "expected_schema_version": SAVE_SCHEMA_VERSION,
                        "found_schema_version": found_schema,
                        "dependency": dependency,
                        "error_kind": error_kind,
                        "error": err.to_string(),
                        "duration_ms": duration_ms,
                    }),
                );
                Err(err)
            }
        }
    }

    /// Create a labeled "What-If" fork with modified universal constants (PRD 7.3).
    pub fn fork_with_constants(&self, new_constants: SimulationConstants, note: String) -> Self {
        let ctx = self
            .sim
            .op_ctx
            .as_ref()
            .map(|c| c.for_component("soc-sim.save"))
            .unwrap_or_else(|| OpContext::new("soc-sim.save"));
        self.fork_with_constants_with_ctx(new_constants, note, &ctx)
    }

    pub fn fork_with_constants_with_ctx(
        &self,
        new_constants: SimulationConstants,
        note: String,
        ctx: &OpContext,
    ) -> Self {
        let mut forked = self.sim.clone();
        let prev = forked.config.constants;
        forked.config.constants = new_constants;
        let out = Self::from_sim(&forked, Some(self.header.state_hash), Some(note.clone()));
        record_event(
            &ctx.for_component("soc-sim.save"),
            events::FORK_CREATED,
            EventLevel::Info,
            json!({
                "seed": out.header.seed,
                "tick": out.header.tick,
                "parent_run_hash": hex_hash(&self.header.state_hash),
                "fork_hash": hex_hash(&out.header.state_hash),
                "note": note,
                "curiosity_w_max": { "from": prev.curiosity_w_max, "to": new_constants.curiosity_w_max },
                "airflow_heat_boost": { "from": prev.airflow_heat_boost, "to": new_constants.airflow_heat_boost },
                "decay_rate_scale": { "from": prev.decay_rate_scale, "to": new_constants.decay_rate_scale },
            }),
        );
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soc_core::{ScenarioConfig, SeedSpec};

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
        // Legacy v2 save (different header layout, starts with u32 version = 2).
        let mut bytes = bincode::serialize(&2u32).unwrap();
        bytes.extend_from_slice(&[0xAB; 64]);
        let err = SaveFile::from_bytes(&bytes).unwrap_err();
        assert!(matches!(err, SaveError::UnsupportedSchema { found: 2 }), "{err}");
        assert!(err.to_string().contains("unsupported save schema version 2"));
    }

    #[test]
    fn save_header_persists_non_canonical_sandbox_mode() {
        let mut cfg = ScenarioConfig {
            seed: SeedSpec::Fixed(5),
            fine_grid_size: 16,
            run_mode: RunMode::PhysicsSandbox,
            ..Default::default()
        };
        cfg.bands[0].count = 2;
        cfg.bands[0].sex_distribution = soc_core::SexDistribution::ExactFemales { females: 1 };
        let sim = Simulation::new(cfg).unwrap();
        let save = SaveFile::from_sim(&sim, None, None);
        assert_eq!(save.header.run_mode, RunMode::PhysicsSandbox);
        let back = SaveFile::from_bytes(&save.to_bytes().unwrap()).unwrap();
        assert_eq!(back.header.run_mode, RunMode::PhysicsSandbox);
        assert!(back.sim.config.run_mode.is_sandbox());
    }

    #[test]
    fn save_header_detects_a_changed_continuation_setting() {
        let mut save = SaveFile::from_sim(&small_sim(), None, None);
        save.sim.config.constants.decay_rate_scale *= 2.0;
        assert!(matches!(SaveFile::from_bytes(&save.to_bytes().unwrap()), Err(SaveError::StateMismatch)));
    }
}
