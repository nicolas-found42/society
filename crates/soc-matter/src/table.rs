use crate::condition_rates::ConditionRates;
use crate::mix::MaterialProps;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;
use thiserror::Error;

const EMBEDDED_CSV: &str = include_str!("../../../docs/plan/materials_basis_v1.csv");

#[derive(Debug, Error)]
pub enum MaterialError {
    #[error("CSV parse error: {0}")]
    Csv(#[from] csv::Error),
    #[error("material table validation failed: {0}")]
    Validation(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MaterialRecord {
    pub id: u16,
    /// Developer-only name; NEVER exposed to villager minds or lexicon (INV-05).
    pub dev_name: String,
    pub group_no: u8,
    pub group_name: String,
    pub props: MaterialProps,
    pub fold_in_candidate: bool,
    pub would_fold_into_id: Option<u16>,
    /// True if naturally occurring at world creation (~58 substances, OQ-19).
    pub is_raw: bool,
    pub condition_rates: ConditionRates,
}

#[derive(Debug, Deserialize)]
struct CsvRow {
    id: u16,
    dev_name: String,
    group_no: u8,
    group_name: String,
    density_g_cm3: f32,
    hardness_mohs: f32,
    brittleness_0_1: f32,
    tensile_mpa: f32,
    thermal_ceiling_k: f32,
    combustion_mj_kg: f32,
    thermal_cond_w_mk: f32,
    log10_elec_cond_s_m: f32,
    bandgap_ev: f32,
    optical_clarity_0_1: f32,
    magnetic_index_0_9: f32,
    rx_polarity: f32,
    bio_utility: f32,
    fold_in_candidate: String,
    would_fold_into_id: Option<u16>,
}

/// Explicit raw vs made classification (OQ-19): 58 naturally occurring raw materials.
pub fn is_raw_material_id(id: u16) -> bool {
    matches!(
        id,
        1..=8     // Flint, Obsidian, Basalt, Granite, Sandstone, Limestone, Slate, Raw Wet Clay
        | 16..=19 // Quartz Sand, Pumice, Soapstone, Mica
        | 21..=23 // Clean Water, Foul Water, Ice
        | 25..=31 // Ambient Air, Hardwood, Softwood, Bamboo, Dry Tinder, Peat/Dung, Raw Meat
        | 33..=38 // Wild Grain, Edible Fruit, Medicinal Herb, Toxic Plant, Animal Fat, Raw Hide
        | 40      // Bone / Antler
        | 41..=48 // Bast Fiber, Sinew, Wool, Cotton, Silk, Pine Pitch, Beeswax, Natural Latex
        | 57 | 59 | 60 // Bituminous Coal, Anthracite Coal, Crude Petroleum
        | 61..=74 // Raw Ores, Sulfur, Halite, Saltpeter
        | 77..=80 // Borax, Fluorite, Spodumene, Bastnasite
    )
}

pub struct MaterialTable {
    /// Indexed by (id - 1), always length 200.
    records: Vec<MaterialRecord>,
}

impl MaterialTable {
    pub fn builtin() -> Result<&'static Self, MaterialError> {
        static TABLE: OnceLock<Result<MaterialTable, String>> = OnceLock::new();
        let res = TABLE.get_or_init(|| Self::from_csv_str(EMBEDDED_CSV).map_err(|e| e.to_string()));
        match res {
            Ok(t) => Ok(t),
            Err(msg) => Err(MaterialError::Validation(msg.clone())),
        }
    }

    pub fn from_csv_str(csv_data: &str) -> Result<Self, MaterialError> {
        let mut rdr = csv::Reader::from_reader(csv_data.as_bytes());
        let mut records = Vec::with_capacity(200);
        for row_res in rdr.deserialize::<CsvRow>() {
            let row = row_res?;
            let props = MaterialProps {
                density_g_cm3: row.density_g_cm3,
                hardness_mohs: row.hardness_mohs,
                brittleness_0_1: row.brittleness_0_1,
                tensile_mpa: row.tensile_mpa,
                thermal_ceiling_k: row.thermal_ceiling_k,
                combustion_mj_kg: row.combustion_mj_kg,
                thermal_cond_w_mk: row.thermal_cond_w_mk,
                log10_elec_cond_s_m: row.log10_elec_cond_s_m,
                bandgap_ev: row.bandgap_ev,
                optical_clarity_0_1: row.optical_clarity_0_1,
                magnetic_index_0_9: row.magnetic_index_0_9,
                rx_polarity: row.rx_polarity,
                bio_utility: row.bio_utility,
            };
            if !props.is_valid() {
                return Err(MaterialError::Validation(format!(
                    "material {} ({}) failed property bounds check",
                    row.id, row.dev_name
                )));
            }
            let condition_rates = ConditionRates::derive(&props, row.group_no);
            records.push(MaterialRecord {
                id: row.id,
                dev_name: row.dev_name,
                group_no: row.group_no,
                group_name: row.group_name,
                props,
                fold_in_candidate: row.fold_in_candidate.trim().eq_ignore_ascii_case("yes"),
                would_fold_into_id: row.would_fold_into_id,
                is_raw: is_raw_material_id(row.id),
                condition_rates,
            });
        }

        if records.len() != 200 {
            return Err(MaterialError::Validation(format!(
                "expected 200 material rows, got {}",
                records.len()
            )));
        }
        for (idx, rec) in records.iter().enumerate() {
            let expected_id = (idx + 1) as u16;
            if rec.id != expected_id {
                return Err(MaterialError::Validation(format!(
                    "expected sequential material id {expected_id}, got {}",
                    rec.id
                )));
            }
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
    fn loads_and_validates_all_200_materials() {
        let table = MaterialTable::builtin().expect("all 200 materials valid");
        assert_eq!(table.all().len(), 200);
        assert_eq!(table.get(1).dev_name, "Flint (Chert)");
        assert_eq!(table.get(200).dev_name, "Graphene Sheet (Frontier)");
        let raw = table.raw_count();
        assert!((50..=65).contains(&raw), "expected ~55 raw materials, got {raw}");
        let fold_in_count = table.all().iter().filter(|r| r.fold_in_candidate).count();
        assert_eq!(fold_in_count, 10);
    }
}
