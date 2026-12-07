use serde::{Deserialize, Serialize};
use std::f64::consts::PI;
use th_core::{CanonicalHasher, SimTime};

const SOLAR_CONSTANT_W_M2: f64 = 1000.0;
const AXIAL_TILT_RAD: f64 = 23.44 * PI / 180.0;
const LUNAR_CYCLE_DAYS: f64 = 29.53;

/// Subsystem A: Pure deterministic function of time and latitude.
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
    let lat_rad = latitude_deg.to_radians();
    let day = time.day_of_year();
    let hour = time.hour_of_day();

    // Solar declination peaks near day 172 (summer solstice).
    let year_angle = 2.0 * PI * (day - 80.0) / 365.0;
    let decl = AXIAL_TILT_RAD * year_angle.sin();
    let hour_angle = (hour - 12.0) * (PI / 12.0);

    let sin_elev = lat_rad.sin() * decl.sin() + lat_rad.cos() * decl.cos() * hour_angle.cos();
    let sun_elevation = sin_elev.clamp(-1.0, 1.0).asin();
    let solar_irradiance = if sin_elev > 0.0 {
        (SOLAR_CONSTANT_W_M2 * sin_elev) as f32
    } else {
        0.0
    };

    let lunar_angle = 2.0 * PI * (time.total_days() / LUNAR_CYCLE_DAYS);
    let moon_phase = (0.5 * (1.0 - lunar_angle.cos())) as f32;
    let night_light = (0.04 + 0.25 * moon_phase) * if sin_elev <= 0.0 { 1.0 } else { 0.0 };

    // Semidiurnal tide modulated by lunar spring/neap cycle.
    let tide_angle = 2.0 * PI * (time.elapsed_s / (12.42 * 3600.0));
    let tide_amp = 0.8 + 0.4 * (2.0 * lunar_angle).cos().abs();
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
            elapsed_s: 4.0 * 3600.0, // hour = (4 + 8) = 12
            start_day_of_year: 172,
        };
        let midnight_winter = SimTime {
            tick: 0,
            elapsed_s: 16.0 * 3600.0, // hour = 24 -> 0
            start_day_of_year: 355,
        };
        let s1 = compute_sky(&noon_summer, 42.0);
        let s2 = compute_sky(&midnight_winter, 42.0);
        assert!(s1.solar_irradiance_w_m2 > 700.0);
        assert_eq!(s2.solar_irradiance_w_m2, 0.0);
        assert!(s1.season_factor > 0.8);
        assert!(s2.season_factor < -0.8);
    }
}
