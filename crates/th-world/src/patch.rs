use serde::{Deserialize, Serialize};
use th_core::{CanonicalHasher, PatchId};

/// Per-patch air & weather state (PRD 4.1 & Subsystem B).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AirState {
    pub o2_kg: f32,
    pub co2_kg: f32,
    pub water_vapor_kg: f64,
    pub smoke_kg: f32,
    pub pressure_pa: f32,
    pub temp_k: f32,
    pub humidity_0_1: f32,
    pub wind_x_m_s: f32,
    pub wind_y_m_s: f32,
    pub rain_mm_hr: f32,
    pub snow_mm_hr: f32,
}

impl AirState {
    pub fn is_valid(&self) -> bool {
        self.o2_kg.is_finite()
            && self.o2_kg >= 0.0
            && self.co2_kg.is_finite()
            && self.co2_kg >= 0.0
            && self.water_vapor_kg.is_finite()
            && self.water_vapor_kg >= 0.0
            && self.smoke_kg.is_finite()
            && self.smoke_kg >= 0.0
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
    }

    pub fn wind_speed_m_s(&self) -> f32 {
        (self.wind_x_m_s * self.wind_x_m_s + self.wind_y_m_s * self.wind_y_m_s).sqrt()
    }

    /// Boiling point of water scales with local atmospheric pressure (PRD 5.3 Subsystem B).
    pub fn water_boiling_point_k(&self) -> f32 {
        let ratio = (self.pressure_pa / 101_325.0).clamp(0.2, 5.0);
        373.15 + 28.0 * ratio.ln()
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_f32(self.o2_kg);
        hasher.write_f32(self.co2_kg);
        hasher.write_f64(self.water_vapor_kg);
        hasher.write_f32(self.smoke_kg);
        hasher.write_f32(self.pressure_pa);
        hasher.write_f32(self.temp_k);
        hasher.write_f32(self.humidity_0_1);
        hasher.write_f32(self.wind_x_m_s);
        hasher.write_f32(self.wind_y_m_s);
        hasher.write_f32(self.rain_mm_hr);
        hasher.write_f32(self.snow_mm_hr);
    }
}

/// Per-patch ground, water, and mineral deposit state (PRD 4.1 & Subsystem C).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GroundState {
    pub elevation_m: f32,
    pub soil_moisture_0_1: f32,
    pub soil_fertility_0_1: f32,
    pub standing_water_kg: f64,
    pub flowing_water_kg: f32,
    /// 0.0 = clean water, 1.0 = heavily pathogen-laden foul water.
    pub water_foulness_0_1: f32,
    /// Raw material ID exposed at surface (layer 0), e.g., Flint, Clay, Quartz Sand, Limestone.
    pub surface_mat_id: u16,
    /// Raw material ID in subsoil (layer -1).
    pub subsoil_mat_id: u16,
    /// Raw ore/mineral ID in deep rock (layer -2), e.g., Malachite, Hematite, Magnetite, Coal.
    pub deep_ore_mat_id: u16,
    pub deep_ore_mass_kg: f32,
}

impl GroundState {
    pub fn is_valid(&self) -> bool {
        self.elevation_m.is_finite()
            && self.soil_moisture_0_1.is_finite()
            && (0.0..=1.0).contains(&self.soil_moisture_0_1)
            && self.soil_fertility_0_1.is_finite()
            && (0.0..=1.0).contains(&self.soil_fertility_0_1)
            && self.standing_water_kg.is_finite()
            && self.standing_water_kg >= 0.0
            && self.flowing_water_kg.is_finite()
            && self.flowing_water_kg >= 0.0
            && self.water_foulness_0_1.is_finite()
            && (0.0..=1.0).contains(&self.water_foulness_0_1)
            && (1..=200).contains(&self.surface_mat_id)
            && (1..=200).contains(&self.subsoil_mat_id)
            && (1..=200).contains(&self.deep_ore_mat_id)
            && self.deep_ore_mass_kg.is_finite()
            && self.deep_ore_mass_kg >= 0.0
    }

    pub fn total_water_kg(&self) -> f64 {
        self.standing_water_kg + f64::from(self.flowing_water_kg)
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_f32(self.elevation_m);
        hasher.write_f32(self.soil_moisture_0_1);
        hasher.write_f32(self.soil_fertility_0_1);
        hasher.write_f64(self.standing_water_kg);
        hasher.write_f32(self.flowing_water_kg);
        hasher.write_f32(self.water_foulness_0_1);
        hasher.write_u16(self.surface_mat_id);
        hasher.write_u16(self.subsoil_mat_id);
        hasher.write_u16(self.deep_ore_mat_id);
        hasher.write_f32(self.deep_ore_mass_kg);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WorldPatch {
    pub id: PatchId,
    pub gx: u16,
    pub gy: u16,
    pub air: AirState,
    pub ground: GroundState,
    pub sunlight_w_m2: f32,
    pub night_light_0_1: f32,
    pub tide_level_m: f32,
    /// Active hearth/fire temperature on this patch (0.0 if no active combustion).
    pub active_fire_temp_k: f32,
    /// Remaining fuel mass in active fire (kg).
    pub active_fire_fuel_kg: f32,
    /// Forced airflow velocity (bellows/tuyere/wind channel) boosting fire heat.
    pub forced_airflow_m_s: f32,
    /// Enclosure insulation present on this patch (from built assemblies).
    pub enclosure_insulation_r: f32,
    /// Enclosure rain shield [0..1] present on this patch.
    pub enclosure_rain_shield: f32,
}

impl WorldPatch {
    pub fn is_valid(&self) -> bool {
        self.air.is_valid()
            && self.ground.is_valid()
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
