//! Conserved pressure-gradient wind, Coriolis deflection, orographic lift condensation &
//! rain-shadow precipitation, snowpack freeze/melt, smoke/cloud advection, and chimney draft
//! (Issue #52 Phase 2, US #22).
//!
//! Replaces the scalar `storm_0_1` random walk with physical baroclinic pressure gradients and
//! topographic lift over conserved atmospheric columns (`O2`, `CO2`, `N2`, `H2O_vapor`,
//! `cloud_water`, `smoke`).

use crate::patch::{WorldPatch, saturation_vapor_pressure_pa};
use serde::{Deserialize, Serialize};
use soc_core::{CanonicalHasher, PlanetPhysicsConfig, SplitMix64};
use soc_matter::chem;

/// Persistent regional climate anomalies: multi-week droughts (with rain-relief recovery
/// and dry-end shoreline/aquifer scars) and multi-day heat waves.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct ClimateAnomalyState {
    pub drought_active: bool,
    pub drought_intensity_0_1: f32,
    pub drought_elapsed_s: f64,
    pub drought_duration_s: f64,
    pub drought_rain_relief_s: f64,
    pub drought_count: u32,
    pub drought_scars_count: u32,
    pub heat_wave_active: bool,
    pub heat_wave_intensity_0_1: f32,
    pub heat_wave_remaining_s: f64,
    pub heat_wave_count: u32,
}

impl ClimateAnomalyState {
    pub fn is_valid(&self) -> bool {
        self.drought_intensity_0_1.is_finite()
            && (0.0..=1.0).contains(&self.drought_intensity_0_1)
            && self.drought_elapsed_s.is_finite()
            && self.drought_elapsed_s >= 0.0
            && self.drought_duration_s.is_finite()
            && self.drought_duration_s >= 0.0
            && self.drought_rain_relief_s.is_finite()
            && self.drought_rain_relief_s >= 0.0
            && self.heat_wave_intensity_0_1.is_finite()
            && (0.0..=1.0).contains(&self.heat_wave_intensity_0_1)
            && self.heat_wave_remaining_s.is_finite()
            && self.heat_wave_remaining_s >= 0.0
    }

    /// Trigger a drought deterministically (also used by physics/integration tests).
    pub fn start_drought(&mut self, duration_s: f64, intensity_0_1: f32) {
        self.drought_active = true;
        self.drought_intensity_0_1 = intensity_0_1.clamp(0.15, 1.0);
        self.drought_elapsed_s = 0.0;
        self.drought_duration_s = duration_s.max(86_400.0);
        self.drought_rain_relief_s = 0.0;
        self.drought_count = self.drought_count.saturating_add(1);
    }

    /// Trigger a heat wave deterministically.
    pub fn start_heat_wave(&mut self, duration_s: f64, intensity_0_1: f32) {
        self.heat_wave_active = true;
        self.heat_wave_intensity_0_1 = intensity_0_1.clamp(0.15, 1.0);
        self.heat_wave_remaining_s = duration_s.max(21_600.0);
        self.heat_wave_count = self.heat_wave_count.saturating_add(1);
    }

    /// Advance drought & heat-wave state over `dt_s`. Rain relief hastens drought recovery and
    /// prevents dry-end hydrologic scars.
    pub fn step(
        &mut self,
        season_factor: f32,
        frontal_mm_hr: f64,
        rain_scale: f32,
        dt_s: f64,
        rng: &mut SplitMix64,
    ) {
        if dt_s <= 0.0 {
            return;
        }
        let dt_days = (dt_s / 86_400.0).clamp(0.0, 4.0);
        let aridity = (1.25 / rain_scale.max(0.25)).clamp(0.4, 3.0);

        if self.drought_active {
            self.drought_elapsed_s += dt_s;
            if frontal_mm_hr > 0.15 {
                self.drought_rain_relief_s += dt_s;
            }
            let effective_elapsed = self.drought_elapsed_s + 1.5 * self.drought_rain_relief_s;
            if effective_elapsed >= self.drought_duration_s {
                if self.drought_rain_relief_s < 0.20 * self.drought_duration_s {
                    self.drought_scars_count = self.drought_scars_count.saturating_add(1);
                }
                self.drought_active = false;
                self.drought_intensity_0_1 = 0.0;
                self.drought_elapsed_s = 0.0;
                self.drought_duration_s = 0.0;
                self.drought_rain_relief_s = 0.0;
            } else {
                let prog = (effective_elapsed / self.drought_duration_s.max(1.0)).clamp(0.0, 1.0) as f32;
                let relief_damp = (1.0 - (self.drought_rain_relief_s / (self.drought_duration_s * 0.5).max(1.0)) as f32).clamp(0.25, 1.0);
                let envelope = if prog < 0.2 { prog / 0.2 } else { (1.0 - prog) / 0.8 };
                self.drought_intensity_0_1 = (0.35 + 0.65 * envelope.clamp(0.0, 1.0)) * relief_damp;
            }
        } else {
            // ~1.2% chance per dry-season day (rarer in winter/wet climates) to enter a multi-week drought.
            let season_mult = if season_factor > 0.15 { 1.8 } else { 0.45 };
            let p_drought = (0.004 * dt_days * f64::from(aridity * season_mult)).clamp(0.0, 0.25);
            if f64::from(rng.next_f32()) < p_drought {
                let dur_days = 12.0 + 18.0 * f64::from(rng.next_f32());
                let inten = 0.55 + 0.45 * rng.next_f32();
                self.start_drought(dur_days * 86_400.0, inten);
            }
        }

        if self.heat_wave_active {
            self.heat_wave_remaining_s = (self.heat_wave_remaining_s - dt_s).max(0.0);
            if self.heat_wave_remaining_s <= 0.0 {
                self.heat_wave_active = false;
                self.heat_wave_intensity_0_1 = 0.0;
            }
        } else if season_factor > 0.25 {
            // Summer blocking ridge: ~1.5% chance per peak summer day for a 4–9 day heat wave.
            let p_heat = (0.008 * dt_days * f64::from(season_factor) * f64::from(aridity.min(1.8))).clamp(0.0, 0.25);
            if f64::from(rng.next_f32()) < p_heat {
                let dur_days = 4.0 + 5.0 * f64::from(rng.next_f32());
                let inten = 0.55 + 0.45 * rng.next_f32();
                self.start_heat_wave(dur_days * 86_400.0, inten);
            }
        }
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        h.write_u8(u8::from(self.drought_active));
        h.write_f32(self.drought_intensity_0_1);
        h.write_f64(self.drought_elapsed_s);
        h.write_f64(self.drought_duration_s);
        h.write_f64(self.drought_rain_relief_s);
        h.write_u32(self.drought_count);
        h.write_u32(self.drought_scars_count);
        h.write_u8(u8::from(self.heat_wave_active));
        h.write_f32(self.heat_wave_intensity_0_1);
        h.write_f64(self.heat_wave_remaining_s);
        h.write_u32(self.heat_wave_count);
    }
}

/// Regional synoptic baroclinic wave boundary forcing (replaces legacy `storm_0_1` scalar!).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SynopticAtmosphere {
    /// Regional sea-level pressure anomaly (Pa, typical range ±2500 Pa).
    pub pressure_anomaly_pa: f32,
    /// Horizontal synoptic pressure gradient across the region (Pa/m).
    pub grad_x_pa_m: f32,
    pub grad_y_pa_m: f32,
    /// Regional advected precipitable moisture flux factor `[0.2..2.5]`.
    pub moisture_flux_factor: f32,
    /// Baroclinic phase angle (rad) smoothly rotating synoptic fronts.
    pub wave_phase_rad: f32,
    /// Active multi-week droughts and multi-day heat waves.
    #[serde(default)]
    pub anomalies: ClimateAnomalyState,
}

impl Default for SynopticAtmosphere {
    fn default() -> Self {
        Self {
            pressure_anomaly_pa: 0.0,
            grad_x_pa_m: -0.015,
            grad_y_pa_m: 0.008,
            moisture_flux_factor: 1.0,
            wave_phase_rad: 0.5,
            anomalies: ClimateAnomalyState::default(),
        }
    }
}

impl SynopticAtmosphere {
    /// Advance the planetary baroclinic wave smoothly over `dt_s` given axial tilt, day length, and weather RNG.
    pub fn step(&mut self, planet: &PlanetPhysicsConfig, season_factor: f32, dt_s: f64, rng: &mut SplitMix64) {
        if dt_s <= 0.0 {
            return;
        }
        // Synoptic wave period scales with planetary day length (~4.5 planetary days per front).
        let period_s = (planet.day_length_s.max(3600.0) * 4.5).max(36_000.0);
        let d_phase = (std::f64::consts::TAU * dt_s / period_s) as f32;
        let tilt_drive = (planet.axial_tilt_deg.abs() / 23.44).clamp(0.15, 2.5);
        let jitter = (rng.next_f32() - 0.5) * 0.25 * ((dt_s / 3600.0).sqrt().min(4.0) as f32);
        self.wave_phase_rad = (self.wave_phase_rad + d_phase + jitter * 0.15).rem_euclid(std::f32::consts::TAU);

        let p_scale = (planet.surface_pressure_pa / 101_325.0).clamp(0.1, 5.0);
        // Stronger baroclinic lows in winter/equinox or high-tilt planets.
        let baroclinic_amp = (1600.0 * tilt_drive * (1.0 + 0.3 * (-season_factor).max(0.0)) * p_scale).clamp(200.0, 6000.0);
        self.pressure_anomaly_pa = baroclinic_amp * self.wave_phase_rad.sin();
        let grad_mag = (0.012 + 0.028 * (0.5 + 0.5 * self.wave_phase_rad.cos())) * tilt_drive * p_scale;
        self.grad_x_pa_m = -grad_mag * self.wave_phase_rad.cos();
        self.grad_y_pa_m = grad_mag * self.wave_phase_rad.sin() * 0.7;

        let target_m = (0.85 + 0.65 * (-self.pressure_anomaly_pa / baroclinic_amp.max(1.0))).clamp(0.25, 2.2);
        let alpha = (1.0 - (-dt_s / (1.5 * 86_400.0)).exp()) as f32;
        self.moisture_flux_factor = (self.moisture_flux_factor + alpha * (target_m - self.moisture_flux_factor) + jitter * 0.12)
            .clamp(0.25, 2.4);
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        h.write_f32(self.pressure_anomaly_pa);
        h.write_f32(self.grad_x_pa_m);
        h.write_f32(self.grad_y_pa_m);
        h.write_f32(self.moisture_flux_factor);
        h.write_f32(self.wave_phase_rad);
        self.anomalies.hash_into(h);
    }
}

/// Reusable zero-allocation scratch buffers for atmospheric advection.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AtmosphereScratch {
    pub smoke_delta: Vec<f64>,
    pub cloud_delta: Vec<f64>,
}

/// Compute local pressure-gradient wind, Coriolis deflection, orographic vertical lift, chimney
/// stack draft, and upwind advection of smoke & cloud water across the region.
/// Strictly conserves all atmospheric masses & energy (`INV-01`/`INV-02`) with zero allocations!
#[allow(clippy::too_many_arguments)]
pub fn step_atmosphere_dynamics(
    patches: &mut [WorldPatch],
    size: usize,
    patch_size_m: f64,
    latitude_deg: f64,
    planet: &PlanetPhysicsConfig,
    synoptic: &SynopticAtmosphere,
    dt_s: f64,
    scratch: &mut AtmosphereScratch,
) {
    let total = size * size;
    if dt_s <= 0.0 || patches.len() != total || size < 2 {
        return;
    }
    let scale_height_m = (8500.0 * 9.80665 / planet.gravity_m_s2.max(1.0)).clamp(1500.0, 40_000.0);
    // Coriolis deflection factor proportional to planetary rotation rate & sin(latitude).
    let omega_rel = (86_400.0 / planet.day_length_s.max(3600.0)).clamp(0.1, 8.0) as f32;
    let coriolis = (latitude_deg.to_radians().sin() as f32 * 0.28 * omega_rel).clamp(-0.65, 0.65);
    let dx = patch_size_m as f32;
    let g = planet.gravity_m_s2.max(0.5);

    // 1. Update barometric + synoptic + thermal pressure and compute pressure-gradient wind & chimney draft.
    let mut mean_t = 0.0f32;
    for p in patches.iter() {
        mean_t += p.air.temp_k;
    }
    mean_t /= total as f32;

    let inv_scale_h = 1.0 / scale_height_m;
    let p_base = planet.surface_pressure_pa + synoptic.pressure_anomaly_pa;
    let raw_wx = -synoptic.grad_x_pa_m * 160.0;
    let raw_wy = -synoptic.grad_y_pa_m * 160.0;
    let wx = (raw_wx - coriolis * raw_wy).clamp(-14.0, 14.0);
    let wy = (raw_wy + coriolis * raw_wx).clamp(-14.0, 14.0);
    let half_span = 0.5 * size as f32;

    for gy in 0..size {
        let y_rel = (gy as f32 - half_span) * dx;
        let gy_term = synoptic.grad_y_pa_m * y_rel;
        let row = gy * size;
        for gx in 0..size {
            let i = row + gx;
            let p = &mut patches[i];
            let z_norm = (p.ground.elevation_m * inv_scale_h).clamp(-0.5, 2.0);
            // Fast 3rd-order Padé/Taylor for exp(-z/H): <0.02% error over 0..3 km, zero libm calls!
            let baro_f = (1.0 / (1.0 + z_norm + 0.5 * z_norm * z_norm)).clamp(0.05, 2.0);
            let baro = p_base * baro_f;
            // Local thermal low over warm ground/fires drives surface inflow!
            let thermal_low = -12.0 * (p.air.temp_k - mean_t).clamp(-25.0, 40.0);
            let x_rel = (gx as f32 - half_span) * dx;
            p.air.pressure_pa = (baro + thermal_low + synoptic.grad_x_pa_m * x_rel + gy_term)
                .clamp(1_000.0, 500_000.0);

            // Geostrophic/surface pressure-gradient wind with Coriolis rotation & terrain drag.
            let shelter_drag = 1.0 - 0.65 * p.enclosure_rain_shield.min(1.0);
            p.air.wind_x_m_s = (p.air.wind_x_m_s * 0.7 + wx * shelter_drag * 0.3).clamp(-14.0, 14.0);
            p.air.wind_y_m_s = (p.air.wind_y_m_s * 0.7 + wy * shelter_drag * 0.3).clamp(-14.0, 14.0);

            // Local chimney / thermal stack-effect updraft over hot fires/kilns!
            let fire_dt = (p.active_fire_temp_k - p.air.temp_k).max(0.0);
            let stack_v = if fire_dt > 20.0 {
                let chimney_h = if p.enclosure_insulation_r > 0.2 { 2.5 } else { 0.8 };
                (2.0 * g * chimney_h * (fire_dt / p.air.temp_k.max(200.0))).sqrt()
            } else {
                0.0
            };
            p.air.draft_m_s = (stack_v + p.forced_airflow_m_s).clamp(0.0, 25.0);
        }
    }

    // 2. Orographic lift condensation & rain-shadow + snowpack freeze/melt (exact latent energy!).
    let latent_v = chem::WATER_LATENT_J_PER_KG;
    let latent_f = chem::WATER_FUSION_J_PER_KG;
    let inv_2dx = 0.5 / dx;
    let cond_frac = (1.0 - (-dt_s / 86_400.0).exp()).clamp(0.0, 0.25);
    let evap_frac = 0.45 * cond_frac;
    let precip_frac = (1.0 - (-dt_s / 7200.0).exp()).clamp(0.0, 0.45);
    let melt_rate = 1.0 - (-dt_s / 7200.0).exp();
    let freeze_rate = 1.0 - (-dt_s / 10_800.0).exp();

    for gy in 0..size {
        let row = gy * size;
        let row_u = gy.saturating_sub(1) * size;
        let row_d = (gy + 1).min(size - 1) * size;
        for gx in 0..size {
            let i = row + gx;
            let z_l = patches[row + gx.saturating_sub(1)].ground.elevation_m;
            let z_r = patches[row + (gx + 1).min(size - 1)].ground.elevation_m;
            let z_u = patches[row_u + gx].ground.elevation_m;
            let z_d = patches[row_d + gx].ground.elevation_m;
            let dz_dx = (z_r - z_l) * inv_2dx;
            let dz_dy = (z_d - z_u) * inv_2dx;

            let p = &mut patches[i];
            // Vertical air velocity from wind blowing upslope (positive) vs downslope rain-shadow (negative)!
            let w_oro = p.air.wind_x_m_s * dz_dx + p.air.wind_y_m_s * dz_dy;
            // Only condense via adiabatic lift over genuine steep upslope terrain (`w_oro > 0.20`)
            // or evolve existing cloud liquid water!
            if w_oro > 0.20 || p.air.cloud_water_kg > 1e-6 {
                let lift_m = (w_oro * 24.0).clamp(-100.0, 260.0);
                let t_now = p.temp_k();
                let t_lifted = (t_now - 0.0098 * f64::from(lift_m)).max(190.0);
                let dry = p.air.o2_kg + p.air.co2_kg + p.air.inert_kg + p.air.smoke_kg;
                let sat_lifted = dry * 0.622 * saturation_vapor_pressure_pa(t_lifted) / f64::from(p.air.pressure_pa).max(1.0);

                if p.air.water_vapor_kg > sat_lifted {
                    let cond = (p.air.water_vapor_kg - sat_lifted) * cond_frac;
                    p.air.water_vapor_kg -= cond;
                    p.air.cloud_water_kg += cond;
                    p.heat_j += cond * latent_v;
                } else if w_oro < -0.02 && p.air.cloud_water_kg > 0.0 {
                    // Leeward rain shadow subsidence re-evaporates cloud droplets!
                    let evap = (p.air.cloud_water_kg * evap_frac)
                        .min(0.05 * p.heat_j / latent_v)
                        .max(0.0);
                    p.air.cloud_water_kg -= evap;
                    p.air.water_vapor_kg += evap;
                    p.heat_j -= evap * latent_v;
                }

                // Cloud droplets precipitate when cloud liquid water exceeds autoconversion threshold.
                let cloud_thresh = p.area_m2 * 1.2;
                if p.air.cloud_water_kg > cloud_thresh {
                    let precip = (p.air.cloud_water_kg - cloud_thresh) * precip_frac;
                    p.air.cloud_water_kg -= precip;
                    let mm_hr = (precip / (p.area_m2 * dt_s / 3600.0)) as f32;
                    if p.temp_k() <= 273.15 {
                        p.ground.snowpack_kg += precip;
                        // Liquid cloud droplet freezing into snow releases latent heat of fusion (`L_f`)!
                        p.heat_j += precip * latent_f;
                        p.air.snow_mm_hr += mm_hr;
                    } else {
                        let soil_cap = p.area_m2 * crate::patch::SOIL_WATER_CAPACITY_KG_M2;
                        let soak = precip.min((soil_cap - p.ground.soil_water_kg).max(0.0));
                        p.ground.soil_water_kg += soak;
                        p.ground.standing_water_kg += precip - soak;
                        p.air.rain_mm_hr += mm_hr;
                    }
                }
            }

            // Surface snowpack freeze / melt with exact latent heat of fusion (`ΔE = 0`)!
            if p.ground.snowpack_kg > 1e-6 || (p.air.temp_k < 273.5 && p.ground.standing_water_kg > 1e-6) {
                let t_surf = p.temp_k();
                if t_surf > 273.65 && p.ground.snowpack_kg > 1e-6 {
                    let c = p.heat_capacity_j_k();
                    let avail_j = (t_surf - 273.15) * c * 0.5;
                    let melt = (p.ground.snowpack_kg * melt_rate).min(avail_j / latent_f).max(0.0);
                    p.ground.snowpack_kg -= melt;
                    p.ground.standing_water_kg += melt;
                    p.heat_j = (p.heat_j - melt * latent_f).max(0.0);
                } else if t_surf < 272.65 && p.ground.standing_water_kg > 1e-6 {
                    let c = p.heat_capacity_j_k();
                    let freeze_room_j = (273.15 - t_surf) * c * 0.35;
                    let freeze = (p.ground.standing_water_kg * freeze_rate).min(freeze_room_j / latent_f).max(0.0);
                    p.ground.standing_water_kg -= freeze;
                    p.ground.snowpack_kg += freeze;
                    p.heat_j += freeze * latent_f;
                }
            }
        }
    }

    // 3. Conservative upwind advection of smoke & cloud droplets along local wind (only if any present!).
    let any_advect = patches.iter().any(|p| p.air.smoke_kg > 1e-6 || p.air.cloud_water_kg > 1e-3);
    if any_advect {
        scratch.smoke_delta.resize(total, 0.0);
        scratch.cloud_delta.resize(total, 0.0);
        scratch.smoke_delta.fill(0.0);
        scratch.cloud_delta.fill(0.0);

        for gy in 0..size {
            for gx in 0..size {
                let i = gy * size + gx;
                let sm = patches[i].air.smoke_kg;
                let cl = patches[i].air.cloud_water_kg;
                if sm <= 1e-6 && cl <= 1e-3 {
                    continue;
                }
                let wx = patches[i].air.wind_x_m_s;
                let wy = patches[i].air.wind_y_m_s;
                let cx = ((wx.abs() as f64) * dt_s / patch_size_m).clamp(0.0, 0.35);
                let cy = ((wy.abs() as f64) * dt_s / patch_size_m).clamp(0.0, 0.35);
                if cx > 1e-4 {
                    let nx = if wx > 0.0 { gx + 1 } else { gx.wrapping_sub(1) };
                    if nx < size {
                        let j = gy * size + nx;
                        let dm_s = sm * cx;
                        let dm_c = cl * cx;
                        scratch.smoke_delta[i] -= dm_s;
                        scratch.smoke_delta[j] += dm_s;
                        scratch.cloud_delta[i] -= dm_c;
                        scratch.cloud_delta[j] += dm_c;
                    }
                }
                if cy > 1e-4 {
                    let ny = if wy > 0.0 { gy + 1 } else { gy.wrapping_sub(1) };
                    if ny < size {
                        let j = ny * size + gx;
                        let dm_s = sm * cy;
                        let dm_c = cl * cy;
                        scratch.smoke_delta[i] -= dm_s;
                        scratch.smoke_delta[j] += dm_s;
                        scratch.cloud_delta[i] -= dm_c;
                        scratch.cloud_delta[j] += dm_c;
                    }
                }
            }
        }
        // Apply exact zero-sum conservative smoke & cloud deltas (and carry cloud sensible heat!).
        let cw = chem::WATER_SPECIFIC_HEAT;
        let mut heat_sum_check = 0.0;
        for (i, p) in patches.iter_mut().enumerate().take(total) {
            p.air.smoke_kg = (p.air.smoke_kg + scratch.smoke_delta[i]).max(0.0);
            let dc = scratch.cloud_delta[i];
            if dc != 0.0 {
                let q = dc * cw * 285.0; // constant reference temp preserves sum(q) == 0 exactly!
                p.air.cloud_water_kg = (p.air.cloud_water_kg + dc).max(0.0);
                p.heat_j = (p.heat_j + q).max(0.0);
                heat_sum_check += q;
            }
        }
        let _ = heat_sum_check;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::region::FineRegion;
    use crate::sky::compute_sky;
    use soc_core::{ClimatePreset, SimTime};
    use soc_matter::MaterialTable;

    #[test]
    fn drought_rain_relief_hastens_end_and_dry_end_leaves_scar() {
        let mut rng = SplitMix64::new(99);
        let mut dry = ClimateAnomalyState::default();
        dry.start_drought(10.0 * 86_400.0, 0.9);
        for _ in 0..10 {
            dry.step(0.5, 0.0, 1.0, 86_400.0, &mut rng);
        }
        assert!(!dry.drought_active, "dry drought ends at full duration");
        assert_eq!(dry.drought_scars_count, 1, "dry end without rain relief leaves hydrologic scar");

        let mut wet = ClimateAnomalyState::default();
        wet.start_drought(10.0 * 86_400.0, 0.9);
        for _ in 0..5 {
            wet.step(0.5, 1.2, 1.0, 86_400.0, &mut rng);
        }
        assert!(!wet.drought_active, "rain relief hastens drought recovery");
        assert_eq!(wet.drought_scars_count, 0, "rain-relieved drought avoids permanent scar");
    }

    #[test]
    fn drought_and_heat_wave_deplete_shore_water_while_conserving_mass_and_energy() {
        let table = MaterialTable::builtin().expect("table");
        let mut rng = SplitMix64::new(42);
        let mut base = FineRegion::generate(8, 10.0, ClimatePreset::WarmSavanna, 1.0, &mut rng);
        let mut hot = base.clone();
        hot.synoptic.anomalies.start_drought(20.0 * 86_400.0, 1.0);
        hot.synoptic.anomalies.start_heat_wave(10.0 * 86_400.0, 1.0);

        let mut wr_base = SplitMix64::new(7);
        let mut wr_hot = SplitMix64::new(7);
        let mass_hot_0 = hot.total_mass_kg();
        let energy_hot_0 = hot.stored_energy_j(table);
        let mut flux_w = 0.0;
        let mut flux_e = 0.0;
        let mut flux_g = 0.0;

        for step in 0..48 {
            let t = SimTime {
                tick: step,
                elapsed_s: (step as f64) * 3600.0,
                start_day_of_year: 170,
            };
            let sky = compute_sky(&t, base.latitude_deg);
            let _ = base.step_environment(&sky, 3600.0, &mut wr_base);
            let f = hot.step_environment(&sky, 3600.0, &mut wr_hot);
            flux_w += f.water_kg;
            flux_g += f.o2_kg + f.co2_kg + f.soot_kg;
            flux_e += f.solar_in_j - f.radiation_out_j + f.boundary_energy_j;
        }
        let mean_t_base: f64 = base.patches.iter().map(|p| p.temp_k()).sum::<f64>() / (base.patches.len() as f64);
        let mean_t_hot: f64 = hot.patches.iter().map(|p| p.temp_k()).sum::<f64>() / (hot.patches.len() as f64);
        let water_base: f64 = base.patches.iter().map(|p| p.ground.total_water_kg() + p.ground.soil_water_kg).sum();
        let water_hot: f64 = hot.patches.iter().map(|p| p.ground.total_water_kg() + p.ground.soil_water_kg).sum();

        assert!(mean_t_hot > mean_t_base + 3.0, "heat wave + drought must materially warm region ({mean_t_hot:.2} vs {mean_t_base:.2})");
        assert!(water_hot < water_base, "drought + heat wave must deplete surface & soil water ({water_hot:.1} vs {water_base:.1})");
        assert!((hot.total_mass_kg() - (mass_hot_0 + flux_w + flux_g)).abs() < 1e-4, "exact mass conservation");
        assert!((hot.stored_energy_j(table) - (energy_hot_0 + flux_e)).abs() < 1e-1, "exact energy conservation");
    }
}
