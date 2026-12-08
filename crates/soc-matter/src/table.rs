//! Elemental-derived material archetype catalog (Issue #52 Phase 2, US #17).
//!
//! Replaces the legacy embedded 200-row CSV lookup table: every archetype's physical properties
//! are derived smoothly at startup from the 24-element [`MatterSample`] physics engine in
//! [`crate::elements`] with zero CSV parsing and zero nearest-vector lookups.

use crate::condition_rates::ConditionRates;
use crate::elements::archetype_sample;
use crate::mix::MaterialProps;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum MaterialError {
    #[error("material validation failed: {0}")]
    Validation(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MaterialRecord {
    pub id: u16,
    /// Developer/observer diagnostic descriptor derived from physical properties (NEVER exposed to minds, INV-05).
    pub dev_name: String,
    pub group_no: u8,
    pub group_name: String,
    pub props: MaterialProps,
    pub fold_in_candidate: bool,
    pub would_fold_into_id: Option<u16>,
    /// True if naturally occurring at world creation (~58 substances).
    pub is_raw: bool,
    pub condition_rates: ConditionRates,
}

/// Explicit raw vs made classification: naturally occurring raw geological/biological archetypes.
pub fn is_raw_material_id(id: u16) -> bool {
    matches!(
        id,
        1..=8
        | 16..=19
        | 21..=23
        | 25..=31
        | 33..=38
        | 40
        | 41..=48
        | 57 | 59 | 60
        | 61..=74
        | 77..=80
    )
}

fn archetype_group(id: u16) -> (u8, &'static str) {
    match id {
        1..=20 => (1, "Silicates & Earths"),
        21..=25 => (2, "Fluids & Atmosphere"),
        26..=54 => (3, "Organic Biomass"),
        55..=60 => (4, "Carbon Fuels"),
        61..=80 => (4, "Mineral Ores & Salts"),
        81..=120 => (5, "Metals & Alloys"),
        121..=145 => (6, "Electrolytes & Gases"),
        181..=200 => (9, "Semiconductors & Frontier"),
        _ => (1, "Mineral Solids"),
    }
}

/// Cached physics-derived archetype basis (no runtime CSV file).
pub struct MaterialTable {
    records: Vec<MaterialRecord>,
}

impl MaterialTable {
    pub fn builtin() -> Result<&'static Self, MaterialError> {
        static TABLE: OnceLock<Result<MaterialTable, String>> = OnceLock::new();
        let res = TABLE.get_or_init(|| Self::build_from_elements().map_err(|e| e.to_string()));
        match res {
            Ok(t) => Ok(t),
            Err(msg) => Err(MaterialError::Validation(msg.clone())),
        }
    }

    fn build_from_elements() -> Result<Self, MaterialError> {
        let mut records = Vec::with_capacity(200);
        for id in 1..=200u16 {
            let sample = archetype_sample(id, 1.0, 293.0);
            let props = sample.derive_props();
            if !props.is_valid() {
                return Err(MaterialError::Validation(format!(
                    "elemental archetype {id} failed property bounds check: {props:?}"
                )));
            }
            let (group_no, group_name) = archetype_group(id);
            let condition_rates = ConditionRates::derive(&props, group_no);
            let dev_name = crate::rules::describe_material_props(&props);
            records.push(MaterialRecord {
                id,
                dev_name,
                group_no,
                group_name: group_name.to_string(),
                props,
                fold_in_candidate: false,
                would_fold_into_id: None,
                is_raw: is_raw_material_id(id),
                condition_rates,
            });
        }
        Ok(Self { records })
    }

    #[inline]
    pub fn get(&self, id: u16) -> &MaterialRecord {
        debug_assert!((1..=200).contains(&id), "material id out of range: {id}");
        &self.records[(id.clamp(1, 200) - 1) as usize]
    }

    #[inline]
    pub fn all(&self) -> &[MaterialRecord] {
        &self.records
    }

    pub fn raw_count(&self) -> usize {
        self.records.iter().filter(|r| r.is_raw).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_all_archetypes_purely_from_24_element_physics() {
        let table = MaterialTable::builtin().expect("all elemental archetypes valid");
        assert_eq!(table.all().len(), 200);
        assert!(table.get(1).props.hardness_mohs >= 6.0, "flint is hard");
        assert!(table.get(1).props.brittleness_0_1 >= 0.75, "flint is brittle");
        assert!(table.get(8).props.hardness_mohs <= 2.2, "wet clay is soft");
        assert!(table.get(34).props.bio_utility > 0.6, "fruit is edible");
        assert!(table.get(36).props.bio_utility < -0.5, "toxic plant is toxic");
        assert!(table.get(81).props.log10_elec_cond_s_m > 7.0, "copper conducts");
        let raw = table.raw_count();
        assert!((50..=65).contains(&raw), "expected ~58 raw archetypes, got {raw}");
    }
}
