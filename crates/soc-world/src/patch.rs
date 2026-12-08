//! 6-strata conserved [`WorldPatch`] model:
//! 0. `Bedrock` (`bedrock_mat_id`, `bedrock_kg`, `elevation_m`)
//! 1. `DeepVeinAndAquifer` (`deep_ore_mat_id`, `deep_ore_mass_kg`, `aquifer_water_kg`)
//! 2. `Subsoil` (`subsoil_mat_id`, `subsoil_kg`, `permeability_m_s`)
//! 3. `Topsoil` (`surface_mat_id`, `surface_kg`, `soil_water_kg`, `soil_organic_kg`, `sediment_kg`, `loose_matter`, `deposits`)
//! 4. `SurfaceWaterAndSnow` (`standing_water_kg`, `flowing_water_kg`, `snowpack_kg`, `water_vel_x/y`, `discharge_m3_s`, `obstruction_m`)
//! 5. `AirColumn` (`o2_kg`, `co2_kg`, `inert_kg`, `water_vapor_kg`, `cloud_water_kg`, `smoke_kg`, `pressure_pa`, `wind_x/y`, `draft_m_s`)

use serde::{Deserialize, Serialize};
use soc_core::{CanonicalHasher, Inventory, PatchId};
use soc_matter::{
    FRACS_CARBON, FRACS_CO2, FRACS_N2, FRACS_O2, FRACS_WATER, MaterialTable, MatterSample,
    MicrobePopulation, archetype_elem_sparse, chem,
};

/// Heat capacity of the ground layer and air column per square meter (J/K/m^2).
pub const GROUND_HEAT_CAPACITY_J_K_M2: f64 = 2.0e6;
/// Boundary-layer air mass per square meter (kg/m^2).
pub const AIR_COLUMN_KG_M2: f64 = 12.0;
/// Soil water a square meter of topsoil holds at field capacity (kg/m^2).
pub const SOIL_WATER_CAPACITY_KG_M2: f64 = 30.0;
/// Deep groundwater aquifer capacity per square meter (kg/m^2).
pub const AQUIFER_CAPACITY_KG_M2: f64 = 250.0;
/// Soil organic matter per square meter that counts as fully fertile (kg/m^2).
pub const FERTILE_ORGANIC_KG_M2: f64 = 5.0;

/// Saturation vapor pressure over liquid water (Pa), Tetens formula with 0.5 K precomputed LUT.
#[inline]
pub fn saturation_vapor_pressure_pa(temp_k: f64) -> f64 {
    use std::sync::OnceLock;
    static LUT: OnceLock<[f64; 441]> = OnceLock::new();
    let table = LUT.get_or_init(|| {
        let mut arr = [0.0f64; 441];
        for (i, slot) in arr.iter_mut().enumerate() {
            let t = 180.0 + (i as f64) * 0.5;
            *slot = 611.0 * (17.27 * (t - 273.15) / (t - 35.86)).exp();
        }
        arr
    });
    let t = temp_k.clamp(180.0, 400.0);
    let pos = (t - 180.0) * 2.0;
    let idx = (pos as usize).min(439);
    let frac = pos - (idx as f64);
    table[idx] + frac * (table[idx + 1] - table[idx])
}

/// Stratum 5 (`AirColumn`): conserved gas & suspended cloud/smoke column.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AirState {
    pub o2_kg: f64,
    pub co2_kg: f64,
    /// Nitrogen / inert gases (`N2`).
    pub inert_kg: f64,
    pub water_vapor_kg: f64,
    /// Condensed suspended cloud droplets (kg, advected by wind & precipitated on orographic lift!).
    #[serde(default)]
    pub cloud_water_kg: f64,
    /// Airborne carbon soot/smoke (kg, advected downwind!).
    pub smoke_kg: f64,
    pub pressure_pa: f32,
    pub temp_k: f32,
    pub humidity_0_1: f32,
    pub wind_x_m_s: f32,
    pub wind_y_m_s: f32,
    pub rain_mm_hr: f32,
    pub snow_mm_hr: f32,
    /// Vertical convective/chimney/bellows updraft velocity (m/s).
    #[serde(default)]
    pub draft_m_s: f32,
    /// Suspended industrial/combustion/volcanic smog particulate load (ppm, `>= 0`).
    #[serde(default)]
    pub smog_ppm: f32,
}

impl AirState {
    pub fn is_valid(&self) -> bool {
        [
            self.o2_kg,
            self.co2_kg,
            self.inert_kg,
            self.water_vapor_kg,
            self.cloud_water_kg,
            self.smoke_kg,
        ]
        .iter()
        .all(|v| v.is_finite() && *v >= 0.0)
            && self.pressure_pa.is_finite()
            && self.pressure_pa > 0.0
            && self.temp_k.is_finite()
            && self.temp_k >= 2.7
            && self.humidity_0_1.is_finite()
            && (0.0..=1.0).contains(&self.humidity_0_1)
            && self.wind_x_m_s.is_finite()
            && self.wind_y_m_s.is_finite()
            && self.rain_mm_hr.is_finite()
            && self.rain_mm_hr >= 0.0
            && self.snow_mm_hr.is_finite()
            && self.snow_mm_hr >= 0.0
            && self.draft_m_s.is_finite()
            && self.draft_m_s >= 0.0
            && self.smog_ppm.is_finite()
            && self.smog_ppm >= 0.0
    }

    pub fn wind_speed_m_s(&self) -> f32 {
        (self.wind_x_m_s * self.wind_x_m_s + self.wind_y_m_s * self.wind_y_m_s).sqrt()
    }

    pub fn gas_kg(&self) -> f64 {
        self.o2_kg + self.co2_kg + self.inert_kg + self.water_vapor_kg + self.smoke_kg
    }

    pub fn o2_fraction(&self) -> f64 {
        self.o2_kg / self.gas_kg().max(1e-9)
    }

    pub fn water_boiling_point_k(&self) -> f32 {
        let ratio = (self.pressure_pa / 101_325.0).clamp(0.2, 5.0);
        373.15 + 28.0 * ratio.ln()
    }

    pub fn saturation_vapor_kg(&self, temp_k: f64) -> f64 {
        let dry = self.o2_kg + self.co2_kg + self.inert_kg + self.smoke_kg;
        let q = 0.622 * saturation_vapor_pressure_pa(temp_k) / f64::from(self.pressure_pa).max(1.0);
        dry * q
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_f64(self.o2_kg);
        hasher.write_f64(self.co2_kg);
        hasher.write_f64(self.inert_kg);
        hasher.write_f64(self.water_vapor_kg);
        hasher.write_f64(self.cloud_water_kg);
        hasher.write_f64(self.smoke_kg);
        hasher.write_f32(self.pressure_pa);
        hasher.write_f32(self.temp_k);
        hasher.write_f32(self.humidity_0_1);
        hasher.write_f32(self.wind_x_m_s);
        hasher.write_f32(self.wind_y_m_s);
        hasher.write_f32(self.rain_mm_hr);
        hasher.write_f32(self.snow_mm_hr);
        hasher.write_f32(self.draft_m_s);
        hasher.write_f32(self.smog_ppm);
    }
}

/// Strata 0–4 (`Bedrock`, `DeepVeinAndAquifer`, `Subsoil`, `Topsoil`, `SurfaceWaterAndSnow`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroundState {
    /// Stratum 0: terrain elevation (m) & bedrock composition/mass.
    pub elevation_m: f32,
    #[serde(default = "default_bedrock_id")]
    pub bedrock_mat_id: u16,
    #[serde(default)]
    pub bedrock_kg: f64,
    /// Stratum 1: deep mineral vein & subsurface groundwater aquifer.
    pub deep_ore_mat_id: u16,
    pub deep_ore_mass_kg: f64,
    #[serde(default)]
    pub aquifer_water_kg: f64,
    /// Stratum 2: subsoil composition, mass, and Darcy hydraulic permeability (m/s).
    pub subsoil_mat_id: u16,
    pub subsoil_kg: f64,
    #[serde(default = "default_permeability")]
    pub permeability_m_s: f32,
    /// Stratum 3: topsoil composition, moisture, organic humus, loose alluvium sediment, & loose debris.
    pub surface_mat_id: u16,
    pub surface_kg: f64,
    pub soil_water_kg: f64,
    pub soil_organic_kg: f64,
    pub soil_moisture_0_1: f32,
    pub soil_fertility_0_1: f32,
    #[serde(default)]
    pub sediment_kg: f64,
    /// Conserved 24-element loose solid debris (broken chips, ash, dropped alloys/ceramics).
    #[serde(default)]
    pub loose_matter: Option<Box<MatterSample>>,
    /// Loose raw mineral/organic deposits by archetype ID.
    pub deposits: Vec<(u16, f64)>,
    /// Stratum 4: surface water, flowing channel water, surface ice sheet, snowpack, dynamic MaCE velocity & dam obstruction!
    pub standing_water_kg: f64,
    pub flowing_water_kg: f64,
    #[serde(default)]
    pub surface_ice_kg: f64,
    #[serde(default)]
    pub snowpack_kg: f64,
    /// Molten basalt lava mass (kg, archetype ID `3`), flowing downhill and cooling to rock.
    #[serde(default)]
    pub lava_kg: f64,
    /// Floodplain inundation depth tracker (m) for drainage & post-flood alluvial silt deposition.
    #[serde(default)]
    pub flood_depth_m: f32,
    /// Mineral alluvial silt bioavailability bonus `[0..1]` deposited by receding floodwaters.
    #[serde(default)]
    pub flood_silt_bonus_0_1: f32,
    /// Soil acidification `[0..1]` from sustained smog/acid-rain deposition (reduces effective fertility).
    #[serde(default)]
    pub soil_acidity_0_1: f32,
    /// Lingering toxic fallout/ash contamination `[0..1]` that degrades soil fertility and harms organisms.
    #[serde(default)]
    pub toxic_fallout_0_1: f32,
    /// Soil exhaustion `[0..1]` from repeated harvesting/tillage (recovers smoothly when left fallow).
    #[serde(default)]
    pub soil_exhaustion_0_1: f32,
    /// Fractional crop blight pressure remaining on this ground.
    #[serde(default)]
    pub crop_blight: f32,
    /// Cleared woodland canopy memory `[0..1]` (recovers via pioneer forest regrowth from adjacent woods).
    #[serde(default)]
    pub deforestation_0_1: f32,
    #[serde(default)]
    pub water_vel_x_m_s: f32,
    #[serde(default)]
    pub water_vel_y_m_s: f32,
    #[serde(default)]
    pub discharge_m3_s: f32,
    /// Effective hydraulic barrier height (m) of solid structures/dams built on this patch.
    #[serde(default)]
    pub obstruction_m: f32,
    pub path_wear: f32,
    pub landings: u32,
    /// Authoritative waterborne continuous-genome microbial colony (replaces linear `water_foulness_0_1`!).
    #[serde(default)]
    pub water_microbes: MicrobePopulation,
}

const fn default_bedrock_id() -> u16 {
    4 // Granite bedrock
}

const fn default_permeability() -> f32 {
    1e-5
}

impl GroundState {
    pub fn is_valid(&self) -> bool {
        self.elevation_m.is_finite()
            && self.soil_moisture_0_1.is_finite()
            && (0.0..=1.0).contains(&self.soil_moisture_0_1)
            && self.soil_fertility_0_1.is_finite()
            && (0.0..=1.0).contains(&self.soil_fertility_0_1)
            && [
                self.bedrock_kg,
                self.standing_water_kg,
                self.flowing_water_kg,
                self.surface_ice_kg,
                self.snowpack_kg,
                self.lava_kg,
                self.aquifer_water_kg,
                self.soil_water_kg,
                self.soil_organic_kg,
                self.sediment_kg,
                self.surface_kg,
                self.subsoil_kg,
                self.deep_ore_mass_kg,
            ]
            .iter()
            .all(|v| v.is_finite() && *v >= 0.0)
            && self.loose_matter.as_ref().is_none_or(|m| m.is_valid())
            && self.deposits.iter().all(|(id, kg)| (1..=200).contains(id) && kg.is_finite() && *kg >= 0.0)
            && self.water_vel_x_m_s.is_finite()
            && self.water_vel_y_m_s.is_finite()
            && self.discharge_m3_s.is_finite()
            && self.discharge_m3_s >= 0.0
            && self.path_wear.is_finite() && (0.0..=1.0).contains(&self.path_wear)
            && self.obstruction_m.is_finite()
            && self.obstruction_m >= 0.0
            && self.permeability_m_s.is_finite()
            && self.permeability_m_s >= 0.0
            && self.flood_depth_m.is_finite()
            && self.flood_depth_m >= 0.0
            && self.flood_silt_bonus_0_1.is_finite()
            && (0.0..=1.0).contains(&self.flood_silt_bonus_0_1)
            && self.soil_acidity_0_1.is_finite()
            && (0.0..=1.0).contains(&self.soil_acidity_0_1)
            && self.toxic_fallout_0_1.is_finite()
            && (0.0..=1.0).contains(&self.toxic_fallout_0_1)
            && (0.0..=1.0).contains(&self.crop_blight)
            && self.soil_exhaustion_0_1.is_finite()
            && (0.0..=1.0).contains(&self.soil_exhaustion_0_1)
            && self.deforestation_0_1.is_finite()
            && (0.0..=1.0).contains(&self.deforestation_0_1)
            && self.water_microbes.is_valid()
            && (1..=200).contains(&self.bedrock_mat_id)
            && (1..=200).contains(&self.surface_mat_id)
            && (1..=200).contains(&self.subsoil_mat_id)
            && (1..=200).contains(&self.deep_ore_mat_id)
    }

    #[inline]
    pub fn total_water_kg(&self) -> f64 {
        self.standing_water_kg + self.flowing_water_kg
    }

    #[inline]
    pub fn water_speed_m_s(&self) -> f32 {
        self.water_vel_x_m_s.hypot(self.water_vel_y_m_s)
    }

    /// Liquid surface water depth in meters (`total_water_kg / (1000 * area_m2)`).
    #[inline]
    pub fn water_depth_m(&self, area_m2: f64) -> f64 {
        self.total_water_kg() / (1000.0 * area_m2.max(1.0))
    }

    /// Surface ice sheet thickness in meters (`surface_ice_kg / (917 * area_m2)`).
    #[inline]
    pub fn surface_ice_thickness_m(&self, area_m2: f64) -> f64 {
        self.surface_ice_kg / (917.0 * area_m2.max(1.0))
    }

    /// True when the surface ice sheet is thick enough (`>= 8 cm`) to carry human/fauna foot traffic.
    #[inline]
    pub fn is_frozen_passable(&self, area_m2: f64) -> bool {
        self.surface_ice_thickness_m(area_m2) >= 0.08
    }

    /// Hydraulic water-surface elevation (m): `elevation_m + water_depth_m`.
    #[inline]
    pub fn water_surface_m(&self, area_m2: f64) -> f64 {
        f64::from(self.elevation_m) + self.water_depth_m(area_m2)
    }

    pub fn deposit_kg(&self, mat_id: u16) -> f64 {
        self.deposits.iter().filter(|d| d.0 == mat_id).map(|d| d.1).sum()
    }

    pub fn add_deposit(&mut self, mat_id: u16, kg: f64) {
        if mat_id == 0 || kg <= 0.0 {
            return;
        }
        if let Some(d) = self.deposits.iter_mut().find(|d| d.0 == mat_id) {
            d.1 += kg;
        } else {
            self.deposits.push((mat_id, kg));
            self.deposits.sort_by_key(|d| d.0);
        }
    }

    /// Deposit an arbitrary 24-element [`MatterSample`] onto the topsoil loose debris pool.
    pub fn add_loose_matter(&mut self, sample: &MatterSample) {
        if sample.total_kg() <= 0.0 {
            return;
        }
        if let Some(lm) = &mut self.loose_matter {
            let mut s = *sample;
            s.enthalpy_j = 0.0;
            lm.merge_from(&s);
        } else {
            let mut s = *sample;
            s.enthalpy_j = 0.0;
            self.loose_matter = Some(Box::new(s));
        }
    }

    pub fn take_deposit(&mut self, mat_id: u16, kg: f64) -> f64 {
        let Some(pos) = self.deposits.iter().position(|d| d.0 == mat_id) else {
            return 0.0;
        };
        let taken = kg.clamp(0.0, self.deposits[pos].1);
        self.deposits[pos].1 -= taken;
        if self.deposits[pos].1 <= 0.0 {
            self.deposits.remove(pos);
        }
        taken
    }

    pub fn gatherable_kg(&self, mat_id: u16) -> f64 {
        self.deposit_kg(mat_id) + if self.surface_mat_id == mat_id { self.surface_kg } else { 0.0 }
    }

    pub fn gather(&mut self, mat_id: u16, kg: f64) -> f64 {
        let mut got = self.take_deposit(mat_id, kg);
        if got < kg && self.surface_mat_id == mat_id {
            let s = (kg - got).min(self.surface_kg);
            self.surface_kg -= s;
            got += s;
        }
        got
    }

    pub fn dig(&mut self, mat_id: u16, kg: f64) -> f64 {
        let mut got = 0.0;
        if self.subsoil_mat_id == mat_id {
            let s = kg.min(self.subsoil_kg);
            self.subsoil_kg -= s;
            got += s;
        }
        if got < kg && self.deep_ore_mat_id == mat_id {
            let s = (kg - got).min(self.deep_ore_mass_kg);
            self.deep_ore_mass_kg -= s;
            got += s;
        }
        got
    }

    pub fn add_to_inventory(&self, inv: &mut Inventory) {
        let all_water = self.standing_water_kg
            + self.flowing_water_kg
            + self.surface_ice_kg
            + self.snowpack_kg
            + self.soil_water_kg
            + self.aquifer_water_kg;
        if all_water > 0.0 {
            inv.elem_kg[0] += FRACS_WATER[0] * all_water;
            inv.elem_kg[3] += FRACS_WATER[3] * all_water;
        }
        let mut add_sparse = |id: u16, kg: f64| {
            if kg > 0.0 {
                for &(ei, f) in archetype_elem_sparse(id) {
                    inv.elem_kg[ei] += f * kg;
                }
            }
        };
        add_sparse(chem::pool::SOIL_ORGANIC, self.soil_organic_kg);
        add_sparse(self.bedrock_mat_id, self.bedrock_kg);
        add_sparse(self.surface_mat_id, self.surface_kg + self.sediment_kg);
        add_sparse(self.subsoil_mat_id, self.subsoil_kg);
        add_sparse(self.deep_ore_mat_id, self.deep_ore_mass_kg);
        add_sparse(crate::hazards::LAVA_MAT_ID, self.lava_kg);
        for &(id, kg) in &self.deposits {
            add_sparse(id, kg);
        }
        if let Some(lm) = &self.loose_matter {
            lm.add_to_inventory(inv);
        }
    }

    pub fn chemical_energy_j(&self, table: &MaterialTable) -> f64 {
        let e = |id: u16, kg: f64| kg * chem::chemical_energy_j_per_kg(&table.get(id).props);
        e(chem::pool::SOIL_ORGANIC, self.soil_organic_kg)
            + e(self.bedrock_mat_id, self.bedrock_kg)
            + e(self.surface_mat_id, self.surface_kg + self.sediment_kg)
            + e(self.subsoil_mat_id, self.subsoil_kg)
            + e(self.deep_ore_mat_id, self.deep_ore_mass_kg)
            + e(crate::hazards::LAVA_MAT_ID, self.lava_kg)
            + self.loose_matter.as_ref().map_or(0.0, |m| m.chemical_energy_j())
            + self.deposits.iter().map(|&(id, kg)| e(id, kg)).sum::<f64>()
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_f32(self.elevation_m);
        hasher.write_u16(self.bedrock_mat_id);
        hasher.write_f64(self.bedrock_kg);
        hasher.write_f32(self.soil_moisture_0_1);
        hasher.write_f32(self.soil_fertility_0_1);
        hasher.write_f64(self.standing_water_kg);
        hasher.write_f64(self.flowing_water_kg);
        hasher.write_f64(self.surface_ice_kg);
        hasher.write_f64(self.snowpack_kg);
        hasher.write_f64(self.lava_kg);
        hasher.write_f32(self.flood_depth_m);
        hasher.write_f32(self.flood_silt_bonus_0_1);
        hasher.write_f32(self.soil_acidity_0_1);
        hasher.write_f32(self.toxic_fallout_0_1);
        hasher.write_f32(self.soil_exhaustion_0_1);
        hasher.write_f32(self.crop_blight);
        hasher.write_f32(self.deforestation_0_1);
        hasher.write_f64(self.aquifer_water_kg);
        hasher.write_f64(self.soil_water_kg);
        hasher.write_f64(self.soil_organic_kg);
        hasher.write_f64(self.sediment_kg);
        hasher.write_f32(self.water_vel_x_m_s);
        hasher.write_f32(self.water_vel_y_m_s);
        hasher.write_f32(self.discharge_m3_s);
        hasher.write_f32(self.obstruction_m);
        hasher.write_f32(self.path_wear);
        hasher.write_u32(self.landings);
        hasher.write_f32(self.permeability_m_s);
        self.water_microbes.hash_into(hasher);
        hasher.write_u16(self.surface_mat_id);
        hasher.write_f64(self.surface_kg);
        hasher.write_u16(self.subsoil_mat_id);
        hasher.write_f64(self.subsoil_kg);
        hasher.write_u16(self.deep_ore_mat_id);
        hasher.write_f64(self.deep_ore_mass_kg);
        match &self.loose_matter {
            Some(lm) => {
                hasher.write_u8(1);
                lm.hash_into(hasher);
            }
            None => hasher.write_u8(0),
        }
        hasher.write_u64(self.deposits.len() as u64);
        for &(id, kg) in &self.deposits {
            hasher.write_u16(id);
            hasher.write_f64(kg);
        }
    }
}

/// Result of letting organic matter rot into a patch.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Decomposition {
    pub mat_id: u16,
    pub input_kg: f64,
    pub to_soil_kg: f64,
    pub o2_kg: f64,
    pub co2_kg: f64,
    pub h2o_kg: f64,
    pub left_kg: f64,
    pub heat_j: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorldPatch {
    pub id: PatchId,
    pub gx: u16,
    pub gy: u16,
    pub area_m2: f64,
    /// Authoritative sensible heat of ground, air, snowpack, aquifer, and water on this patch (J).
    pub heat_j: f64,
    pub air: AirState,
    pub ground: GroundState,
    pub sunlight_w_m2: f32,
    pub night_light_0_1: f32,
    pub tide_level_m: f32,
    pub active_fire_temp_k: f32,
    pub active_fire_fuel_kg: f32,
    pub forced_airflow_m_s: f32,
    pub enclosure_insulation_r: f32,
    pub enclosure_rain_shield: f32,
}

impl WorldPatch {
    /// Heat capacity (J/K): ground layer plus all water phases (liquid, flowing, snow, soil, aquifer, cloud, vapor).
    /// Keeping the same `WATER_SPECIFIC_HEAT` across all water pools guarantees exact `INV-02` conservation
    /// on infiltration, groundwater seepage, condensation, freezing, and runoff!
    pub fn heat_capacity_j_k(&self) -> f64 {
        self.area_m2 * GROUND_HEAT_CAPACITY_J_K_M2
            + chem::WATER_SPECIFIC_HEAT
                * (self.ground.standing_water_kg
                    + self.ground.flowing_water_kg
                    + self.ground.surface_ice_kg
                    + self.ground.snowpack_kg
                    + self.ground.soil_water_kg
                    + self.ground.aquifer_water_kg
                    + self.air.water_vapor_kg
                    + self.air.cloud_water_kg)
    }

    pub fn temp_k(&self) -> f64 {
        self.heat_j / self.heat_capacity_j_k()
    }

    pub fn sync(&mut self) {
        self.heat_j = self.heat_j.max(0.0);
        let t = self.temp_k();
        self.air.temp_k = (t as f32).max(2.7);
        let sat = self.air.saturation_vapor_kg(t).max(1e-9);
        self.air.humidity_0_1 = (self.air.water_vapor_kg / sat).clamp(0.0, 1.0) as f32;
        self.ground.soil_moisture_0_1 =
            (self.ground.soil_water_kg / (self.area_m2 * SOIL_WATER_CAPACITY_KG_M2)).clamp(0.0, 1.0) as f32;
        let raw_fert = (self.ground.soil_organic_kg / (self.area_m2 * FERTILE_ORGANIC_KG_M2)
            + 0.25 * f64::from(self.ground.flood_silt_bonus_0_1))
        .clamp(0.0, 1.0);
        let env_penalty = (1.0 - 0.50 * f64::from(self.ground.soil_acidity_0_1))
            * (1.0 - 0.85 * f64::from(self.ground.toxic_fallout_0_1))
            * (1.0 - 0.55 * f64::from(self.ground.soil_exhaustion_0_1));
        self.ground.soil_fertility_0_1 = (raw_fert * env_penalty).clamp(0.0, 1.0) as f32;
    }

    pub fn add_heat(&mut self, q_j: f64) {
        self.heat_j = (self.heat_j + q_j).max(0.0);
        self.sync();
    }

    pub fn water_heat_j(&self, kg: f64) -> f64 {
        kg * chem::WATER_SPECIFIC_HEAT * self.temp_k()
    }

    pub fn take_surface_water(&mut self, kg: f64) -> (f64, f64) {
        let want = kg.max(0.0);
        let from_standing = want.min(self.ground.standing_water_kg);
        let from_flowing = (want - from_standing).min(self.ground.flowing_water_kg);
        let got = from_standing + from_flowing;
        let q = self.water_heat_j(got).min(self.heat_j);
        self.ground.standing_water_kg -= from_standing;
        self.ground.flowing_water_kg -= from_flowing;
        self.heat_j -= q;
        self.sync();
        (got, q)
    }

    pub fn add_surface_water(&mut self, kg: f64, heat_j: f64) {
        self.ground.standing_water_kg += kg.max(0.0);
        self.heat_j += heat_j;
        self.sync();
    }

    pub fn add_vapor(&mut self, kg: f64, heat_j: f64) {
        self.air.water_vapor_kg += kg.max(0.0);
        self.heat_j += heat_j;
        self.sync();
    }

    pub fn chemical_energy_j(&self, table: &MaterialTable) -> f64 {
        self.ground.chemical_energy_j(table)
    }

    /// Net phase latent energy relative to liquid water (J): vapor holds `+L_v`, ice & snowpack hold `-L_f`.
    pub fn latent_energy_j(&self) -> f64 {
        self.air.water_vapor_kg * chem::WATER_LATENT_J_PER_KG
            - (self.ground.snowpack_kg + self.ground.surface_ice_kg) * chem::WATER_FUSION_J_PER_KG
    }

    pub fn stored_energy_j(&self, table: &MaterialTable) -> f64 {
        self.heat_j + self.latent_energy_j() + self.chemical_energy_j(table)
    }

    pub fn add_to_inventory(&self, inv: &mut Inventory) {
        inv.add_scaled_elements(&FRACS_O2, self.air.o2_kg);
        inv.add_scaled_elements(&FRACS_CO2, self.air.co2_kg);
        inv.add_scaled_elements(&FRACS_N2, self.air.inert_kg);
        inv.add_scaled_elements(&FRACS_WATER, self.air.water_vapor_kg + self.air.cloud_water_kg);
        inv.add_scaled_elements(&FRACS_CARBON, self.air.smoke_kg);
        self.ground.add_to_inventory(inv);
    }

    /// Decompose a 24-element [`MatterSample`] directly into the patch soil/atmosphere conserving
    /// all 24 elements and Hess enthalpy (`0 µg`, `0 µJ`).
    pub fn decompose_sample(&mut self, sample: &MatterSample) {
        if sample.total_kg() <= 0.0 {
            return;
        }
        let mut s = *sample;
        let ex = soc_matter::gibbs::step_oxidation(&mut s, self.air.o2_kg * 0.5, 0.5);
        if ex.kind.is_some() {
            self.air.o2_kg = (self.air.o2_kg + ex.delta_o2_kg).max(0.0);
            self.air.co2_kg += ex.delta_co2_kg;
            self.ground.soil_water_kg += ex.delta_h2o_kg;
            self.air.inert_kg += ex.delta_n2_kg;
            self.heat_j += ex.heat_released_j;
        }
        if s.total_kg() > 1e-12 {
            self.ground.add_loose_matter(&s);
        }
        self.sync();
    }

    /// Legacy archetype decomposition helper (conserves exact mass & energy via Thornton oxidation).
    pub fn decompose(&mut self, mat_id: u16, kg: f64, table: &MaterialTable) -> Decomposition {
        let mut d = Decomposition {
            mat_id,
            input_kg: kg.max(0.0),
            ..Decomposition::default()
        };
        if d.input_kg <= 0.0 {
            return d;
        }
        let e_x = chem::chemical_energy_j_per_kg(&table.get(mat_id).props);
        let e_soil = chem::chemical_energy_j_per_kg(&table.get(chem::pool::SOIL_ORGANIC).props);
        if e_x <= 0.0 || mat_id == chem::pool::SOIL_ORGANIC || e_soil <= 0.0 {
            d.left_kg = d.input_kg;
            self.ground.add_deposit(mat_id, d.left_kg);
            return d;
        }
        let per_kg_to_soil = (0.5 * e_x / e_soil).min(1.0);
        let per_kg_heat = e_x - per_kg_to_soil * e_soil;
        let per_kg_o2 = per_kg_heat / chem::THORNTON_J_PER_KG_O2;
        let o2_cap = self.air.o2_kg * 0.5;
        let rot_kg = if per_kg_o2 > 0.0 { d.input_kg.min(o2_cap / per_kg_o2) } else { d.input_kg };
        d.to_soil_kg = rot_kg * per_kg_to_soil;
        d.heat_j = rot_kg * per_kg_heat;
        d.o2_kg = rot_kg * per_kg_o2;
        let products = rot_kg - d.to_soil_kg + d.o2_kg;
        d.co2_kg = products * chem::CO2_PRODUCT_SHARE;
        d.h2o_kg = products - d.co2_kg;
        d.left_kg = d.input_kg - rot_kg;
        self.air.o2_kg -= d.o2_kg;
        self.air.co2_kg += d.co2_kg;
        self.ground.soil_water_kg += d.h2o_kg;
        self.ground.soil_organic_kg += d.to_soil_kg;
        if d.left_kg > 0.0 {
            self.ground.add_deposit(mat_id, d.left_kg);
        }
        self.heat_j += d.heat_j;
        self.sync();
        d
    }

    pub fn is_valid(&self) -> bool {
        self.air.is_valid()
            && self.ground.is_valid()
            && self.area_m2.is_finite()
            && self.area_m2 > 0.0
            && self.heat_j.is_finite()
            && self.heat_j >= 0.0
            && self.sunlight_w_m2.is_finite()
            && self.sunlight_w_m2 >= 0.0
            && self.night_light_0_1.is_finite()
            && self.tide_level_m.is_finite()
            && self.active_fire_temp_k.is_finite()
            && self.active_fire_temp_k >= 0.0
            && self.active_fire_fuel_kg.is_finite()
            && self.active_fire_fuel_kg >= 0.0
            && self.forced_airflow_m_s.is_finite()
            && self.forced_airflow_m_s >= 0.0
            && self.enclosure_insulation_r.is_finite()
            && self.enclosure_insulation_r >= 0.0
            && self.enclosure_rain_shield.is_finite()
            && (0.0..=1.0).contains(&self.enclosure_rain_shield)
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u64(self.id.raw());
        hasher.write_u16(self.gx);
        hasher.write_u16(self.gy);
        hasher.write_f64(self.area_m2);
        hasher.write_f64(self.heat_j);
        self.air.hash_into(hasher);
        self.ground.hash_into(hasher);
        hasher.write_f32(self.sunlight_w_m2);
        hasher.write_f32(self.night_light_0_1);
        hasher.write_f32(self.tide_level_m);
        hasher.write_f32(self.active_fire_temp_k);
        hasher.write_f32(self.active_fire_fuel_kg);
        hasher.write_f32(self.forced_airflow_m_s);
        hasher.write_f32(self.enclosure_insulation_r);
        hasher.write_f32(self.enclosure_rain_shield);
    }
}
