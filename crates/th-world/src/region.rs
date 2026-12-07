use crate::patch::{AirState, GroundState, WorldPatch};
use crate::sky::SkyState;
use serde::{Deserialize, Serialize};
use th_core::{CanonicalHasher, ClimatePreset, PatchId, SplitMix64};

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

/// Active fine-detail region where humans live and act (PRD 3.1 / OQ-15).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FineRegion {
    pub size: u16,
    pub patch_size_m: f64,
    pub latitude_deg: f64,
    pub climate: ClimatePreset,
    pub patches: Vec<WorldPatch>,
    /// Cumulative solar energy absorbed (J) for INV-02 accounting.
    pub cumulative_solar_in_j: f64,
    /// Cumulative thermal radiation emitted (J) for INV-02 accounting.
    pub cumulative_radiation_out_j: f64,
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

        // Raw surface & deep materials ONLY (OQ-19): never spawn made materials!
        let surface_rocks = [1u16, 2, 3, 4, 5, 6, 7, 8, 16, 18]; // flint, obsidian, basalt, granite, sandstone, limestone, slate, wet clay, quartz sand, soapstone
        let deep_ores = [61u16, 62, 63, 64, 66, 67, 72, 73, 57, 79]; // malachite, cassiterite, hematite, magnetite, sphalerite, bauxite, sulfur, halite, coal, spodumene

        for gy in 0..size {
            for gx in 0..size {
                let id = PatchId::new((u64::from(gy)) * (u64::from(size)) + u64::from(gx));
                let fx = f32::from(gx);
                let fy = f32::from(gy);

                // River channel meandering near center-x so clean/flowing water exists naturally.
                let river_x = center + 4.0 * ((fy * 0.14).sin());
                let dist_river = (fx - river_x).abs();
                let is_river = dist_river < 1.8;

                // Gentle hills rising away from the river valley.
                let valley_slope = (dist_river * 1.4).min(60.0);
                let hill_wave = 12.0 * ((fx * 0.12).sin() * (fy * 0.11).cos());
                let elevation_m = if is_river {
                    10.0 + (fy * 0.05) // gentle downhill slope
                } else {
                    14.0 + valley_slope + hill_wave + rng.range_f32(-1.5, 1.5)
                };

                // Barometric pressure falls with elevation.
                let pressure_pa = 101_325.0 * (-elevation_m / 8500.0).exp();
                let local_temp = mean_temp_k - elevation_m * 0.0065 + rng.range_f32(-0.8, 0.8);
                let patch_area_m2 = (patch_size_m * patch_size_m) as f32;
                let air_mass_kg = patch_area_m2 * 12.0; // ~10m active boundary layer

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
                let deep_ore_mass_kg = (200.0 + rng.range_f32(50.0, 600.0)) * resource_richness;

                let standing_water_kg = if is_river {
                    f64::from(patch_area_m2 * 400.0 * rain_scale)
                } else if dist_river < 3.0 {
                    f64::from(patch_area_m2 * 8.0 * rain_scale)
                } else {
                    0.0
                };
                let flowing_water_kg = if is_river {
                    patch_area_m2 * 180.0 * rain_scale
                } else {
                    0.0
                };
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
                let soil_fertility = ((0.65 - (elevation_m - 15.0).max(0.0) * 0.008)
                    * resource_richness)
                    .clamp(0.1, 1.0);

                patches.push(WorldPatch {
                    id,
                    gx,
                    gy,
                    air: AirState {
                        o2_kg: air_mass_kg * 0.21,
                        co2_kg: air_mass_kg * 0.0004,
                        water_vapor_kg: f64::from(air_mass_kg * 0.012 * base_hum),
                        smoke_kg: 0.0,
                        pressure_pa,
                        temp_k: local_temp.max(200.0),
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
                        water_foulness_0_1,
                        surface_mat_id,
                        subsoil_mat_id,
                        deep_ore_mat_id,
                        deep_ore_mass_kg,
                    },
                    sunlight_w_m2: 0.0,
                    night_light_0_1: 0.0,
                    tide_level_m: 0.0,
                    active_fire_temp_k: 0.0,
                    active_fire_fuel_kg: 0.0,
                    forced_airflow_m_s: 0.0,
                    enclosure_insulation_r: 0.0,
                    enclosure_rain_shield: 0.0,
                });
            }
        }

        Self {
            size,
            patch_size_m,
            latitude_deg,
            climate,
            patches,
            cumulative_solar_in_j: 0.0,
            cumulative_radiation_out_j: 0.0,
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
    pub fn patch_at_pos(&self, x_m: f64, y_m: f64) -> &WorldPatch {
        let (gx, gy) = self.world_to_grid(x_m, y_m);
        &self.patches[self.patch_index(gx, gy)]
    }

    #[inline]
    pub fn patch_at_pos_mut(&mut self, x_m: f64, y_m: f64) -> &mut WorldPatch {
        let (gx, gy) = self.world_to_grid(x_m, y_m);
        let idx = self.patch_index(gx, gy);
        &mut self.patches[idx]
    }

    /// Stage 2 (Environment): update air, heat, weather, fires, and water flow conservatively.
    pub fn step_environment(
        &mut self,
        sky: &SkyState,
        dt_s: f64,
        airflow_heat_boost: f32,
        weather_rng: &mut SplitMix64,
    ) {
        let (_lat, mean_temp_k, seasonal_amp_k, base_hum, rain_scale) = self.climate.climate_params();
        let dt_f32 = dt_s as f32;
        let n = self.size as usize;
        let patch_area_m2 = self.patch_size_m * self.patch_size_m;

        // Regional weather pressure wave (deterministic from weather stream).
        let storm_wave = (weather_rng.next_f32() - 0.5) * 0.08;
        let seasonal_target_k = mean_temp_k + seasonal_amp_k * sky.season_factor;

        // Pass 1: Solar forcing, radiation, fire combustion, rain/snow, evaporation.
        for p in &mut self.patches {
            p.sunlight_w_m2 = sky.solar_irradiance_w_m2;
            p.night_light_0_1 = sky.night_light_0_1;
            p.tide_level_m = sky.tide_level_m;

            let diurnal_offset = (sky.solar_irradiance_w_m2 / 1000.0) * 6.5 - 3.0;
            let eq_temp_k = (seasonal_target_k + diurnal_offset - p.ground.elevation_m * 0.0065).max(200.0);

            // Track solar in vs thermal radiation out (INV-02 boundary fluxes).
            let solar_in_j = f64::from(sky.solar_irradiance_w_m2) * patch_area_m2 * 0.35 * dt_s;
            let rad_out_j = f64::from(p.air.temp_k / 288.0).powi(4) * 180.0 * patch_area_m2 * dt_s;
            self.cumulative_solar_in_j += solar_in_j;
            self.cumulative_radiation_out_j += rad_out_j;

            // Relax air temperature toward radiative equilibrium (capped for stability).
            let relax = (dt_f32 / 14_400.0).clamp(0.0, 0.35);
            p.air.temp_k = (p.air.temp_k + relax * (eq_temp_k - p.air.temp_k)).max(2.7);

            // Active fire physics: fuel burns with O2, boosted by forced airflow & enclosure insulation!
            if p.active_fire_fuel_kg > 0.001 && p.air.o2_kg > 0.05 {
                let burn_rate_kg_s = 0.00025 * (1.0 + 0.6 * p.forced_airflow_m_s * airflow_heat_boost);
                let burned = (burn_rate_kg_s * dt_f32).min(p.active_fire_fuel_kg).min(p.air.o2_kg * 0.3);
                p.active_fire_fuel_kg -= burned;
                // Conservation: O2 consumed -> CO2 + smoke produced.
                let o2_used = (burned * 1.4).min(p.air.o2_kg);
                p.air.o2_kg -= o2_used;
                p.air.co2_kg += o2_used * 0.92;
                p.air.smoke_kg += o2_used * 0.08 + burned * 0.05;

                // Peak hearth temperature emerges from fuel + forced air + enclosure insulation (M3 high heat!).
                let base_fire_k = 850.0;
                let air_boost_k = 550.0 * (p.forced_airflow_m_s * airflow_heat_boost).clamp(0.0, 2.5);
                let enc_boost_k = 450.0 * (p.enclosure_insulation_r).clamp(0.0, 2.0);
                let target_fire_k = (base_fire_k + air_boost_k + enc_boost_k).min(2400.0);
                p.active_fire_temp_k = p.active_fire_temp_k.max(target_fire_k);
                p.air.temp_k = (p.air.temp_k + (burned * 4.5)).min(350.0);
            } else {
                p.active_fire_temp_k = (p.active_fire_temp_k - 0.08 * dt_f32).max(0.0);
                // Natural O2 replenishment from atmosphere above (open air faster than closed hut).
                let vent = (1.0 - p.enclosure_rain_shield * 0.6).clamp(0.1, 1.0);
                let smoke_clear = (dt_f32 / 1800.0 * vent).clamp(0.0, 0.5);
                p.air.smoke_kg *= 1.0 - smoke_clear;
            }

            // Humidity & precipitation from temperature and moisture.
            let target_hum = (base_hum + storm_wave + 0.12 * p.ground.soil_moisture_0_1).clamp(0.05, 1.0);
            p.air.humidity_0_1 = (p.air.humidity_0_1 + 0.15 * (target_hum - p.air.humidity_0_1)).clamp(0.05, 1.0);

            if p.air.humidity_0_1 > 0.78 && rain_scale > 0.1 {
                let precip = ((p.air.humidity_0_1 - 0.78) * 18.0 * rain_scale).min(15.0);
                if p.air.temp_k <= 273.15 {
                    p.air.snow_mm_hr = precip;
                    p.air.rain_mm_hr = 0.0;
                } else {
                    p.air.rain_mm_hr = precip;
                    p.air.snow_mm_hr = 0.0;
                }
                // Conserve water: vapor condenses into soil/standing water (f64 exact).
                let precip_kg = f64::from(precip) * (dt_s / 3600.0) * patch_area_m2 * 0.01;
                let taken_vapor = precip_kg.min(p.air.water_vapor_kg * 0.25);
                p.ground.standing_water_kg += taken_vapor;
                p.air.water_vapor_kg -= taken_vapor;
                p.ground.soil_moisture_0_1 = (p.ground.soil_moisture_0_1 + 0.01 * (dt_f32 / 3600.0)).min(1.0);
            } else {
                p.air.rain_mm_hr = 0.0;
                p.air.snow_mm_hr = 0.0;
                // Gentle evaporation from standing water back to vapor (f64 exact).
                let evap = (p.ground.standing_water_kg * 0.0002 * (dt_s / 3600.0)).min(p.ground.standing_water_kg);
                p.ground.standing_water_kg -= evap;
                p.air.water_vapor_kg += evap;
            }
        }

        // Pass 2: Conservative neighbor exchange (heat & downhill water) in deterministic ascending ID order.
        // Exchange is capped at 0.20 per step so patches can never overshoot (PRD 5.3 Subsystem B).
        let diff_coeff = (dt_f32 / 7200.0).clamp(0.0, 0.20);
        if diff_coeff > 0.0 {
            let mut delta_temp = vec![0.0f32; n * n];
            for gy in 0..n {
                for gx in 0..n {
                    let i = gy * n + gx;
                    if gx + 1 < n {
                        let j = gy * n + (gx + 1);
                        let dt_pair = (self.patches[j].air.temp_k - self.patches[i].air.temp_k) * diff_coeff * 0.5;
                        delta_temp[i] += dt_pair;
                        delta_temp[j] -= dt_pair;

                        // Exact conservative downhill water flow (f64)
                        let elev_diff = self.patches[i].ground.elevation_m - self.patches[j].ground.elevation_m;
                        if elev_diff > 0.1 && self.patches[i].ground.standing_water_kg > 1.0 {
                            let flow = (self.patches[i].ground.standing_water_kg * f64::from(diff_coeff) * 0.25)
                                .min(self.patches[i].ground.standing_water_kg * 0.2);
                            self.patches[i].ground.standing_water_kg -= flow;
                            self.patches[j].ground.standing_water_kg += flow;
                        } else if elev_diff < -0.1 && self.patches[j].ground.standing_water_kg > 1.0 {
                            let flow = (self.patches[j].ground.standing_water_kg * f64::from(diff_coeff) * 0.25)
                                .min(self.patches[j].ground.standing_water_kg * 0.2);
                            self.patches[j].ground.standing_water_kg -= flow;
                            self.patches[i].ground.standing_water_kg += flow;
                        }
                    }
                    if gy + 1 < n {
                        let j = (gy + 1) * n + gx;
                        let dt_pair = (self.patches[j].air.temp_k - self.patches[i].air.temp_k) * diff_coeff * 0.5;
                        delta_temp[i] += dt_pair;
                        delta_temp[j] -= dt_pair;
                    }
                }
            }
            for (patch, &dt_val) in self.patches.iter_mut().zip(delta_temp.iter()) {
                patch.air.temp_k = (patch.air.temp_k + dt_val).max(2.7);
            }
        }
    }

    pub fn total_mass_kg(&self) -> f64 {
        let mut sum = 0.0f64;
        for p in &self.patches {
            sum += f64::from(p.air.o2_kg)
                + f64::from(p.air.co2_kg)
                + p.air.water_vapor_kg
                + f64::from(p.air.smoke_kg)
                + p.ground.standing_water_kg
                + f64::from(p.ground.flowing_water_kg)
                + f64::from(p.ground.deep_ore_mass_kg)
                + f64::from(p.active_fire_fuel_kg);
        }
        sum
    }

    pub fn is_valid(&self) -> bool {
        self.patches.iter().all(WorldPatch::is_valid)
            && self.cumulative_solar_in_j.is_finite()
            && self.cumulative_radiation_out_j.is_finite()
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u16(self.size);
        hasher.write_f64(self.patch_size_m);
        hasher.write_f64(self.latitude_deg);
        hasher.write_f64(self.cumulative_solar_in_j);
        hasher.write_f64(self.cumulative_radiation_out_j);
        for p in &self.patches {
            p.hash_into(hasher);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sky::compute_sky;
    use th_core::SimTime;

    #[test]
    fn environment_step_conserves_mass_and_stays_valid() {
        let mut rng = SplitMix64::new(12345);
        let mut region = FineRegion::generate(16, 16.0, ClimatePreset::Mild, 1.0, &mut rng);
        let mass_start = region.total_mass_kg();
        let time = SimTime::new(110);
        let sky = compute_sky(&time, region.latitude_deg);
        let mut weather_rng = SplitMix64::new(999);
        region.step_environment(&sky, 3600.0, 1.0, &mut weather_rng);
        assert!(region.is_valid());
        let mass_end = region.total_mass_kg();
        assert!((mass_end - mass_start).abs() < 1e-4, "mass drift: {}", mass_end - mass_start);
    }
}
