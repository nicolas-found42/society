use serde::{Deserialize, Serialize};
use soc_core::{CanonicalHasher, PlanetPhysicsConfig, SimTime};
use std::f64::consts::PI;

const EARTH_SOLAR_SURFACE_RATIO: f64 = 1000.0 / 1361.0;
const LUNAR_CYCLE_DAYS: f64 = 29.53;

/// Pure deterministic astronomical forcing function of time, latitude, and planetary dials.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SkyState {
    pub sun_elevation_rad: f32,
    pub solar_irradiance_w_m2: f32,
    pub moon_phase_0_1: f32,
    pub night_light_0_1: f32,
    pub tide_level_m: f32,
    /// -1.0 deep winter .. +1.0 peak summer.
    pub season_factor: f32,
}

impl SkyState {
    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_f32(self.sun_elevation_rad);
        hasher.write_f32(self.solar_irradiance_w_m2);
        hasher.write_f32(self.moon_phase_0_1);
        hasher.write_f32(self.night_light_0_1);
        hasher.write_f32(self.tide_level_m);
        hasher.write_f32(self.season_factor);
    }
}

pub fn compute_sky(time: &SimTime, latitude_deg: f64) -> SkyState {
    compute_sky_with_planet(time, latitude_deg, &PlanetPhysicsConfig::default())
}

pub fn compute_sky_with_planet(
    time: &SimTime,
    latitude_deg: f64,
    planet: &PlanetPhysicsConfig,
) -> SkyState {
    let lat_rad = latitude_deg.to_radians();
    let day_len = planet.day_length_s.max(3600.0);
    let year_days = f64::from(planet.year_days.max(30));
    let elapsed_days = time.elapsed_s / day_len;
    let day = (f64::from(time.start_day_of_year) + elapsed_days).rem_euclid(year_days);
    let hour = (elapsed_days * 24.0 + 8.0).rem_euclid(24.0);

    // Solar declination peaks near ~47% through the year (equinox ~22%).
    let year_angle = 2.0 * PI * (day - 0.219 * year_days) / year_days;
    let tilt_rad = f64::from(planet.axial_tilt_deg).to_radians();
    let decl = tilt_rad * year_angle.sin();
    let hour_angle = (hour - 12.0) * (PI / 12.0);

    let sin_elev = lat_rad.sin() * decl.sin() + lat_rad.cos() * decl.cos() * hour_angle.cos();
    let sun_elevation = sin_elev.clamp(-1.0, 1.0).asin();
    let surface_peak = f64::from(planet.solar_constant_w_m2) * EARTH_SOLAR_SURFACE_RATIO;
    let solar_irradiance = if sin_elev > 0.0 {
        (surface_peak * sin_elev) as f32
    } else {
        0.0
    };

    let lunar_angle = 2.0 * PI * (elapsed_days / LUNAR_CYCLE_DAYS);
    let moon_phase = (0.5 * (1.0 - lunar_angle.cos())) as f32;
    let night_light = (0.04 + 0.25 * moon_phase) * if sin_elev <= 0.0 { 1.0 } else { 0.0 };

    // Semidiurnal tide modulated by lunar spring/neap cycle and inverse gravity.
    let g_scale = (9.80665 / f64::from(planet.gravity_m_s2.max(1.0))).clamp(0.25, 4.0);
    let tide_angle = 2.0 * PI * (time.elapsed_s / (0.5175 * day_len));
    let tide_amp = (0.8 + 0.4 * (2.0 * lunar_angle).cos().abs()) * g_scale;
    let tide_level_m = (tide_amp * tide_angle.sin()) as f32;

    let season_factor = year_angle.sin() as f32;

    SkyState {
        sun_elevation_rad: sun_elevation as f32,
        solar_irradiance_w_m2: solar_irradiance,
        moon_phase_0_1: moon_phase,
        night_light_0_1: night_light,
        tide_level_m,
        season_factor,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sky_has_day_night_and_seasons() {
        let noon_summer = SimTime {
            tick: 0,
            elapsed_s: 4.0 * 3600.0,
            start_day_of_year: 172,
        };
        let midnight_winter = SimTime {
            tick: 0,
            elapsed_s: 16.0 * 3600.0,
            start_day_of_year: 355,
        };
        let s1 = compute_sky(&noon_summer, 42.0);
        let s2 = compute_sky(&midnight_winter, 42.0);
        assert!(s1.solar_irradiance_w_m2 > 700.0);
        assert_eq!(s2.solar_irradiance_w_m2, 0.0);
        assert!(s1.season_factor > 0.8);
        assert!(s2.season_factor < -0.8);
    }

    #[test]
    fn sky_respects_solar_constant_and_axial_tilt() {
        let t = SimTime {
            tick: 0,
            elapsed_s: 4.0 * 3600.0,
            start_day_of_year: 172,
        };
        let low_sun = PlanetPhysicsConfig {
            solar_constant_w_m2: 680.5,
            axial_tilt_deg: 0.0,
            ..Default::default()
        };
        let s_def = compute_sky(&t, 42.0);
        let s_low = compute_sky_with_planet(&t, 42.0, &low_sun);
        assert!(s_low.solar_irradiance_w_m2 < s_def.solar_irradiance_w_m2 * 0.65);
    }
}
