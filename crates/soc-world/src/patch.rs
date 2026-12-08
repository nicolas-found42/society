use serde::{Deserialize, Serialize};
use soc_core::{CanonicalHasher, Inventory, PatchId};
use soc_matter::{MaterialTable, chem};

/// Heat capacity of the ground layer and air column per square meter (J/K/m^2): roughly the top
/// meter of soil plus the boundary-layer air above it.
pub const GROUND_HEAT_CAPACITY_J_K_M2: f64 = 2.0e6;
/// Boundary-layer air mass per square meter (kg/m^2): about ten meters of air.
pub const AIR_COLUMN_KG_M2: f64 = 12.0;
/// Soil water a square meter of topsoil holds at field capacity (kg/m^2).
pub const SOIL_WATER_CAPACITY_KG_M2: f64 = 30.0;
/// Soil organic matter per square meter that counts as fully fertile (kg/m^2).
pub const FERTILE_ORGANIC_KG_M2: f64 = 5.0;

/// Saturation vapor pressure over liquid water (Pa), Tetens formula with 0.5 K precomputed LUT
/// over [180, 400] K for fast bit-deterministic evaluation without per-patch `libm::exp()`.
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

/// Per-patch air & weather state (PRD 4.1 & Subsystem B). Gas masses are authoritative;
/// `temp_k` and `humidity_0_1` are derived from the patch heat and vapor stores.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AirState {
    pub o2_kg: f64,
    pub co2_kg: f64,
    /// Nitrogen and other inert gases (material 25).
    pub inert_kg: f64,
    pub water_vapor_kg: f64,
    /// Airborne soot (material 56).
    pub smoke_kg: f64,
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
        [self.o2_kg, self.co2_kg, self.inert_kg, self.water_vapor_kg, self.smoke_kg]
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
    }

    pub fn wind_speed_m_s(&self) -> f32 {
        (self.wind_x_m_s * self.wind_x_m_s + self.wind_y_m_s * self.wind_y_m_s).sqrt()
    }

    /// Total gas mass of the column (kg).
    pub fn gas_kg(&self) -> f64 {
        self.o2_kg + self.co2_kg + self.inert_kg + self.water_vapor_kg + self.smoke_kg
    }

    /// Oxygen mass fraction of the column.
    pub fn o2_fraction(&self) -> f64 {
        self.o2_kg / self.gas_kg().max(1e-9)
    }

    /// Boiling point of water scales with local atmospheric pressure (PRD 5.3 Subsystem B).
    pub fn water_boiling_point_k(&self) -> f32 {
        let ratio = (self.pressure_pa / 101_325.0).clamp(0.2, 5.0);
        373.15 + 28.0 * ratio.ln()
    }

    /// Vapor mass the column can hold at `temp_k` before it condenses (kg).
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
        hasher.write_f64(self.smoke_kg);
        hasher.write_f32(self.pressure_pa);
        hasher.write_f32(self.temp_k);
        hasher.write_f32(self.humidity_0_1);
        hasher.write_f32(self.wind_x_m_s);
        hasher.write_f32(self.wind_y_m_s);
        hasher.write_f32(self.rain_mm_hr);
        hasher.write_f32(self.snow_mm_hr);
    }
}

/// Per-patch ground, water, and mineral deposit state (PRD 4.1 & Subsystem C). Every mass here is
/// authoritative; `soil_moisture_0_1` and `soil_fertility_0_1` are derived.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroundState {
    pub elevation_m: f32,
    /// Derived: soil water over field capacity.
    pub soil_moisture_0_1: f32,
    /// Derived: soil organic matter over the fertile reference.
    pub soil_fertility_0_1: f32,
    pub standing_water_kg: f64,
    pub flowing_water_kg: f64,
    pub soil_water_kg: f64,
    /// Organic matter in the soil (material 30).
    pub soil_organic_kg: f64,
    /// 0.0 = clean water, 1.0 = heavily pathogen-laden foul water.
    pub water_foulness_0_1: f32,
    /// Raw material exposed at surface (layer 0), e.g., Flint, Clay, Quartz Sand, Limestone.
    pub surface_mat_id: u16,
    pub surface_kg: f64,
    /// Raw material in subsoil (layer -1).
    pub subsoil_mat_id: u16,
    pub subsoil_kg: f64,
    /// Raw ore/mineral in deep rock (layer -2), e.g., Malachite, Hematite, Magnetite, Coal.
    pub deep_ore_mat_id: u16,
    pub deep_ore_mass_kg: f64,
    /// Loose matter left on the ground: litter, ash, dropped stone, settled soot (by material).
    pub deposits: Vec<(u16, f64)>,
}

impl GroundState {
    pub fn is_valid(&self) -> bool {
        self.elevation_m.is_finite()
            && self.soil_moisture_0_1.is_finite()
            && (0.0..=1.0).contains(&self.soil_moisture_0_1)
            && self.soil_fertility_0_1.is_finite()
            && (0.0..=1.0).contains(&self.soil_fertility_0_1)
            && [
                self.standing_water_kg,
                self.flowing_water_kg,
                self.soil_water_kg,
                self.soil_organic_kg,
                self.surface_kg,
                self.subsoil_kg,
                self.deep_ore_mass_kg,
            ]
            .iter()
            .all(|v| v.is_finite() && *v >= 0.0)
            && self.deposits.iter().all(|(id, kg)| (1..=200).contains(id) && kg.is_finite() && *kg >= 0.0)
            && self.water_foulness_0_1.is_finite()
            && (0.0..=1.0).contains(&self.water_foulness_0_1)
            && (1..=200).contains(&self.surface_mat_id)
            && (1..=200).contains(&self.subsoil_mat_id)
            && (1..=200).contains(&self.deep_ore_mat_id)
    }

    /// Liquid water available on the surface (kg).
    pub fn total_water_kg(&self) -> f64 {
        self.standing_water_kg + self.flowing_water_kg
    }

    /// Loose deposit of `mat_id` (kg).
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

    /// Remove up to `kg` of loose `mat_id`; returns the mass removed.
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

    /// Mass of `mat_id` reachable by hand: loose deposits first, then the surface layer.
    pub fn gatherable_kg(&self, mat_id: u16) -> f64 {
        self.deposit_kg(mat_id) + if self.surface_mat_id == mat_id { self.surface_kg } else { 0.0 }
    }

    /// Remove up to `kg` of `mat_id` from loose deposits, then the surface layer.
    pub fn gather(&mut self, mat_id: u16, kg: f64) -> f64 {
        let mut got = self.take_deposit(mat_id, kg);
        if got < kg && self.surface_mat_id == mat_id {
            let s = (kg - got).min(self.surface_kg);
            self.surface_kg -= s;
            got += s;
        }
        got
    }

    /// Remove up to `kg` of `mat_id` by digging (subsoil and deep layers).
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
        inv.add(chem::pool::WATER, self.standing_water_kg + self.flowing_water_kg + self.soil_water_kg);
        inv.add(chem::pool::SOIL_ORGANIC, self.soil_organic_kg);
        inv.add(self.surface_mat_id, self.surface_kg);
        inv.add(self.subsoil_mat_id, self.subsoil_kg);
        inv.add(self.deep_ore_mat_id, self.deep_ore_mass_kg);
        for &(id, kg) in &self.deposits {
            inv.add(id, kg);
        }
    }

    /// Chemical energy held by soil organic matter and fuel-bearing deposits (J).
    pub fn chemical_energy_j(&self, table: &MaterialTable) -> f64 {
        let e = |id: u16, kg: f64| kg * chem::chemical_energy_j_per_kg(&table.get(id).props);
        e(chem::pool::SOIL_ORGANIC, self.soil_organic_kg)
            + e(self.surface_mat_id, self.surface_kg)
            + e(self.subsoil_mat_id, self.subsoil_kg)
            + e(self.deep_ore_mat_id, self.deep_ore_mass_kg)
            + self.deposits.iter().map(|&(id, kg)| e(id, kg)).sum::<f64>()
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_f32(self.elevation_m);
        hasher.write_f32(self.soil_moisture_0_1);
        hasher.write_f32(self.soil_fertility_0_1);
        hasher.write_f64(self.standing_water_kg);
        hasher.write_f64(self.flowing_water_kg);
        hasher.write_f64(self.soil_water_kg);
        hasher.write_f64(self.soil_organic_kg);
        hasher.write_f32(self.water_foulness_0_1);
        hasher.write_u16(self.surface_mat_id);
        hasher.write_f64(self.surface_kg);
        hasher.write_u16(self.subsoil_mat_id);
        hasher.write_f64(self.subsoil_kg);
        hasher.write_u16(self.deep_ore_mat_id);
        hasher.write_f64(self.deep_ore_mass_kg);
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
    /// Matter left undecomposed as a loose deposit (inert matter, or oxygen-starved).
    pub left_kg: f64,
    pub heat_j: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorldPatch {
    pub id: PatchId,
    pub gx: u16,
    pub gy: u16,
    pub area_m2: f64,
    /// Authoritative sensible heat of ground, air and water on this patch (J).
    pub heat_j: f64,
    pub air: AirState,
    pub ground: GroundState,
    pub sunlight_w_m2: f32,
    pub night_light_0_1: f32,
    pub tide_level_m: f32,
    /// Derived each step: hottest burning object on this patch (0.0 if nothing burns).
    pub active_fire_temp_k: f32,
    /// Derived each step: fuel mass in burning objects on this patch (kg).
    pub active_fire_fuel_kg: f32,
    /// Derived each step: forced airflow (bellows, tuyere) driven by people this step.
    pub forced_airflow_m_s: f32,
    /// Derived each step: insulation of built enclosures on this patch.
    pub enclosure_insulation_r: f32,
    /// Derived each step: rain shield [0..1] of built enclosures on this patch.
    pub enclosure_rain_shield: f32,
}

impl WorldPatch {
    /// Heat capacity (J/K): ground layer plus all water and vapor on the patch.
    pub fn heat_capacity_j_k(&self) -> f64 {
        self.area_m2 * GROUND_HEAT_CAPACITY_J_K_M2
            + chem::WATER_SPECIFIC_HEAT
                * (self.ground.standing_water_kg
                    + self.ground.flowing_water_kg
                    + self.ground.soil_water_kg
                    + self.air.water_vapor_kg)
    }

    pub fn temp_k(&self) -> f64 {
        self.heat_j / self.heat_capacity_j_k()
    }

    /// Refresh derived fields from authoritative stores.
    pub fn sync(&mut self) {
        self.heat_j = self.heat_j.max(0.0);
        let t = self.temp_k();
        self.air.temp_k = (t as f32).max(2.7);
        let sat = self.air.saturation_vapor_kg(t).max(1e-9);
        self.air.humidity_0_1 = (self.air.water_vapor_kg / sat).clamp(0.0, 1.0) as f32;
        self.ground.soil_moisture_0_1 =
            (self.ground.soil_water_kg / (self.area_m2 * SOIL_WATER_CAPACITY_KG_M2)).clamp(0.0, 1.0) as f32;
        self.ground.soil_fertility_0_1 =
            (self.ground.soil_organic_kg / (self.area_m2 * FERTILE_ORGANIC_KG_M2)).clamp(0.0, 1.0) as f32;
    }

    pub fn add_heat(&mut self, q_j: f64) {
        self.heat_j = (self.heat_j + q_j).max(0.0);
        self.sync();
    }

    /// Sensible heat carried by `kg` of water at this patch's temperature (J).
    pub fn water_heat_j(&self, kg: f64) -> f64 {
        kg * chem::WATER_SPECIFIC_HEAT * self.temp_k()
    }

    /// Take up to `kg` of liquid surface water (standing first, then flowing) with its heat.
    /// Returns (kg, heat_j).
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

    /// Add liquid water (kg) with the heat it carries (J) to standing water.
    pub fn add_surface_water(&mut self, kg: f64, heat_j: f64) {
        self.ground.standing_water_kg += kg.max(0.0);
        self.heat_j += heat_j;
        self.sync();
    }

    /// Release water vapor (kg) into the air with its sensible heat; the caller has already
    /// removed the latent heat from wherever the water evaporated.
    pub fn add_vapor(&mut self, kg: f64, heat_j: f64) {
        self.air.water_vapor_kg += kg.max(0.0);
        self.heat_j += heat_j;
        self.sync();
    }

    /// Chemical energy held in this patch's soil and deposits (J).
    pub fn chemical_energy_j(&self, table: &MaterialTable) -> f64 {
        self.ground.chemical_energy_j(table)
    }

    /// Latent heat held by the patch's water vapor (J).
    pub fn latent_energy_j(&self) -> f64 {
        self.air.water_vapor_kg * chem::WATER_LATENT_J_PER_KG
    }

    pub fn stored_energy_j(&self, table: &MaterialTable) -> f64 {
        self.heat_j + self.latent_energy_j() + self.chemical_energy_j(table)
    }

    pub fn add_to_inventory(&self, inv: &mut Inventory) {
        inv.add(chem::pool::OXYGEN, self.air.o2_kg);
        inv.add(chem::pool::CARBON_DIOXIDE, self.air.co2_kg);
        inv.add(chem::pool::AIR_BULK, self.air.inert_kg);
        inv.add(chem::pool::WATER, self.air.water_vapor_kg);
        inv.add(chem::pool::SOOT, self.air.smoke_kg);
        self.ground.add_to_inventory(inv);
    }

    /// Rot `kg` of `mat_id` into this patch: part becomes soil organic matter, the rest is
    /// oxidized with the patch's own oxygen (Thornton's rule) into CO2 and soil water. Inert matter
    /// (no chemical energy) and anything the air cannot oxidize stays as a loose deposit.
    /// The caller books the returned reaction in the mass ledger.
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
        // Oxygen available limits how much can rot this time.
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
