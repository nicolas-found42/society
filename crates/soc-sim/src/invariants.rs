use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InvariantKind {
    Inv01MassConservation,
    Inv02EnergyConservation,
    Inv03NumericValidity,
    Inv04Determinism,
    Inv05NoLeakedKnowledge,
    Inv06ToolMonotonicity,
    Inv07CausalOrder,
}

#[derive(Debug, Clone, Error, Serialize, Deserialize)]
#[error("{kind:?} violated at tick {tick}: {message}")]
pub struct InvariantViolation {
    pub kind: InvariantKind,
    pub tick: u64,
    pub message: String,
}
