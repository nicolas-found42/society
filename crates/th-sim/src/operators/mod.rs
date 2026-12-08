pub mod chemical;
pub mod electromagnetic;
pub mod mechanical;
pub mod social;
pub mod survival;
pub mod thermal;

use crate::engine::Simulation;
use th_core::{AgentId, WorldPos};
use th_ecology::SpeciesCatalog;
use th_materials::MaterialTable;
use th_mind::{ActionOp, ObsVec, OutcomeVec};

/// Per-agent execution context passed into domain operator handlers during Stage 5.
#[derive(Debug, Clone, Copy)]
pub struct OperatorContext {
    pub idx: usize,
    pub agent_id: AgentId,
    pub agent_pos: WorldPos,
    pub nearby_asm_idx: Option<usize>,
    pub dt_days: f32,
    pub world_span: f64,
}

/// Dispatch one agent's resolved `ActionOp` to its domain module.
pub fn execute_operator(
    sim: &mut Simulation,
    op: ActionOp,
    ctx: OperatorContext,
    obs_a: &ObsVec,
    table: &MaterialTable,
    catalog: &SpeciesCatalog,
) -> OutcomeVec {
    let mut outcome = OutcomeVec::default();
    match op {
        ActionOp::Forage
        | ActionOp::Drink
        | ActionOp::Rest
        | ActionOp::Flee
        | ActionOp::PlantSeed
        | ActionOp::TendAnimal => {
            survival::execute(sim, op, ctx, table, catalog, &mut outcome);
        }
        ActionOp::Strike
        | ActionOp::Grind
        | ActionOp::Cut
        | ActionOp::Spin
        | ActionOp::Press
        | ActionOp::Bend
        | ActionOp::BundledSkill => {
            mechanical::execute(sim, op, ctx, table, &mut outcome);
        }
        ActionOp::Heat | ActionOp::Ventilate | ActionOp::Insulate | ActionOp::Bind | ActionOp::Cool => {
            thermal::execute(sim, op, ctx, table, &mut outcome);
        }
        ActionOp::Refine
        | ActionOp::React
        | ActionOp::Mix
        | ActionOp::Dissolve
        | ActionOp::Ferment => {
            chemical::execute(sim, ctx, table, &mut outcome);
        }
        ActionOp::Conduct
        | ActionOp::Induce
        | ActionOp::Store
        | ActionOp::Switch
        | ActionOp::Radiate => {
            electromagnetic::execute(sim, op, ctx, table, &mut outcome);
        }
        ActionOp::MarkRecord
        | ActionOp::ReadRecord
        | ActionOp::ShareFood
        | ActionOp::TeachNearby => {
            social::execute(sim, op, ctx, obs_a, &mut outcome);
        }
    }
    outcome
}
