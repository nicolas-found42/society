pub mod chem;
pub mod condition_rates;
pub mod mix;
pub mod rules;
pub mod table;

pub use condition_rates::ConditionRates;
pub use mix::{MaterialMix, MaterialProps};
pub use rules::{
    battery_voltage_v, describe_material_props, effective_electrical_cond, is_diode_junction,
    rx_reaction_rate,
};
pub use table::{MaterialError, MaterialRecord, MaterialTable};
