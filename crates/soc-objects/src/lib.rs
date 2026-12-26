pub mod cache;
pub mod cavity;
pub mod marks;
pub mod mna;
pub mod part;
pub mod port_hamiltonian;
pub mod tool_math;
mod transport;

pub use cache::{BehaviorCache, CacheStatus, SolverMemoKind};
pub use cavity::{CavityState, evaluate_cavity};
pub use marks::{MARK_GRID_DIM, MARK_GRID_LEN, StrokeOutcome, SurfaceMarkGrid};
pub use mna::{EmEmission, MnaSolveReport, evaluate_dipole_reception, has_electrical_activity, solve_mna_island};
pub use part::{
    AssemblyInstance, JointDof, PartGeometry, PartSlice, PhysicalJoint, PhysicalPart,
    ShapePrimitive, SurfacePort, describe_assembly, repair_assembly_with_part,
    step_structural_weathering,
};
pub use port_hamiltonian::{
    PortHamiltonianReport, apply_friction_contact, apply_thermal_quench, step_assembly_ports,
};
pub use tool_math::{
    CutOutcome, FractureOutcome, control_cost_j, crush_waste_fraction, cutting_pressure_pa,
    evaluate_cut, evaluate_grind, evaluate_strike_fracture,
};
