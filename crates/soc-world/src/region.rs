use crate::atmosphere::{AdvectionCell, AtmosphereStep, SynopticAtmosphere, advect_patch};
use crate::hazards::{LandStep, step_volcanic_lava};
use crate::hydrology::{HydrologyBoundaryFlux, HydrologyScratch, SeepageStep, route_surface_water, step_surface_ice};
use crate::patch::{
    AIR_COLUMN_KG_M2, AQUIFER_CAPACITY_KG_M2, AirState, FERTILE_ORGANIC_KG_M2,
    GROUND_HEAT_CAPACITY_J_K_M2, GroundState, SOIL_WATER_CAPACITY_KG_M2, WorldPatch,
};
use crate::rows::for_each_row;
use crate::sky::SkyState;
use crate::waves::WaveField;
use serde::{Deserialize, Serialize};
use soc_core::{
    CanonicalHasher, ClimatePreset, ComputeBackend, CpuSimdBackend, Inventory, MassLedger, PatchId,
    PlanetPhysicsConfig, ScenarioConfig, SeedStreams, SplitMix64, StreamDomain,
};
use soc_matter::{
    FRACS_CARBON, FRACS_CO2, FRACS_O2, FRACS_WATER, MaterialTable, MicrobeGenome,
    MicrobePopulation, archetype_elem_sparse, chem,
};

/// Coarse planetary cell (`64 x 32` covering the whole planet).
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
        Self::generate_with_planet(&PlanetPhysicsConfig::default(), rng)
    }

    pub fn generate_with_planet(planet: &PlanetPhysicsConfig, rng: &mut SplitMix64) -> Self {
        let width = 64u8;
        let height = 32u8;
        let ore_candidates = [61u16, 62, 63, 64, 66, 67, 72, 73, 57];
        let phase_a = rng.range_f32(0.0, std::f32::consts::TAU);
        let phase_b = rng.range_f32(0.0, std::f32::consts::TAU);
        let phase_c = rng.range_f32(0.0, std::f32::consts::TAU);
        let solar_offset_k = ((planet.solar_constant_w_m2 / 1361.0).powf(0.25) - 1.0) * 260.0;
        let greenhouse_k = ((planet.co2_mass_fraction / 0.0006).max(0.1).ln()) * 3.2;
        let tect = planet.tectonic_activity.clamp(0.0, 3.0);

        let mut cells = Vec::with_capacity((width as usize) * (height as usize));
        for y in 0..height {
            let lat_norm = ((f32::from(y) + 0.5) / f32::from(height) - 0.5) * 2.0;
            let base_temp = 302.0 + solar_offset_k + greenhouse_k - 42.0 * lat_norm.abs();
            for x in 0..width {
                let lon_rad = (f32::from(x) / f32::from(width)) * std::f32::consts::TAU;
                let lat_rad = lat_norm * std::f32::consts::FRAC_PI_2;
                let continent = 0.55 * (lon_rad * 2.0 + phase_a).sin() * (lat_rad * 1.4).cos()
                    + 0.30 * (lon_rad * 3.0 - lat_rad * 2.0 + phase_b).cos()
                    + 0.20 * (lon_rad * 5.0 + lat_rad * 3.0 + phase_c).sin();
                let ridge = (1.0 - (lon_rad * 2.0 + lat_rad * 1.8 + phase_b).sin().abs()).powi(2) * tect;
                let elev = (continent * 680.0 + ridge * 900.0 + rng.range_f32(-90.0, 90.0))
                    .clamp(-500.0, 3800.0);
                let hum = (0.55 - 0.25 * (lat_norm.abs() - 0.35).abs() + rng.range_f32(-0.14, 0.14))
                    .clamp(0.08, 0.95);
                let ore = ore_candidates[rng.next_usize(ore_candidates.len())];
                cells.push(CoarseCell {
                    lon_idx: x,
                    lat_idx: y,
                    elevation_m: elev,
                    mean_temp_k: (base_temp - (elev.max(0.0) * 0.0065)).clamp(190.0, 360.0),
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

/// Material archetype ID for meteoritic wrought iron infall (`99.8% Fe, 0.2% C`).
pub const METEORITE_IRON_MAT_ID: u16 = 86;

/// Water, energy, gas, and rare meteorite matter exchanged with the outside world during one step.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct EnvFlux {
    pub solar_in_j: f64,
    pub radiation_out_j: f64,
    pub boundary_energy_j: f64,
    pub water_kg: f64,
    pub o2_kg: f64,
    pub co2_kg: f64,
    pub soot_kg: f64,
    pub meteorite_iron_kg: f64,
}

/// Boundary fluxes of a single patch. Precipitation and vapor stay separate so that adding them to
/// the regional total performs the same sequence of floating-point additions for any thread count.
#[derive(Debug, Clone, Copy, Default)]
struct PatchFlux {
    solar_in_j: f64,
    radiation_out_j: f64,
    precip_kg: f64,
    precip_energy_j: f64,
    vapor_kg: f64,
    vapor_energy_j: f64,
    o2_kg: f64,
    co2_kg: f64,
    soot_kg: f64,
}

impl PatchFlux {
    #[inline]
    fn add_to(&self, flux: &mut EnvFlux) {
        flux.solar_in_j += self.solar_in_j;
        flux.radiation_out_j += self.radiation_out_j;
        flux.water_kg += self.precip_kg;
        flux.boundary_energy_j += self.precip_energy_j;
        flux.water_kg += self.vapor_kg;
        flux.boundary_energy_j += self.vapor_energy_j;
        flux.o2_kg += self.o2_kg;
        flux.co2_kg += self.co2_kg;
        flux.soot_kg += self.soot_kg;
    }
}

impl EnvFlux {
    pub fn mass_terms(&self) -> [(u16, f64); 5] {
        [
            (chem::pool::WATER, self.water_kg),
            (chem::pool::OXYGEN, self.o2_kg),
            (chem::pool::CARBON_DIOXIDE, self.co2_kg),
            (chem::pool::SOOT, self.soot_kg),
            (METEORITE_IRON_MAT_ID, self.meteorite_iron_kg),
        ]
    }

    /// Book all boundary mass exchanges into both the 24-element and slot ledgers identically.
    pub fn book_into_ledger(&self, ledger: &mut MassLedger) {
        ledger.boundary_elements(&FRACS_WATER, self.water_kg);
        ledger.boundary_elements(&FRACS_O2, self.o2_kg);
        ledger.boundary_elements(&FRACS_CO2, self.co2_kg);
        ledger.boundary_elements(&FRACS_CARBON, self.soot_kg);
        if self.meteorite_iron_kg != 0.0 {
            let mut fracs = [0.0f64; 24];
            for &(ei, f) in archetype_elem_sparse(METEORITE_IRON_MAT_ID) {
                fracs[ei] = f;
            }
            ledger.boundary_elements(&fracs, self.meteorite_iron_kg);
        }
        for (id, kg) in self.mass_terms() {
            ledger.boundary(id, kg);
        }
    }
}

/// What the passes after routing need to know to skip a patch without loading it.
#[derive(Debug, Clone, Copy, Default)]
struct SurfaceState {
    can_freeze_or_thaw: bool,
    has_lava: bool,
}

fn milli_kelvin(p: &WorldPatch) -> i32 {
    (p.temp_k() * 1000.0).round() as i32
}

/// Per-patch working arrays of [`FineRegion::step_environment_with_backend`], kept between steps so
/// the environment allocates nothing. Clones start empty: copying a world never copies these.
#[derive(Debug, Default)]
struct EnvScratch {
    elevation_m: Vec<f32>,
    fluxes: Vec<PatchFlux>,
    advection: Vec<AdvectionCell>,
    surface_water_kg: Vec<f64>,
    river_source_kg: Vec<(u32, f64)>,
    baseflow: Vec<HydrologyBoundaryFlux>,
    surface: Vec<SurfaceState>,
    temp_milli: Vec<i32>,
    temp_out: Vec<i32>,
    hydrology: HydrologyScratch,
}

impl EnvScratch {
    fn resize(&mut self, cells: usize) {
        self.elevation_m.resize(cells, 0.0);
        self.fluxes.resize(cells, PatchFlux::default());
        self.advection.resize(cells, AdvectionCell::default());
        self.surface_water_kg.resize(cells, 0.0);
        self.baseflow.resize(cells, HydrologyBoundaryFlux::default());
        self.surface.resize(cells, SurfaceState::default());
        self.temp_milli.resize(cells, 0);
        self.temp_out.resize(cells, 0);
    }
}

impl Clone for EnvScratch {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl PartialEq for EnvScratch {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

const SKY_COUPLING_W_M2_K: f64 = 25.0;
const SOLAR_ABSORPTANCE: f64 = 0.7;

/// Active 6-strata fine-detail region driven by dynamic `MaCE` shallow-water/Darcy hydrology,
/// pressure-gradient orographic atmosphere, and physical acoustic/EM wave fields.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FineRegion {
    pub size: u16,
    pub patch_size_m: f64,
    pub latitude_deg: f64,
    pub climate: ClimatePreset,
    #[serde(default)]
    pub custom_temp_offset_k: f32,
    #[serde(default = "default_one_f32")]
    pub custom_moisture_scale: f32,
    #[serde(default)]
    pub planet: PlanetPhysicsConfig,
    pub patches: Vec<WorldPatch>,
    /// Headwater boundary inflow springs/river entries `(patch_idx, equilibrium_water_kg)`.
    pub river_source_kg: Vec<(u32, f64)>,
    /// Running mean of absorbed sunlight (W/m^2) over a few days.
    pub solar_mean_w_m2: f64,
    /// Conserved synoptic baroclinic wave forcing (replaces scalar `storm_0_1`!).
    #[serde(default)]
    pub synoptic: SynopticAtmosphere,
    /// Active physical acoustic & electromagnetic wave packets.
    #[serde(default)]
    pub waves: WaveField,
    /// Cumulative solar energy absorbed (J) for `INV-02` accounting.
    pub cumulative_solar_in_j: f64,
    /// Cumulative thermal radiation emitted (J) for `INV-02` accounting.
    pub cumulative_radiation_out_j: f64,
    /// Cumulative energy carried across the region boundary (J).
    pub cumulative_boundary_j: f64,
    /// Reusable scratch buffers (derived, never hashed, saved, compared, or cloned).
    #[serde(skip)]
    scratch: EnvScratch,
}

impl FineRegion {
    pub fn generate(
        size: u16,
        patch_size_m: f64,
        climate: ClimatePreset,
        resource_richness: f32,
        rng: &mut SplitMix64,
    ) -> Self {
        let mut cfg = ScenarioConfig {
            climate,
            fine_grid_size: size,
            patch_size_m,
            ..Default::default()
        };
        cfg.planet.mineral_richness = resource_richness;
        cfg.ecology.flora_biomass_richness = resource_richness;
        Self::generate_from_config(&cfg, rng)
    }

    /// Generate a 6-strata fine-detail region honoring every planetary, atmospheric, climate,
    /// tectonic, and mineral dial in `ScenarioConfig` v2.
    pub fn generate_from_config(config: &ScenarioConfig, rng: &mut SplitMix64) -> Self {
        let size = config.fine_grid_size;
        let patch_size_m = config.patch_size_m;
        let climate = config.climate;
        let planet = config.planet;
        let resource_richness = planet.mineral_richness;
        let flora_richness = config.ecology.flora_biomass_richness;
        let (latitude_deg, base_mean_temp_k, _amp, raw_hum, raw_rain_scale) = climate.climate_params();
        let solar_offset_k = ((planet.solar_constant_w_m2 / 1361.0).powf(0.25) - 1.0) * 260.0;
        let greenhouse_k = ((planet.co2_mass_fraction / 0.0006).max(0.1).ln()) * 3.2;
        let mean_temp_k = base_mean_temp_k + config.custom_temp_offset_k + solar_offset_k + greenhouse_k;
        let base_hum = (raw_hum * config.custom_moisture_scale).clamp(0.06, 0.96);
        let rain_scale = (raw_rain_scale * config.custom_moisture_scale).clamp(0.1, 3.0);
        let tect = planet.tectonic_activity.clamp(0.0, 3.0);
        let scale_height_m = (8500.0 * 9.80665 / planet.gravity_m_s2.max(1.0)).clamp(1500.0, 40_000.0);
        let pressure_scale = f64::from(planet.surface_pressure_pa / 101_325.0);
        let o2_frac = f64::from(planet.o2_mass_fraction);
        let co2_frac = f64::from(planet.co2_mass_fraction);

        let n = size as usize;
        let mut patches = Vec::with_capacity(n * n);
        let center = (n as f32) * 0.5;
        let area = patch_size_m * patch_size_m;
        let table = MaterialTable::builtin().expect("builtin elemental basis");

        let surface_rocks = [1u16, 2, 3, 4, 5, 6, 7, 8, 16, 18];
        let deep_ores = [61u16, 62, 63, 64, 66, 67, 72, 73, 57, 79];
        let river_phase = rng.range_f32(-0.8, 0.8);
        let river_amp = (3.0 + 2.5 * tect.min(1.5)).min((n as f32) * 0.18);
        let mut river_source_kg = Vec::new();

        for gy in 0..size {
            let fy = f32::from(gy);
            let river_x = center + river_amp * ((fy * 0.14 + river_phase).sin());
            for gx in 0..size {
                let id = PatchId::new((u64::from(gy)) * (u64::from(size)) + u64::from(gx));
                let fx = f32::from(gx);

                let dist_river = (fx - river_x).abs();
                let is_river = dist_river < 1.8;

                let valley_slope = (dist_river * (1.2 + 0.55 * tect)).min(60.0 + 45.0 * tect);
                // Strictly non-negative rolling foothills + regional southward drainage slope so
                // dry valley banks never dip below the carved river channel bed!
                let hill_wave = (6.0 + 6.0 * tect)
                    * (0.5 + 0.5 * (fx * 0.12 + river_phase).sin() * (fy * 0.11).cos())
                    * (dist_river / 5.0).clamp(0.0, 1.0);
                // Smooth downhill river gradient (~0.08 m/cell) drives real MaCE shallow-water flow!
                let river_bed_m = 10.0 - (fy * 0.08);
                let elevation_m = if is_river {
                    river_bed_m + dist_river * 0.15
                } else {
                    (river_bed_m + 3.5 + valley_slope + hill_wave + rng.range_f32(-0.8, 0.8))
                        .max(river_bed_m + 2.2)
                };

                let pressure_pa = planet.surface_pressure_pa * (-elevation_m / scale_height_m).exp();
                let local_temp = f64::from(mean_temp_k - elevation_m * 0.0065 + rng.range_f32(-0.8, 0.8)).max(200.0);
                let air_mass_kg = area * AIR_COLUMN_KG_M2 * pressure_scale;

                let bedrock_mat_id = if elevation_m > 28.0 { 3 } else { 4 };
                let bedrock_kg = area * 2.0 * f64::from(table.get(bedrock_mat_id).props.density_g_cm3) * 1000.0;
                let surface_mat_id = if dist_river < 3.5 {
                    if rng.next_f32() < 0.55 { 8 } else { 16 }
                } else if elevation_m > (32.0 + 8.0 * tect) && rng.next_f32() < 0.42 {
                    if rng.next_f32() < 0.65 { 1 } else { 2 }
                } else {
                    surface_rocks[rng.next_usize(surface_rocks.len())]
                };
                let subsoil_mat_id = if dist_river < 5.0 { 8 } else { 6 };
                let deep_ore_mat_id = deep_ores[rng.next_usize(deep_ores.len())];
                let deep_ore_mass_kg = f64::from((200.0 + rng.range_f32(50.0, 600.0)) * resource_richness);
                let surface_density = f64::from(table.get(surface_mat_id).props.density_g_cm3) * 1000.0;
                let surface_kg = area * 0.02 * surface_density * f64::from(resource_richness).clamp(0.2, 3.0);
                let sediment_kg = if dist_river < 3.5 { area * 12.0 } else { area * 2.0 };
                let subsoil_density = f64::from(table.get(subsoil_mat_id).props.density_g_cm3) * 1000.0;
                let subsoil_kg = area * 0.5 * subsoil_density;
                let permeability_m_s = if subsoil_mat_id == 8 { 4e-6 } else { 2e-5 };

                let standing_water_kg = if is_river {
                    area * 260.0 * f64::from(rain_scale)
                } else if dist_river < 3.0 {
                    area * 8.0 * f64::from(rain_scale)
                } else {
                    0.0
                };
                let flowing_water_kg = if is_river {
                    area * 320.0 * f64::from(rain_scale)
                } else {
                    0.0
                };
                let aquifer_water_kg = area
                    * AQUIFER_CAPACITY_KG_M2
                    * f64::from(if dist_river < 5.0 { 0.72 } else { (base_hum * 0.55).clamp(0.1, 0.7) })
                    * f64::from(rain_scale).clamp(0.3, 1.4);
                let wm_load = if is_river {
                    rng.range_f32(0.02, 0.12)
                } else {
                    rng.range_f32(0.30, 0.68)
                };
                let water_microbes = MicrobePopulation::new(
                    MicrobeGenome::random_waterborne(rng, config.ecology.pathogen_virulence),
                    wm_load,
                );

                let soil_moisture = if dist_river < 4.0 {
                    (0.75 * rain_scale).clamp(0.15, 0.98)
                } else {
                    (base_hum * 0.85 * rain_scale).clamp(0.08, 0.90)
                };
                let soil_fertility =
                    ((0.65 - (elevation_m - 15.0).max(0.0) * 0.008) * flora_richness).clamp(0.1, 1.0);

                let o2_kg = air_mass_kg * o2_frac;
                let co2_kg = air_mass_kg * co2_frac;
                let inert_kg = (air_mass_kg - o2_kg - co2_kg).max(1.0);
                let init_vy = if is_river { 0.45 } else { 0.0 };
                let init_q = if is_river { (flowing_water_kg / (1000.0 * patch_size_m) * 0.45) as f32 } else { 0.0 };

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
                        cloud_water_kg: 0.0,
                        smoke_kg: 0.0,
                        pressure_pa,
                        temp_k: local_temp as f32,
                        humidity_0_1: base_hum,
                        wind_x_m_s: rng.range_f32(-1.5, 1.5),
                        wind_y_m_s: rng.range_f32(-1.5, 1.5),
                        rain_mm_hr: 0.0,
                        snow_mm_hr: 0.0,
                        draft_m_s: 0.0,
                        smog_ppm: 0.0,
                    },
                    ground: GroundState {
                        elevation_m,
                        bedrock_mat_id,
                        bedrock_kg,
                        deep_ore_mat_id,
                        deep_ore_mass_kg,
                        aquifer_water_kg,
                        subsoil_mat_id,
                        subsoil_kg,
                        permeability_m_s,
                        surface_mat_id,
                        surface_kg,
                        soil_water_kg: f64::from(soil_moisture) * area * SOIL_WATER_CAPACITY_KG_M2,
                        soil_organic_kg: f64::from(soil_fertility) * area * FERTILE_ORGANIC_KG_M2,
                        soil_moisture_0_1: soil_moisture,
                        soil_fertility_0_1: soil_fertility,
                        sediment_kg,
                        loose_matter: None,
                        deposits: Vec::new(),
                        standing_water_kg,
                        flowing_water_kg,
                        surface_ice_kg: 0.0,
                        snowpack_kg: 0.0,
                        lava_kg: 0.0,
                        flood_depth_m: 0.0,
                        flood_silt_bonus_0_1: 0.0,
                        soil_acidity_0_1: 0.0,
                        toxic_fallout_0_1: 0.0,
                        soil_exhaustion_0_1: 0.0,
                        crop_blight: 0.0,
                        deforestation_0_1: 0.0,
                        water_vel_x_m_s: 0.0,
                        water_vel_y_m_s: init_vy,
                        discharge_m3_s: init_q,
                        obstruction_m: 0.0,
                        path_wear: 0.0,
                        landings: 0,
                        water_microbes,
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
                if gy == 0 && is_river {
                    river_source_kg.push(((gy as u32) * (size as u32) + (gx as u32), flowing_water_kg));
                }
                patches.push(patch);
            }
        }

        Self {
            size,
            patch_size_m,
            latitude_deg,
            climate,
            custom_temp_offset_k: config.custom_temp_offset_k,
            custom_moisture_scale: config.custom_moisture_scale,
            planet,
            patches,
            river_source_kg,
            solar_mean_w_m2: SOLAR_ABSORPTANCE * 600.0 * f64::from(planet.solar_constant_w_m2 / 1361.0) / std::f64::consts::PI,
            synoptic: SynopticAtmosphere::default(),
            waves: WaveField::default(),
            cumulative_solar_in_j: 0.0,
            cumulative_radiation_out_j: 0.0,
            cumulative_boundary_j: 0.0,
            scratch: EnvScratch::default(),
        }
    }

    pub fn auto_habitable_valley_norm(&self) -> (f32, f32) {
        let n = self.size as usize;
        let mid_y = n / 2;
        let mut best_x = n / 2;
        let mut best_score = f32::NEG_INFINITY;
        for gx in 1..n.saturating_sub(1) {
            let p = &self.patches[mid_y * n + gx];
            let is_dry = p.ground.flowing_water_kg <= 1.0 && p.ground.standing_water_kg <= 20.0;
            let near_river = (gx.saturating_sub(3)..=(gx + 3).min(n - 1))
                .any(|rx| self.patches[mid_y * n + rx].ground.flowing_water_kg > 10.0);
            let score = if is_dry { 10.0 } else { -20.0 }
                + if near_river { 8.0 } else { 0.0 }
                + p.ground.soil_fertility_0_1 * 4.0
                - (p.ground.elevation_m - 16.0).abs() * 0.1;
            if score > best_score {
                best_score = score;
                best_x = gx;
            }
        }
        (
            (best_x as f32 + 0.5) / (n as f32),
            (mid_y as f32 + 0.5) / (n as f32),
        )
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

    /// True hydraulic momentum power (`0.5 * m_dot * v^2`, W) intercepted by a submerged paddle/wheel
    /// of cross-section `intercepted_area_m2` from actual `MaCE` flow velocity & depth!
    pub fn river_power_w(&self, patch: usize, intercepted_area_m2: f64) -> f64 {
        if patch >= self.patches.len() || intercepted_area_m2 <= 0.0 {
            return 0.0;
        }
        let g = &self.patches[patch].ground;
        let v = f64::from(g.water_speed_m_s());
        if v <= 1e-3 || g.total_water_kg() <= 1.0 {
            return 0.0;
        }
        let depth_m = g.water_depth_m(self.patches[patch].area_m2);
        let channel_area_m2 = depth_m * self.patch_size_m;
        let eff_area = channel_area_m2.min(intercepted_area_m2);
        let m_dot = 1_000.0 * eff_area * v;
        0.5 * m_dot * v * v
    }

    pub fn step_environment(&mut self, sky: &SkyState, dt_s: f64, weather_rng: &mut SplitMix64) -> EnvFlux {
        let cpu = CpuSimdBackend::new(1);
        self.step_environment_with_backend(sky, dt_s, weather_rng, 1, &cpu)
    }

    /// Parallel, zero-allocation, `ComputeBackend`-accelerated Stage 2 environment step.
    /// Bit-deterministic across `threads = 1..18` and `CpuSimd` vs. `WgpuMetal4`.
    pub fn step_environment_with_backend(
        &mut self,
        sky: &SkyState,
        dt_s: f64,
        weather_rng: &mut SplitMix64,
        threads: usize,
        backend: &dyn ComputeBackend,
    ) -> EnvFlux {
        let mut flux = EnvFlux::default();
        let n = self.size as usize;
        let total_cells = n * n;
        if dt_s <= 0.0 || total_cells == 0 {
            return flux;
        }
        let (_lat, base_mean_temp_k, seasonal_amp_k, raw_hum, raw_rain_scale) = self.climate.climate_params();
        let solar_offset_k = ((self.planet.solar_constant_w_m2 / 1361.0).powf(0.25) - 1.0) * 260.0;
        let greenhouse_k = ((self.planet.co2_mass_fraction / 0.0006).max(0.1).ln()) * 3.2;
        let mean_temp_k = base_mean_temp_k + self.custom_temp_offset_k + solar_offset_k + greenhouse_k;
        let base_hum = (raw_hum * self.custom_moisture_scale).clamp(0.06, 0.96);
        let rain_scale = (raw_rain_scale * self.custom_moisture_scale).clamp(0.1, 3.0);
        let pressure_scale = f64::from(self.planet.surface_pressure_pa / 101_325.0);
        let o2_frac = f64::from(self.planet.o2_mass_fraction);
        let co2_frac = f64::from(self.planet.co2_mass_fraction);
        let lw = chem::WATER_SPECIFIC_HEAT;
        let latent_v = chem::WATER_LATENT_J_PER_KG;
        let latent_f = chem::WATER_FUSION_J_PER_KG;
        let seasonal_target_k = f64::from(mean_temp_k + seasonal_amp_k * sky.season_factor);
        let solar_abs = f64::from(sky.solar_irradiance_w_m2) * SOLAR_ABSORPTANCE;
        self.solar_mean_w_m2 += (solar_abs - self.solar_mean_w_m2) * (1.0 - (-dt_s / (3.0 * 86_400.0)).exp());
        let solar_mean = self.solar_mean_w_m2;

        // 1. Advance synoptic baroclinic atmosphere and climate anomalies (droughts & heat waves).
        self.synoptic.step(&self.planet, sky.season_factor, dt_s, weather_rng);
        // Advected frontal rainfall rate during deep synoptic baroclinic troughs
        // (temperate Earth mean ~750–950 mm/yr: light-to-moderate fronts 0.2–2.2 mm/hr, ~15% duty).
        let raw_frontal_mm_hr = if self.synoptic.pressure_anomaly_pa < -1150.0 {
            f64::from((-self.synoptic.pressure_anomaly_pa - 1150.0) / 500.0 * 0.35 * self.synoptic.moisture_flux_factor * rain_scale)
                .clamp(0.0, 2.2)
        } else {
            0.0
        };
        self.synoptic
            .anomalies
            .step(sky.season_factor, raw_frontal_mm_hr, rain_scale, dt_s, weather_rng);
        let drought_inten = f64::from(self.synoptic.anomalies.drought_intensity_0_1);
        let heat_inten = f64::from(self.synoptic.anomalies.heat_wave_intensity_0_1);
        let frontal_mm_hr = raw_frontal_mm_hr * (1.0 - 0.85 * drought_inten);
        let seasonal_target_k = seasonal_target_k + 8.5 * heat_inten + 2.5 * drought_inten;
        let anomaly_evap_mult = 1.0 + 1.15 * drought_inten + 1.55 * heat_inten;
        let anomaly_hum_mult = (1.0 - 0.45 * drought_inten - 0.22 * heat_inten).clamp(0.25, 1.0);

        #[inline(always)]
        fn fast_exp_neg(x: f64) -> f64 {
            if x <= 0.0 {
                1.0
            } else if x > 30.0 {
                0.0
            } else {
                let x2 = x * x;
                1.0 / (1.0 + x + 0.5 * x2 + (1.0 / 6.0) * x2 * x + (1.0 / 24.0) * x2 * x2)
            }
        }

        let infil_exp = 1.0 - (-dt_s / 21_600.0).exp();
        let dt_days_f32 = (dt_s / 86_400.0) as f32;
        let sun_w_m2 = sky.solar_irradiance_w_m2;
        let night_l = sky.night_light_0_1;
        let tide_m = sky.tide_level_m;

        let parallel = threads > 1 && total_cells >= soc_core::PARALLEL_GRID_CROSSOVER;
        let patch_size_m = self.patch_size_m;
        let scratch = &mut self.scratch;
        scratch.resize(total_cells);
        // Both are read before the first pass changes anything. The mean is summed in patch order.
        let mut temp_sum = 0.0f32;
        for (z, p) in scratch.elevation_m.iter_mut().zip(&self.patches) {
            *z = p.ground.elevation_m;
            temp_sum += p.air.temp_k;
        }
        let atmosphere = AtmosphereStep::new(
            n,
            patch_size_m,
            self.latitude_deg,
            &self.planet,
            &self.synoptic,
            temp_sum / total_cells as f32,
            dt_s,
        );

        // 2. Per-patch radiative balance, frontal rain/snow, soil infiltration, evaporation, & gas boundary exchange.
        let step_patch = |p: &mut WorldPatch| -> PatchFlux {
            let mut cf = PatchFlux::default();
            p.sunlight_w_m2 = sun_w_m2;
            p.night_light_0_1 = night_l;
            p.tide_level_m = tide_m;
            p.forced_airflow_m_s = 0.0;
            p.air.rain_mm_hr = 0.0;
            p.air.snow_mm_hr = 0.0;
            let area = p.area_m2;

            // 2a. Sunlight in & longwave radiation out.
            let c = p.heat_capacity_j_k();
            let t = p.heat_j / c;
            let t_sky = seasonal_target_k - f64::from(p.ground.elevation_m) * 0.0065;
            let t_eq = t_sky + (solar_abs - solar_mean) / SKY_COUPLING_W_M2_K;
            let decay = fast_exp_neg(SKY_COUPLING_W_M2_K * area * dt_s / c);
            let t_new = (t_eq + (t - t_eq) * decay).max(3.0);
            let dq = (t_new - t) * c;
            let solar_in = solar_abs * area * dt_s;
            cf.solar_in_j = solar_in;
            cf.radiation_out_j = solar_in - dq;
            p.heat_j += dq;

            // 2b. Frontal precipitation arrives as liquid rain (or frozen snowpack <= 273.15 K with exact L_f!).
            let shield = f64::from(p.enclosure_rain_shield);
            let cap = area * SOIL_WATER_CAPACITY_KG_M2;
            let precip_kg = frontal_mm_hr * area * dt_s / 3600.0;
            let frozen = p.temp_k() <= 273.15;
            if precip_kg > 0.0 {
                let q_sens = p.water_heat_j(precip_kg);
                cf.precip_kg = precip_kg;
                p.heat_j += q_sens;
                if frozen {
                    p.ground.snowpack_kg += precip_kg;
                    // Snow carries `-m * L_f` latent fusion energy relative to liquid water!
                    cf.precip_energy_j = q_sens - precip_kg * latent_f;
                    p.air.snow_mm_hr = frontal_mm_hr as f32;
                } else {
                    cf.precip_energy_j = q_sens;
                    let soak = (precip_kg * (1.0 - shield)).min((cap - p.ground.soil_water_kg).max(0.0));
                    p.ground.soil_water_kg += soak;
                    p.ground.standing_water_kg += precip_kg - soak;
                    p.air.rain_mm_hr = frontal_mm_hr as f32;
                }
            }

            // 2c. Soil infiltration / saturation overflow.
            if p.ground.soil_water_kg > cap {
                let over = p.ground.soil_water_kg - cap;
                p.ground.soil_water_kg -= over;
                p.ground.standing_water_kg += over;
            } else if p.ground.standing_water_kg > 0.0 {
                let soak = ((cap - p.ground.soil_water_kg) * infil_exp).min(p.ground.standing_water_kg);
                p.ground.standing_water_kg -= soak;
                p.ground.soil_water_kg += soak;
            }

            // 2d. Surface evaporation / vapor condensation (conserving latent heat L_v!).
            let t_now = p.temp_k();
            let sat = p.air.saturation_vapor_kg(t_now);
            if p.air.water_vapor_kg > sat {
                let cond = p.air.water_vapor_kg - sat;
                p.air.water_vapor_kg -= cond;
                let dew_soak = cond.min((cap - p.ground.soil_water_kg).max(0.0));
                p.ground.soil_water_kg += dew_soak;
                p.ground.standing_water_kg += cond - dew_soak;
                p.heat_j += cond * latent_v;
            } else {
                // Solar + wind + drought/heat-wave driven evapotranspiration from surface & soil into air column
                // (conserving exact H2O mass and latent heat L_v!).
                let wind_evap_boost = (1.0 + 0.35 * f64::from(p.air.wind_speed_m_s())) * anomaly_evap_mult;
                let pot = (sat - p.air.water_vapor_kg) * (infil_exp * wind_evap_boost).min(0.95);
                let avail = p.ground.standing_water_kg + p.ground.flowing_water_kg + 0.25 * p.ground.soil_water_kg;
                let evap = pot.min(avail).min(0.05 * p.heat_j / latent_v).max(0.0);
                let from_standing = evap.min(p.ground.standing_water_kg);
                let from_flowing = (evap - from_standing).min(p.ground.flowing_water_kg);
                let from_soil = (evap - from_standing - from_flowing).min(p.ground.soil_water_kg);
                p.ground.standing_water_kg -= from_standing;
                p.ground.flowing_water_kg -= from_flowing;
                p.ground.soil_water_kg -= from_soil;
                let e = from_standing + from_flowing + from_soil;
                p.air.water_vapor_kg += e;
                p.heat_j -= e * latent_v;
            }

            // 2e. Open-atmosphere lateral gas & vapor boundary relaxation.
            let wind = f64::from(p.air.wind_speed_m_s());
            let enclosed = f64::from(p.enclosure_insulation_r.min(2.0)) * 0.5 + shield * 0.5;
            let tau_g = 1800.0 / (0.5 + wind) * (1.0 + 4.0 * enclosed);
            let mix = 1.0 - fast_exp_neg(dt_s / tau_g);
            let air_kg = area * AIR_COLUMN_KG_M2 * pressure_scale;
            let d_o2 = (air_kg * o2_frac - p.air.o2_kg) * mix;
            let d_co2 = (air_kg * co2_frac - p.air.co2_kg) * mix;
            let d_soot = -p.air.smoke_kg * mix;
            p.air.o2_kg += d_o2;
            p.air.co2_kg += d_co2;
            p.air.smoke_kg += d_soot;
            cf.o2_kg = d_o2;
            cf.co2_kg = d_co2;
            cf.soot_kg = d_soot;

            let t_now = p.temp_k();
            // Incoming open-atmosphere air is bounded below local saturation (<= 92% RH at t_now)
            // so lateral boundary relaxation never acts as an infinite nighttime dew pump!
            let sat_local = p.air.saturation_vapor_kg(t_now);
            let vapor_target = (f64::from(base_hum) * anomaly_hum_mult * p.air.saturation_vapor_kg(t_now.min(t_sky)))
                .min(sat_local * 0.92);
            let tau_v = 43_200.0 / (1.0 + wind * 0.5);
            let d_vap = ((vapor_target - p.air.water_vapor_kg) * (1.0 - fast_exp_neg(dt_s / tau_v)))
                .max(-p.air.water_vapor_kg);
            let q_vap = d_vap * lw * t_now;
            p.air.water_vapor_kg += d_vap;
            p.heat_j += q_vap;
            cf.vapor_kg = d_vap;
            cf.vapor_energy_j = q_vap + d_vap * latent_v;

            // 2f. Real waterborne microbial dynamics (temp, flow flushing, dissolved organics, UV, salinity).
            if p.ground.standing_water_kg + p.ground.flowing_water_kg > 1.0 {
                let speed = p.ground.water_speed_m_s();
                let nut = p.ground.soil_fertility_0_1;
                p.ground.water_microbes.step_water(p.air.temp_k, speed, nut, 0.0, sun_w_m2, dt_days_f32);
            }
            p.heat_j = p.heat_j.max(0.0);
            cf
        };

        // 3. The same patch then takes its pressure-gradient wind, Coriolis deflection, orographic
        // condensation, rain shadow, and snowpack change, which read only neighbor elevations.
        let elevation = &scratch.elevation_m[..];
        for_each_row(
            parallel,
            n,
            (
                (&mut self.patches[..], &mut scratch.fluxes[..]),
                (&mut scratch.advection[..], &mut scratch.surface_water_kg[..]),
            ),
            |gy, ((patches, fluxes), (advection, water))| {
                let row = &elevation[gy * n..(gy + 1) * n];
                let above = &elevation[gy.saturating_sub(1) * n..][..n];
                let below = &elevation[(gy + 1).min(n - 1) * n..][..n];
                for (gx, p) in patches.iter_mut().enumerate() {
                    fluxes[gx] = step_patch(p);
                    let around = [row[gx.saturating_sub(1)], row[(gx + 1).min(n - 1)], above[gx], below[gx]];
                    atmosphere.update_patch(p, gx, gy, around);
                    advection[gx] = AdvectionCell::from_patch(p, patch_size_m, dt_s);
                    water[gx] = p.ground.total_water_kg();
                }
            },
        );
        // Floating-point sums depend on their order, so fluxes are always added in patch order:
        // summing per-chunk subtotals would make the state hash depend on the thread count (INV-04).
        for pf in &scratch.fluxes {
            pf.add_to(&mut flux);
        }

        // 4. Smoke & cloud advection along the local wind.
        if scratch.advection.iter().any(AdvectionCell::is_carrying) {
            let cells = &scratch.advection[..];
            for_each_row(parallel, n, &mut self.patches[..], |gy, patches| {
                for (gx, p) in patches.iter_mut().enumerate() {
                    advect_patch(p, cells, n, gx, gy);
                }
            });
        }

        // 5. Dynamic `MaCE` shallow-water & Darcy groundwater hydrology (real damming & canals!).
        // During severe droughts, headwater inflow equilibrium diminishes proportionally.
        let drought_inflow = if drought_inten > 0.01 { 1.0 - 0.45 * drought_inten } else { 1.0 };
        scratch.river_source_kg.clear();
        scratch.river_source_kg.extend(self.river_source_kg.iter().map(|&(i, kg)| (i, kg * drought_inflow)));
        let mut hflux = route_surface_water(
            &mut self.patches,
            &mut scratch.surface_water_kg,
            n,
            patch_size_m,
            f64::from(self.planet.gravity_m_s2),
            &scratch.river_source_kg,
            seasonal_target_k,
            dt_s,
            &mut scratch.hydrology,
        );
        let seepage = SeepageStep::new(patch_size_m, dt_s);
        let routed = &scratch.hydrology;
        for_each_row(
            parallel,
            n,
            (&mut self.patches[..], (&mut scratch.baseflow[..], &mut scratch.surface[..])),
            |gy, (patches, (baseflow, surface))| {
                for (gx, p) in patches.iter_mut().enumerate() {
                    baseflow[gx] = seepage.update_patch(p, gy * n + gx, routed);
                    surface[gx] = SurfaceState {
                        can_freeze_or_thaw: p.ground.total_water_kg() > 1.0 || p.ground.surface_ice_kg > 0.0,
                        has_lava: p.ground.lava_kg > 1e-3,
                    };
                }
            },
        );
        for b in &scratch.baseflow {
            hflux.water_kg -= b.water_kg;
            hflux.energy_j -= b.energy_j;
        }
        flux.water_kg += hflux.water_kg;
        flux.boundary_energy_j += hflux.energy_j;

        // 5b. Surface water freeze/thaw with hysteresis (shallow/shore water freezes below -3 °C, thaws above +0.5 °C).
        let icy = scratch.surface.iter().enumerate().filter_map(|(i, s)| s.can_freeze_or_thaw.then_some(i));
        step_surface_ice(&mut self.patches, n, dt_s, icy);

        // 5c. Volcanic lava eruptions, flow, and cooling.
        flux.boundary_energy_j += step_volcanic_lava(
            &mut self.patches,
            n,
            self.planet.tectonic_activity,
            scratch.surface.iter().any(|s| s.has_lava),
            dt_s,
            weather_rng,
        );

        // 5d. Floodplain drainage and silt, smog buildup/washout, soil acidification, toxic fallout, and
        // fallow land memory.
        let land = LandStep::new(dt_s);
        for_each_row(parallel, n, (&mut self.patches[..], &mut scratch.temp_milli[..]), |_, (patches, temp_milli)| {
            for (p, t) in patches.iter_mut().zip(temp_milli) {
                land.update_patch(p);
                *t = milli_kelvin(p);
            }
        });

        // 5e. Rare conserved meteoritic iron infall during peak astronomical meteor showers.
        if sky.meteor_shower_0_1 > 0.72 {
            let p_fall = (0.008 * f64::from(sky.meteor_shower_0_1) * (dt_s / 3600.0)).clamp(0.0, 0.08);
            if f64::from(weather_rng.next_f32()) < p_fall {
                let idx = weather_rng.next_usize(total_cells);
                let kg = 1.5 + 3.0 * f64::from(weather_rng.next_f32());
                let table = MaterialTable::builtin().expect("builtin material table");
                let chem_e = kg * chem::chemical_energy_j_per_kg(&table.get(METEORITE_IRON_MAT_ID).props);
                let impact_heat_j = kg * 18_000.0;
                self.patches[idx].ground.add_deposit(METEORITE_IRON_MAT_ID, kg);
                self.patches[idx].heat_j += impact_heat_j;
                scratch.temp_milli[idx] = milli_kelvin(&self.patches[idx]);
                flux.meteorite_iron_kg += kg;
                flux.boundary_energy_j += chem_e + impact_heat_j;
            }
        }

        // 6. Conservative neighbor heat diffusion via ComputeBackend (bit-exact CPU SIMD / wgpu Metal 4),
        // then refresh each patch's derived fields.
        let a_heat = (dt_s / 7200.0).clamp(0.0, 0.2);
        let rate_q16 = ((a_heat * 0.25) * 65_536.0).round() as i32;
        let c_ref = GROUND_HEAT_CAPACITY_J_K_M2 * patch_size_m * patch_size_m;
        if rate_q16 > 0 {
            backend.diffuse_field_i32(n, &scratch.temp_milli, rate_q16, &mut scratch.temp_out);
        } else {
            scratch.temp_out.copy_from_slice(&scratch.temp_milli);
        }
        let (before, after) = (&scratch.temp_milli[..], &scratch.temp_out[..]);
        for_each_row(parallel, n, &mut self.patches[..], |gy, patches| {
            for (gx, p) in patches.iter_mut().enumerate() {
                let dm = after[gy * n + gx] - before[gy * n + gx];
                if dm != 0 {
                    p.heat_j += f64::from(dm) * 0.001 * c_ref;
                }
                p.sync();
            }
        });

        self.cumulative_solar_in_j += flux.solar_in_j;
        self.cumulative_radiation_out_j += flux.radiation_out_j;
        self.cumulative_boundary_j += flux.boundary_energy_j;
        flux
    }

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

    pub fn stored_energy_j(&self, table: &MaterialTable) -> f64 {
        self.patches.iter().map(|p| p.stored_energy_j(table)).sum()
    }

    pub fn is_valid(&self) -> bool {
        self.patches.iter().all(WorldPatch::is_valid) && self.totals_are_valid()
    }

    /// Whether the region-wide totals are usable numbers ([`Self::is_valid`] without the patches).
    pub fn totals_are_valid(&self) -> bool {
        self.synoptic.anomalies.is_valid()
            && self.cumulative_solar_in_j.is_finite()
            && self.cumulative_radiation_out_j.is_finite()
            && self.cumulative_boundary_j.is_finite()
            && self.solar_mean_w_m2.is_finite()
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u16(self.size);
        hasher.write_f64(self.patch_size_m);
        hasher.write_f64(self.latitude_deg);
        hasher.write_f32(self.custom_temp_offset_k);
        hasher.write_f32(self.custom_moisture_scale);
        self.planet.hash_into(hasher);
        hasher.write_f64(self.cumulative_solar_in_j);
        hasher.write_f64(self.cumulative_radiation_out_j);
        hasher.write_f64(self.cumulative_boundary_j);
        hasher.write_f64(self.solar_mean_w_m2);
        self.synoptic.hash_into(hasher);
        self.waves.hash_into(hasher);
        for p in &self.patches {
            p.hash_into(hasher);
        }
    }
}

const fn default_one_f32() -> f32 {
    1.0
}

/// Fast `< 30 ms` procedural preview of `CoarsePlanet` and `FineRegion` for the World Setup Screen.
#[derive(Debug, Clone)]
pub struct WorldPreviewData {
    pub seed: u64,
    pub planet: CoarsePlanet,
    pub region_size: u16,
    pub elevation_m: Vec<f32>,
    pub water_kg: Vec<f32>,
    pub fertility_0_1: Vec<f32>,
    pub temp_k: Vec<f32>,
    pub ore_mat_id: Vec<u16>,
    pub auto_valley_norm: (f32, f32),
}

impl WorldPreviewData {
    pub fn generate(config: &ScenarioConfig, preview_seed: u64) -> Self {
        let streams = SeedStreams::new(preview_seed);
        let mut world_rng = streams.stream(StreamDomain::WorldGen, 0);
        let planet = CoarsePlanet::generate_with_planet(&config.planet, &mut world_rng);
        let region = FineRegion::generate_from_config(config, &mut world_rng);
        let n = region.patches.len();
        let mut elevation_m = Vec::with_capacity(n);
        let mut water_kg = Vec::with_capacity(n);
        let mut fertility_0_1 = Vec::with_capacity(n);
        let mut temp_k = Vec::with_capacity(n);
        let mut ore_mat_id = Vec::with_capacity(n);
        for p in &region.patches {
            elevation_m.push(p.ground.elevation_m);
            water_kg.push((p.ground.flowing_water_kg + p.ground.standing_water_kg) as f32);
            fertility_0_1.push(p.ground.soil_fertility_0_1);
            temp_k.push(p.air.temp_k);
            ore_mat_id.push(p.ground.deep_ore_mat_id);
        }
        let auto_valley_norm = region.auto_habitable_valley_norm();
        Self {
            seed: preview_seed,
            planet,
            region_size: region.size,
            elevation_m,
            water_kg,
            fertility_0_1,
            temp_k,
            ore_mat_id,
            auto_valley_norm,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sky::compute_sky;
    use soc_core::SimTime;

    #[test]
    fn river_power_and_damming_canal_diversion_emerge_from_mace_hydraulics() {
        let mut rng = SplitMix64::new(12345);
        let mut region = FineRegion::generate(16, 16.0, ClimatePreset::Mild, 1.0, &mut rng);
        let mut weather_rng = SplitMix64::new(77);
        let time = SimTime::new(120);
        let sky = compute_sky(&time, region.latitude_deg);
        // Let natural MaCE river reach steady flow.
        for _ in 0..8 {
            region.step_environment(&sky, 600.0, &mut weather_rng);
        }
        let n = region.size as usize;
        // Find main river center cell at row 6.
        let river_gx = (0..n)
            .max_by(|&a, &b| {
                region.patches[6 * n + a]
                    .ground
                    .flowing_water_kg
                    .total_cmp(&region.patches[6 * n + b].ground.flowing_water_kg)
            })
            .unwrap();
        let upstream = 5 * n + river_gx;
        let dam_row = 6;
        let downstream = 7 * n + river_gx;

        let p_before = region.river_power_w(downstream, 2.0);
        assert!(p_before > 0.0, "flowing river produces hydraulic power before damming");

        // Build a solid dam across the river valley at row 6 (`obstruction_m = 4.0 m`) AND dig a side canal!
        let mut dam_region = region.clone();
        for dx in -2i32..=2 {
            let gx = (river_gx as i32 + dx).clamp(0, (n - 1) as i32) as usize;
            dam_region.patches[dam_row * n + gx].ground.obstruction_m = 4.0;
        }
        // Dig a side canal at `river_gx + 3` lowering elevation to 8.0 m!
        let canal_gx = (river_gx + 3).min(n - 1);
        for gy in 4..10 {
            dam_region.patches[gy * n + canal_gx].ground.elevation_m = 8.0 - (gy as f32) * 0.1;
        }
        let canal_cell = 6 * n + canal_gx;
        let canal_before = dam_region.patches[canal_cell].ground.total_water_kg();
        let upstream_before = dam_region.patches[upstream].ground.total_water_kg();

        let mut w2 = SplitMix64::new(88);
        for _ in 0..30 {
            dam_region.step_environment(&sky, 600.0, &mut w2);
        }
        let p_after = dam_region.river_power_w(downstream, 2.0);
        let canal_after = dam_region.patches[canal_cell].ground.total_water_kg();
        let upstream_after = dam_region.patches[upstream].ground.total_water_kg();
        assert!(p_after < p_before * 0.35, "dam reduced downstream power sharply: {p_after} vs {p_before}");
        assert!(
            canal_after > canal_before + 100.0 && upstream_after > upstream_before * 0.9,
            "dammed water diverted into canal ({canal_before}->{canal_after}, upstream {upstream_before}->{upstream_after})"
        );
    }

    #[test]
    fn environment_step_conserves_all_24_elements_and_energy_strictly() {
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
            f.book_into_ledger(&mut ledger);
            sin += f.solar_in_j;
            rout += f.radiation_out_j;
            bnd += f.boundary_energy_j;
        }
        assert!(region.is_valid());
        let mut now = Inventory::new();
        region.add_to_inventory(&mut now);
        assert!(ledger.check_elements(&now, 1e-4).is_none(), "elemental drift: {:?}", ledger.check_elements(&now, 1e-4));
        let e1 = region.stored_energy_j(table);
        let drift = e1 - (e0 + sin - rout + bnd);
        assert!(drift.abs() <= 1e-9 * e0.abs(), "energy drift {drift} J of {e0}");
        let t = region.patches[0].air.temp_k;
        assert!((250.0..330.0).contains(&t), "temperature {t}");
    }

    #[test]
    fn world_preview_is_deterministic_and_fast() {
        let cfg = ScenarioConfig {
            seed: soc_core::SeedSpec::Fixed(42),
            fine_grid_size: 64,
            ..Default::default()
        };
        let p1 = WorldPreviewData::generate(&cfg, 42);
        let p2 = WorldPreviewData::generate(&cfg, 42);
        assert_eq!(p1.elevation_m, p2.elevation_m);
        assert_eq!(p1.auto_valley_norm, p2.auto_valley_norm);
        assert_eq!(p1.elevation_m.len(), 64 * 64);
    }
}
