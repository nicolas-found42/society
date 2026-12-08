use crate::patch::{AIR_COLUMN_KG_M2, AirState, FERTILE_ORGANIC_KG_M2, GroundState, SOIL_WATER_CAPACITY_KG_M2, WorldPatch};
use crate::sky::SkyState;
use serde::{Deserialize, Serialize};
use th_core::{CanonicalHasher, ClimatePreset, Inventory, PatchId, SplitMix64};
use th_materials::{MaterialTable, chem};

/// Coarse planetary cell (64 x 32 covering the whole planet, PRD 3.1 / OQ-15).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CoarseCell {
    pub lon_idx: u8,
    pub lat_idx: u8,
    pub elevation_m: f32,
    pub mean_temp_k: f32,
    pub humidity_0_1: f32,
    pub ore_province_mat_id: u16,
    pub population_count: u32,
}

impl CoarseCell {
    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u8(self.lon_idx);
        hasher.write_u8(self.lat_idx);
        hasher.write_f32(self.elevation_m);
        hasher.write_f32(self.mean_temp_k);
        hasher.write_f32(self.humidity_0_1);
        hasher.write_u16(self.ore_province_mat_id);
        hasher.write_u32(self.population_count);
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CoarsePlanet {
    pub width: u8,
    pub height: u8,
    pub cells: Vec<CoarseCell>,
}

impl CoarsePlanet {
    pub fn generate(rng: &mut SplitMix64) -> Self {
        let width = 64u8;
        let height = 32u8;
        let ore_candidates = [61u16, 62, 63, 64, 66, 67, 72, 73, 57];
        let mut cells = Vec::with_capacity((width as usize) * (height as usize));
        for y in 0..height {
            let lat_norm = ((f32::from(y) + 0.5) / f32::from(height) - 0.5) * 2.0; // -1..1
            let base_temp = 302.0 - 42.0 * lat_norm.abs();
            for x in 0..width {
                let elev = rng.range_f32(-200.0, 1400.0);
                let hum = rng.range_f32(0.25, 0.85);
                let ore = ore_candidates[rng.next_usize(ore_candidates.len())];
                cells.push(CoarseCell {
                    lon_idx: x,
                    lat_idx: y,
                    elevation_m: elev,
                    mean_temp_k: base_temp - (elev.max(0.0) * 0.0065),
                    humidity_0_1: hum,
                    ore_province_mat_id: ore,
                    population_count: 0,
                });
            }
        }
        Self {
            width,
            height,
            cells,
        }
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u8(self.width);
        hasher.write_u8(self.height);
        for c in &self.cells {
            c.hash_into(hasher);
        }
    }
}

/// Water, energy, and gas exchanged with the world outside the fine region during one step.
/// Positive values entered the region.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct EnvFlux {
    pub solar_in_j: f64,
    pub radiation_out_j: f64,
    pub boundary_energy_j: f64,
    pub water_kg: f64,
    pub o2_kg: f64,
    pub co2_kg: f64,
    pub soot_kg: f64,
}

impl EnvFlux {
    /// Boundary mass terms as (material, kg) pairs.
    pub fn mass_terms(&self) -> [(u16, f64); 4] {
        [
            (chem::pool::WATER, self.water_kg),
            (chem::pool::OXYGEN, self.o2_kg),
            (chem::pool::CARBON_DIOXIDE, self.co2_kg),
            (chem::pool::SOOT, self.soot_kg),
        ]
    }
}

/// Sky-facing heat loss coefficient (W/m^2/K) linearizing net long-wave exchange.
const SKY_COUPLING_W_M2_K: f64 = 25.0;
/// Fraction of sunlight the ground absorbs (1 - albedo).
const SOLAR_ABSORPTANCE: f64 = 0.7;
/// Oxygen and carbon dioxide mass fractions of the open atmosphere.
const O2_MASS_FRACTION: f64 = 0.2314;
const CO2_MASS_FRACTION: f64 = 0.0006;
/// River speed through the region (m/s).
const RIVER_SPEED_M_S: f64 = 0.15;

/// Active fine-detail region where humans live and act (PRD 3.1 / OQ-15).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FineRegion {
    pub size: u16,
    pub patch_size_m: f64,
    pub latitude_deg: f64,
    pub climate: ClimatePreset,
    pub patches: Vec<WorldPatch>,
    /// Downstream patch index of each river patch (`-1` = leaves the region, `-2` = not river).
    pub river_next: Vec<i32>,
    /// Steady river discharge entering at each source patch (kg held at equilibrium).
    pub river_source_kg: Vec<(u32, f64)>,
    /// Running mean of absorbed sunlight (W/m^2) over a few days.
    pub solar_mean_w_m2: f64,
    /// Regional storminess [0..1] driven by the weather stream.
    pub storm_0_1: f32,
    /// Cumulative solar energy absorbed (J) for INV-02 accounting.
    pub cumulative_solar_in_j: f64,
    /// Cumulative thermal radiation emitted (J) for INV-02 accounting.
    pub cumulative_radiation_out_j: f64,
    /// Cumulative energy carried in by water, vapor and rain across the region edge (J).
    pub cumulative_boundary_j: f64,
}

impl FineRegion {
    pub fn generate(
        size: u16,
        patch_size_m: f64,
        climate: ClimatePreset,
        resource_richness: f32,
        rng: &mut SplitMix64,
    ) -> Self {
        let (latitude_deg, mean_temp_k, _amp, base_hum, rain_scale) = climate.climate_params();
        let n = size as usize;
        let mut patches = Vec::with_capacity(n * n);
        let center = (n as f32) * 0.5;
        let area = patch_size_m * patch_size_m;
        let table = MaterialTable::builtin().expect("builtin material table");

        // Raw surface & deep materials ONLY (OQ-19): never spawn made materials!
        let surface_rocks = [1u16, 2, 3, 4, 5, 6, 7, 8, 16, 18]; // flint, obsidian, basalt, granite, sandstone, limestone, slate, wet clay, quartz sand, soapstone
        let deep_ores = [61u16, 62, 63, 64, 66, 67, 72, 73, 57, 79]; // malachite, cassiterite, hematite, magnetite, sphalerite, bauxite, sulfur, halite, coal, spodumene
        let mut river_x_of_row = vec![0usize; n];

        for gy in 0..size {
            let fy = f32::from(gy);
            let river_x = center + 4.0 * ((fy * 0.14).sin());
            river_x_of_row[gy as usize] = (river_x.round().max(0.0) as usize).min(n.saturating_sub(1));
            for gx in 0..size {
                let id = PatchId::new((u64::from(gy)) * (u64::from(size)) + u64::from(gx));
                let fx = f32::from(gx);

                // River channel meandering near center-x so clean/flowing water exists naturally.
                let dist_river = (fx - river_x).abs();
                let is_river = dist_river < 1.8;

                // Gentle hills rising away from the river valley.
                let valley_slope = (dist_river * 1.4).min(60.0);
                let hill_wave = 12.0 * ((fx * 0.12).sin() * (fy * 0.11).cos());
                let elevation_m = if is_river {
                    10.0 - (fy * 0.05) // gentle downhill slope toward the south edge
                } else {
                    14.0 + valley_slope + hill_wave + rng.range_f32(-1.5, 1.5)
                };

                // Barometric pressure falls with elevation.
                let pressure_pa = 101_325.0 * (-elevation_m / 8500.0).exp();
                let local_temp = f64::from(mean_temp_k - elevation_m * 0.0065 + rng.range_f32(-0.8, 0.8)).max(200.0);
                let air_mass_kg = area * AIR_COLUMN_KG_M2;

                // Exposed surface material: clay & quartz sand near river, flint/stone on ridges.
                let surface_mat_id = if dist_river < 3.5 {
                    if rng.next_f32() < 0.55 { 8 } else { 16 } // Raw Wet Clay or Quartz Sand
                } else if elevation_m > 35.0 && rng.next_f32() < 0.4 {
                    if rng.next_f32() < 0.65 { 1 } else { 2 } // Flint or Obsidian
                } else {
                    surface_rocks[rng.next_usize(surface_rocks.len())]
                };
                let subsoil_mat_id = if dist_river < 5.0 { 8 } else { 6 }; // Clay or Limestone
                let deep_ore_mat_id = deep_ores[rng.next_usize(deep_ores.len())];
                let deep_ore_mass_kg = f64::from((200.0 + rng.range_f32(50.0, 600.0)) * resource_richness);
                // Loose surface layer within reach: about 2 cm of the exposed material.
                let surface_density = f64::from(table.get(surface_mat_id).props.density_g_cm3) * 1000.0;
                let surface_kg = area * 0.02 * surface_density * f64::from(resource_richness).clamp(0.2, 3.0);
                let subsoil_density = f64::from(table.get(subsoil_mat_id).props.density_g_cm3) * 1000.0;
                let subsoil_kg = area * 0.5 * subsoil_density;

                let standing_water_kg = if is_river {
                    area * 400.0 * f64::from(rain_scale)
                } else if dist_river < 3.0 {
                    area * 8.0 * f64::from(rain_scale)
                } else {
                    0.0
                };
                let flowing_water_kg = if is_river { area * 180.0 * f64::from(rain_scale) } else { 0.0 };
                // Flowing river water is clean; stagnant pools are fouler.
                let water_foulness_0_1 = if is_river {
                    rng.range_f32(0.02, 0.12)
                } else {
                    rng.range_f32(0.35, 0.75)
                };

                let soil_moisture = if dist_river < 4.0 {
                    (0.75 * rain_scale).clamp(0.15, 0.98)
                } else {
                    (base_hum * 0.85 * rain_scale).clamp(0.08, 0.90)
                };
                let soil_fertility =
                    ((0.65 - (elevation_m - 15.0).max(0.0) * 0.008) * resource_richness).clamp(0.1, 1.0);

                let o2_kg = air_mass_kg * O2_MASS_FRACTION;
                let co2_kg = air_mass_kg * CO2_MASS_FRACTION;
                let inert_kg = air_mass_kg - o2_kg - co2_kg;
                let mut patch = WorldPatch {
                    id,
                    gx,
                    gy,
                    area_m2: area,
                    heat_j: 0.0,
                    air: AirState {
                        o2_kg,
                        co2_kg,
                        inert_kg,
                        water_vapor_kg: 0.0,
                        smoke_kg: 0.0,
                        pressure_pa,
                        temp_k: local_temp as f32,
                        humidity_0_1: base_hum,
                        wind_x_m_s: rng.range_f32(-1.5, 1.5),
                        wind_y_m_s: rng.range_f32(-1.5, 1.5),
                        rain_mm_hr: 0.0,
                        snow_mm_hr: 0.0,
                    },
                    ground: GroundState {
                        elevation_m,
                        soil_moisture_0_1: soil_moisture,
                        soil_fertility_0_1: soil_fertility,
                        standing_water_kg,
                        flowing_water_kg,
                        soil_water_kg: f64::from(soil_moisture) * area * SOIL_WATER_CAPACITY_KG_M2,
                        soil_organic_kg: f64::from(soil_fertility) * area * FERTILE_ORGANIC_KG_M2,
                        water_foulness_0_1,
                        surface_mat_id,
                        surface_kg,
                        subsoil_mat_id,
                        subsoil_kg,
                        deep_ore_mat_id,
                        deep_ore_mass_kg,
                        deposits: Vec::new(),
                    },
                    sunlight_w_m2: 0.0,
                    night_light_0_1: 0.0,
                    tide_level_m: 0.0,
                    active_fire_temp_k: 0.0,
                    active_fire_fuel_kg: 0.0,
                    forced_airflow_m_s: 0.0,
                    enclosure_insulation_r: 0.0,
                    enclosure_rain_shield: 0.0,
                };
                patch.air.water_vapor_kg = patch.air.saturation_vapor_kg(local_temp) * f64::from(base_hum);
                patch.heat_j = patch.heat_capacity_j_k() * local_temp;
                patch.sync();
                patches.push(patch);
            }
        }

        // River routing: each river patch drains to the river patch one row south.
        let mut river_next = vec![-2i32; n * n];
        let mut river_source_kg = Vec::new();
        for gy in 0..n {
            for gx in 0..n {
                let i = gy * n + gx;
                if patches[i].ground.flowing_water_kg <= 0.0 {
                    continue;
                }
                if gy + 1 >= n {
                    river_next[i] = -1;
                    continue;
                }
                let target_x = river_x_of_row[gy + 1];
                let step_x = if target_x > gx {
                    gx + 1
                } else if target_x < gx {
                    gx - 1
                } else {
                    gx
                };
                let j = (gy + 1) * n + step_x;
                river_next[i] = if patches[j].ground.flowing_water_kg > 0.0 { j as i32 } else { -1 };
            }
        }
        // Source patches: river patches that no other river patch drains into.
        let mut fed = vec![false; n * n];
        for &nx in &river_next {
            if nx >= 0 {
                fed[nx as usize] = true;
            }
        }
        for (i, &nx) in river_next.iter().enumerate() {
            if nx != -2 && !fed[i] {
                river_source_kg.push((i as u32, patches[i].ground.flowing_water_kg));
            }
        }

        Self {
            size,
            patch_size_m,
            latitude_deg,
            climate,
            patches,
            river_next,
            river_source_kg,
            solar_mean_w_m2: SOLAR_ABSORPTANCE * 600.0 / std::f64::consts::PI,
            storm_0_1: 0.35,
            cumulative_solar_in_j: 0.0,
            cumulative_radiation_out_j: 0.0,
            cumulative_boundary_j: 0.0,
        }
    }

    #[inline]
    pub fn patch_index(&self, gx: u16, gy: u16) -> usize {
        (gy as usize) * (self.size as usize) + (gx as usize)
    }

    #[inline]
    pub fn world_to_grid(&self, x_m: f64, y_m: f64) -> (u16, u16) {
        let max_i = (self.size - 1) as i64;
        let gx = ((x_m / self.patch_size_m).floor() as i64).clamp(0, max_i) as u16;
        let gy = ((y_m / self.patch_size_m).floor() as i64).clamp(0, max_i) as u16;
        (gx, gy)
    }

    #[inline]
    pub fn patch_index_at_pos(&self, x_m: f64, y_m: f64) -> usize {
        let (gx, gy) = self.world_to_grid(x_m, y_m);
        self.patch_index(gx, gy)
    }

    #[inline]
    pub fn patch_at_pos(&self, x_m: f64, y_m: f64) -> &WorldPatch {
        &self.patches[self.patch_index_at_pos(x_m, y_m)]
    }

    #[inline]
    pub fn patch_at_pos_mut(&mut self, x_m: f64, y_m: f64) -> &mut WorldPatch {
        let idx = self.patch_index_at_pos(x_m, y_m);
        &mut self.patches[idx]
    }

    /// Kinetic power crossing the portion of a river reach intercepted by a surface.
    pub fn river_power_w(&self, patch: usize, intercepted_area_m2: f64) -> f64 {
        if self.river_next[patch] == -2 || intercepted_area_m2 <= 0.0 {
            return 0.0;
        }
        let mass_per_m = self.patches[patch].ground.flowing_water_kg / self.patch_size_m;
        let cross_section_m2 = mass_per_m / 1_000.0;
        let captured_flow_kg_s = cross_section_m2.min(intercepted_area_m2) * 1_000.0 * RIVER_SPEED_M_S;
        0.5 * captured_flow_kg_s * RIVER_SPEED_M_S.powi(2)
    }

    /// Move `kg` of liquid water (with its heat) from patch `i` standing water to patch `j`.
    fn move_standing_water(&mut self, i: usize, j: usize, kg: f64) {
        let kg = kg.min(self.patches[i].ground.standing_water_kg);
        if kg <= 0.0 {
            return;
        }
        let q = self.patches[i].water_heat_j(kg).min(self.patches[i].heat_j);
        self.patches[i].ground.standing_water_kg -= kg;
        self.patches[i].heat_j -= q;
        self.patches[j].ground.standing_water_kg += kg;
        self.patches[j].heat_j += q;
    }

    /// Stage 2 (Environment): sunlight, sky radiation, weather, evaporation, gas exchange with the
    /// open atmosphere, rivers and runoff. Every change is either an exact transfer between stores
    /// or a booked boundary flux in the returned [`EnvFlux`].
    pub fn step_environment(&mut self, sky: &SkyState, dt_s: f64, weather_rng: &mut SplitMix64) -> EnvFlux {
        let mut flux = EnvFlux::default();
        if dt_s <= 0.0 {
            return flux;
        }
        let (_lat, mean_temp_k, seasonal_amp_k, base_hum, rain_scale) = self.climate.climate_params();
        let n = self.size as usize;
        let lw = c_w();
        let latent = chem::WATER_LATENT_J_PER_KG;
        let seasonal_target_k = f64::from(mean_temp_k + seasonal_amp_k * sky.season_factor);
        let solar_abs = f64::from(sky.solar_irradiance_w_m2) * SOLAR_ABSORPTANCE;
        self.solar_mean_w_m2 += (solar_abs - self.solar_mean_w_m2) * (1.0 - (-dt_s / (3.0 * 86_400.0)).exp());

        // Regional storminess: mean-reverting random walk from the weather stream.
        let shock = f64::from(weather_rng.next_f32() - 0.5) * 0.6 * (dt_s / 3600.0).sqrt().min(5.0);
        let revert = (1.0 - (-dt_s / (2.0 * 86_400.0)).exp()) * (0.35 - f64::from(self.storm_0_1));
        self.storm_0_1 = (f64::from(self.storm_0_1) + shock + revert).clamp(0.0, 1.0) as f32;
        let rain_mm_hr = if self.storm_0_1 > 0.62 {
            f64::from((self.storm_0_1 - 0.62) * 30.0 * rain_scale)
        } else {
            0.0
        };
        let wind_shift_x = (weather_rng.next_f32() - 0.5) * 0.4;
        let wind_shift_y = (weather_rng.next_f32() - 0.5) * 0.4;

        for p in &mut self.patches {
            p.sunlight_w_m2 = sky.solar_irradiance_w_m2;
            p.night_light_0_1 = sky.night_light_0_1;
            p.tide_level_m = sky.tide_level_m;
            p.air.wind_x_m_s = (p.air.wind_x_m_s * 0.98 + wind_shift_x).clamp(-12.0, 12.0);
            p.air.wind_y_m_s = (p.air.wind_y_m_s * 0.98 + wind_shift_y).clamp(-12.0, 12.0);
            let area = p.area_m2;

            // 1. Sunlight in and long-wave exchange with the sky (exact exponential relaxation).
            let c = p.heat_capacity_j_k();
            let t = p.heat_j / c;
            let t_sky = seasonal_target_k - f64::from(p.ground.elevation_m) * 0.0065;
            let t_eq = t_sky + (solar_abs - self.solar_mean_w_m2) / SKY_COUPLING_W_M2_K;
            let decay = (-SKY_COUPLING_W_M2_K * area * dt_s / c).exp();
            let t_new = (t_eq + (t - t_eq) * decay).max(3.0);
            let dq = (t_new - t) * c;
            let solar_in = solar_abs * area * dt_s;
            flux.solar_in_j += solar_in;
            flux.radiation_out_j += solar_in - dq;
            p.heat_j += dq;

            // 2. Rain from the regional weather arrives as liquid at local temperature.
            let shield = f64::from(p.enclosure_rain_shield);
            let rain_kg = rain_mm_hr * area * dt_s / 3600.0;
            if rain_kg > 0.0 {
                let q = p.water_heat_j(rain_kg);
                flux.water_kg += rain_kg;
                flux.boundary_energy_j += q;
                p.heat_j += q;
                let cap = area * SOIL_WATER_CAPACITY_KG_M2;
                let soak = (rain_kg * (1.0 - shield)).min((cap - p.ground.soil_water_kg).max(0.0));
                p.ground.soil_water_kg += soak;
                p.ground.standing_water_kg += rain_kg - soak;
            }
            let frozen = p.temp_k() <= 273.15;
            p.air.rain_mm_hr = if frozen { 0.0 } else { rain_mm_hr as f32 };
            p.air.snow_mm_hr = if frozen { rain_mm_hr as f32 } else { 0.0 };

            // 3. Infiltration of standing water into soil, and saturation overflow.
            let cap = area * SOIL_WATER_CAPACITY_KG_M2;
            if p.ground.soil_water_kg > cap {
                let over = p.ground.soil_water_kg - cap;
                p.ground.soil_water_kg -= over;
                p.ground.standing_water_kg += over;
            } else if p.ground.standing_water_kg > 0.0 {
                let soak = ((cap - p.ground.soil_water_kg) * (1.0 - (-dt_s / 21_600.0).exp()))
                    .min(p.ground.standing_water_kg);
                p.ground.standing_water_kg -= soak;
                p.ground.soil_water_kg += soak;
            }

            // 4. Evaporation toward saturation / condensation of excess vapor (latent heat moves).
            let t_now = p.temp_k();
            let sat = p.air.saturation_vapor_kg(t_now);
            if p.air.water_vapor_kg > sat {
                let cond = p.air.water_vapor_kg - sat;
                p.air.water_vapor_kg -= cond;
                p.ground.standing_water_kg += cond;
                p.heat_j += cond * latent;
            } else {
                let pot = (sat - p.air.water_vapor_kg) * (1.0 - (-dt_s / 21_600.0).exp());
                let avail = p.ground.standing_water_kg + p.ground.flowing_water_kg + 0.2 * p.ground.soil_water_kg;
                let evap = pot.min(avail).min(0.05 * p.heat_j / latent).max(0.0);
                let from_standing = evap.min(p.ground.standing_water_kg);
                let from_flowing = (evap - from_standing).min(p.ground.flowing_water_kg);
                let from_soil = (evap - from_standing - from_flowing).min(p.ground.soil_water_kg);
                p.ground.standing_water_kg -= from_standing;
                p.ground.flowing_water_kg -= from_flowing;
                p.ground.soil_water_kg -= from_soil;
                let e = from_standing + from_flowing + from_soil;
                p.air.water_vapor_kg += e;
                p.heat_j -= e * latent;
            }

            // 5. Exchange with the open atmosphere: wind mixes this column with outside air.
            let wind = f64::from(p.air.wind_speed_m_s());
            let enclosed = f64::from(p.enclosure_insulation_r.min(2.0)) * 0.5 + shield * 0.5;
            let tau_g = 1800.0 / (0.5 + wind) * (1.0 + 4.0 * enclosed);
            let mix = 1.0 - (-dt_s / tau_g).exp();
            let air_kg = area * AIR_COLUMN_KG_M2;
            let d_o2 = (air_kg * O2_MASS_FRACTION - p.air.o2_kg) * mix;
            let d_co2 = (air_kg * CO2_MASS_FRACTION - p.air.co2_kg) * mix;
            let d_soot = -p.air.smoke_kg * mix;
            p.air.o2_kg += d_o2;
            p.air.co2_kg += d_co2;
            p.air.smoke_kg += d_soot;
            flux.o2_kg += d_o2;
            flux.co2_kg += d_co2;
            flux.soot_kg += d_soot;
            let t_now = p.temp_k();
            let vapor_target = f64::from(base_hum) * p.air.saturation_vapor_kg(t_sky);
            let tau_v = 43_200.0 / (1.0 + wind * 0.5);
            let d_vap = (vapor_target - p.air.water_vapor_kg) * (1.0 - (-dt_s / tau_v).exp());
            let d_vap = d_vap.max(-p.air.water_vapor_kg);
            let q_vap = d_vap * lw * t_now;
            p.air.water_vapor_kg += d_vap;
            p.heat_j += q_vap;
            flux.water_kg += d_vap;
            flux.boundary_energy_j += q_vap + d_vap * latent;

            // 6. Water quality: flowing water stays clean; stagnant water fouls.
            let target_foul = if p.ground.flowing_water_kg > p.ground.standing_water_kg { 0.05 } else { 0.6 };
            let a = (1.0 - (-dt_s / (10.0 * 86_400.0)).exp()) as f32;
            p.ground.water_foulness_0_1 += a * (target_foul - p.ground.water_foulness_0_1);
            p.heat_j = p.heat_j.max(0.0);
        }

        // 7. Rivers: water moves downstream; sources are fed from upstream of the region, and the
        //    last reach leaves it. Both edges are booked as boundary flux.
        let tau_r = self.patch_size_m / RIVER_SPEED_M_S;
        let move_frac = 1.0 - (-dt_s / tau_r).exp();
        let mut moved = vec![0.0f64; n * n];
        for (i, out) in moved.iter_mut().enumerate() {
            if self.river_next[i] != -2 {
                *out = self.patches[i].ground.flowing_water_kg * move_frac;
            }
        }
        for (i, &kg) in moved.iter().enumerate() {
            if kg <= 0.0 {
                continue;
            }
            let q = self.patches[i].water_heat_j(kg).min(self.patches[i].heat_j);
            self.patches[i].ground.flowing_water_kg -= kg;
            self.patches[i].heat_j -= q;
            let nx = self.river_next[i];
            if nx >= 0 {
                let j = nx as usize;
                self.patches[j].ground.flowing_water_kg += kg;
                self.patches[j].heat_j += q;
            } else {
                flux.water_kg -= kg;
                flux.boundary_energy_j -= q;
            }
        }
        for &(src, eq_kg) in &self.river_source_kg {
            let p = &mut self.patches[src as usize];
            let inflow = eq_kg * move_frac;
            let q = inflow * lw * seasonal_target_k.max(274.0);
            p.ground.flowing_water_kg += inflow;
            p.heat_j += q;
            flux.water_kg += inflow;
            flux.boundary_energy_j += q;
        }

        // 8. Standing water runs downhill and heat diffuses between neighbors (Jacobi, conservative).
        let a_heat = (dt_s / 7200.0).clamp(0.0, 0.2);
        let a_flow = (dt_s / 3600.0).clamp(0.0, 0.2);
        let mut dq = vec![0.0f64; n * n];
        let mut flows: Vec<(usize, usize, f64)> = Vec::new();
        for gy in 0..n {
            for gx in 0..n {
                let i = gy * n + gx;
                let pair = |j: usize, dq: &mut [f64], flows: &mut Vec<(usize, usize, f64)>| {
                    let (pi, pj) = (&self.patches[i], &self.patches[j]);
                    let ci = pi.heat_capacity_j_k();
                    let cj = pj.heat_capacity_j_k();
                    let q = a_heat * 0.25 * (pj.heat_j / cj - pi.heat_j / ci) * ci.min(cj);
                    dq[i] += q;
                    dq[j] -= q;
                    let head = f64::from(pi.ground.elevation_m) - f64::from(pj.ground.elevation_m);
                    if head > 0.05 && pi.ground.standing_water_kg > 1.0 {
                        flows.push((i, j, pi.ground.standing_water_kg * a_flow * 0.2));
                    } else if head < -0.05 && pj.ground.standing_water_kg > 1.0 {
                        flows.push((j, i, pj.ground.standing_water_kg * a_flow * 0.2));
                    }
                };
                if gx + 1 < n {
                    pair(gy * n + gx + 1, &mut dq, &mut flows);
                }
                if gy + 1 < n {
                    pair((gy + 1) * n + gx, &mut dq, &mut flows);
                }
            }
        }
        for (p, q) in self.patches.iter_mut().zip(dq) {
            p.heat_j = (p.heat_j + q).max(0.0);
        }
        for (i, j, kg) in flows {
            self.move_standing_water(i, j, kg);
        }
        for p in &mut self.patches {
            p.sync();
        }

        self.cumulative_solar_in_j += flux.solar_in_j;
        self.cumulative_radiation_out_j += flux.radiation_out_j;
        self.cumulative_boundary_j += flux.boundary_energy_j;
        flux
    }

    /// Tally every material held by the region into a per-material inventory.
    pub fn add_to_inventory(&self, inv: &mut Inventory) {
        for p in &self.patches {
            p.add_to_inventory(inv);
        }
    }

    pub fn total_mass_kg(&self) -> f64 {
        let mut inv = Inventory::new();
        self.add_to_inventory(&mut inv);
        inv.total_kg()
    }

    /// Sensible + latent + chemical energy held by the region (J).
    pub fn stored_energy_j(&self, table: &MaterialTable) -> f64 {
        self.patches
            .iter()
            .map(|p| p.stored_energy_j(table))
            .sum()
    }

    pub fn is_valid(&self) -> bool {
        self.patches.iter().all(WorldPatch::is_valid)
            && self.cumulative_solar_in_j.is_finite()
            && self.cumulative_radiation_out_j.is_finite()
            && self.cumulative_boundary_j.is_finite()
            && self.solar_mean_w_m2.is_finite()
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u16(self.size);
        hasher.write_f64(self.patch_size_m);
        hasher.write_f64(self.latitude_deg);
        hasher.write_f64(self.cumulative_solar_in_j);
        hasher.write_f64(self.cumulative_radiation_out_j);
        hasher.write_f64(self.cumulative_boundary_j);
        hasher.write_f64(self.solar_mean_w_m2);
        hasher.write_f32(self.storm_0_1);
        for p in &self.patches {
            p.hash_into(hasher);
        }
    }
}

const fn c_w() -> f64 {
    chem::WATER_SPECIFIC_HEAT
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sky::compute_sky;
    use th_core::{MassLedger, SimTime};

    #[test]
    fn river_power_is_limited_by_the_intercepted_flow() {
        let mut rng = SplitMix64::new(12345);
        let region = FineRegion::generate(16, 16.0, ClimatePreset::Mild, 1.0, &mut rng);
        let channel = region.river_next.iter().position(|&next| next >= 0).unwrap();
        let land = region.river_next.iter().position(|&next| next == -2).unwrap();
        let small = region.river_power_w(channel, 0.01);
        let full = region.river_power_w(channel, f64::MAX);
        assert!(small > 0.0 && small < full);
        assert_eq!(region.river_power_w(channel, 0.0), 0.0);
        assert_eq!(region.river_power_w(land, 1.0), 0.0);
    }

    #[test]
    fn environment_step_conserves_mass_and_energy_and_stays_valid() {
        let table = MaterialTable::builtin().unwrap();
        let mut rng = SplitMix64::new(12345);
        let mut region = FineRegion::generate(16, 16.0, ClimatePreset::Mild, 1.0, &mut rng);
        let mut start = Inventory::new();
        region.add_to_inventory(&mut start);
        let mut ledger = MassLedger::from_start(&start);
        let e0 = region.stored_energy_j(table);
        let mut weather_rng = SplitMix64::new(999);
        let (mut sin, mut rout, mut bnd) = (0.0, 0.0, 0.0);
        for h in 0..96u64 {
            let mut time = SimTime::new(110);
            time.advance(h as f64 * 3600.0);
            let sky = compute_sky(&time, region.latitude_deg);
            let f = region.step_environment(&sky, 3600.0, &mut weather_rng);
            for (id, kg) in f.mass_terms() {
                ledger.boundary(id, kg);
            }
            sin += f.solar_in_j;
            rout += f.radiation_out_j;
            bnd += f.boundary_energy_j;
        }
        assert!(region.is_valid());
        let mut now = Inventory::new();
        region.add_to_inventory(&mut now);
        assert!(ledger.check(&now, 1e-4).is_none(), "mass drift: {:?}", ledger.check(&now, 1e-4));
        let e1 = region.stored_energy_j(table);
        let drift = e1 - (e0 + sin - rout + bnd);
        assert!(drift.abs() <= 1e-9 * e0.abs(), "energy drift {drift} J of {e0}");
        let t = region.patches[0].air.temp_k;
        assert!((250.0..330.0).contains(&t), "temperature {t}");
    }
}
