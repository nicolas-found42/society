use serde::{Deserialize, Serialize};
use soc_core::{CanonicalHasher, PlanetPhysicsConfig, SimTime};
use std::f64::consts::PI;

const EARTH_SOLAR_SURFACE_RATIO: f64 = 1000.0 / 1361.0;
const LUNAR_CYCLE_DAYS: f64 = 29.53;

/// Notable astronomical sky event currently visible in the region.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SkyEventKind {
    #[default]
    None,
    SolarEclipse,
    LunarEclipse,
    MeteorShower,
    Aurora,
}

impl SkyEventKind {
    #[inline]
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::None => 0,
            Self::SolarEclipse => 1,
            Self::LunarEclipse => 2,
            Self::MeteorShower => 3,
            Self::Aurora => 4,
        }
    }
}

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
    /// Solar or lunar eclipse obscuration `[0..1]`.
    #[serde(default)]
    pub eclipse_obscuration_0_1: f32,
    /// Orbital debris stream meteor shower intensity `[0..1]` (active at night during stream windows).
    #[serde(default)]
    pub meteor_shower_0_1: f32,
    /// Geomagnetic aurora curtain intensity `[0..1]` (active at night at mid/high latitudes).
    #[serde(default)]
    pub aurora_intensity_0_1: f32,
    /// Dominant notable astronomical sky event currently occurring.
    #[serde(default)]
    pub active_event: SkyEventKind,
}

impl SkyState {
    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_f32(self.sun_elevation_rad);
        hasher.write_f32(self.solar_irradiance_w_m2);
        hasher.write_f32(self.moon_phase_0_1);
        hasher.write_f32(self.night_light_0_1);
        hasher.write_f32(self.tide_level_m);
        hasher.write_f32(self.season_factor);
        hasher.write_f32(self.eclipse_obscuration_0_1);
        hasher.write_f32(self.meteor_shower_0_1);
        hasher.write_f32(self.aurora_intensity_0_1);
        hasher.write_u8(self.active_event.as_u8());
    }

    /// Named lunar phase bracket (`New`, `Waxing Crescent`, `First Quarter`, `Waxing Gibbous`,
    /// `Full`, `Waning Gibbous`, `Last Quarter`, `Waning Crescent`) from elapsed time.
    pub fn lunar_phase_label(elapsed_days: f64) -> &'static str {
        let frac = (elapsed_days / LUNAR_CYCLE_DAYS).rem_euclid(1.0);
        match ((frac * 8.0 + 0.5).floor() as usize) % 8 {
            0 => "new moon",
            1 => "waxing crescent",
            2 => "first quarter",
            3 => "waxing gibbous",
            4 => "full moon",
            5 => "waning gibbous",
            6 => "last quarter",
            _ => "waning crescent",
        }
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

    // 1. Syzygy eclipses: lunar orbital nodes align roughly every 177.2 days (6 synodic months).
    // Solar eclipse occurs at New Moon (`moon_phase < 0.015`) during midday (`sin_elev > 0.25`);
    // lunar eclipse occurs at Full Moon (`moon_phase > 0.985`) during night (`sin_elev <= 0.0`).
    const ECLIPSE_SEASON_DAYS: f64 = 177.18;
    let node_phase = ((elapsed_days + 29.53) / ECLIPSE_SEASON_DAYS).rem_euclid(1.0);
    // Real lunar eclipse seasons span ~34 days (±17 d ≈ ±0.095 of 177.18 d) so each node crossing
    // pairs a New-Moon solar eclipse with a Full-Moon lunar eclipse ~14.8 days apart.
    let near_node = node_phase.min(1.0 - node_phase) < 0.095;
    let mut eclipse_obscuration_0_1 = 0.0f32;
    let mut active_event = SkyEventKind::None;
    let mut solar_irradiance = solar_irradiance;
    let mut night_light = (0.04 + 0.25 * moon_phase) * if sin_elev <= 0.0 { 1.0 } else { 0.0 };

    if near_node && moon_phase < 0.015 && sin_elev > 0.25 && (hour - 12.0).abs() < 1.5 {
        let align = (1.0 - ((hour - 12.0).abs() / 1.5)) as f32;
        let phase_align = (1.0 - moon_phase / 0.015).clamp(0.0, 1.0);
        eclipse_obscuration_0_1 = (align * phase_align).clamp(0.0, 1.0);
        if eclipse_obscuration_0_1 > 0.15 {
            solar_irradiance *= 1.0 - 0.92 * eclipse_obscuration_0_1;
            active_event = SkyEventKind::SolarEclipse;
        }
    } else if near_node && moon_phase > 0.985 && sin_elev <= 0.0 {
        let phase_align = ((moon_phase - 0.985) / 0.015).clamp(0.0, 1.0);
        eclipse_obscuration_0_1 = phase_align;
        if eclipse_obscuration_0_1 > 0.15 {
            night_light *= 1.0 - 0.65 * eclipse_obscuration_0_1;
            active_event = SkyEventKind::LunarEclipse;
        }
    }

    // 2. Annual orbital debris stream meteor showers (two seasonal peaks per year, visible at night).
    let year_frac = (day / year_days).rem_euclid(1.0);
    let dist_stream_a = (year_frac - 0.37).abs().min(1.0 - (year_frac - 0.37).abs());
    let dist_stream_b = (year_frac - 0.78).abs().min(1.0 - (year_frac - 0.78).abs());
    let nearest_stream = dist_stream_a.min(dist_stream_b);
    let meteor_shower_0_1 = if sin_elev <= 0.0 && nearest_stream < 0.012 {
        (1.0 - nearest_stream / 0.012) as f32
    } else {
        0.0
    };
    if active_event == SkyEventKind::None && meteor_shower_0_1 > 0.25 {
        active_event = SkyEventKind::MeteorShower;
    }

    // 3. Geomagnetic auroras: solar-wind substorm beat (~27-day solar rotation) visible at night
    // at mid/high latitudes (`|lat| >= 35°`), stronger in winter/equinox cold months.
    let season_factor = year_angle.sin() as f32;
    let lat_weight = ((latitude_deg.abs() - 32.0) / 30.0).clamp(0.0, 1.0) as f32;
    let solar_rot_wave = (2.0 * PI * (elapsed_days / 27.27)).sin() as f32;
    let sub_beat = (2.0 * PI * (elapsed_days / 6.8)).cos() as f32;
    let aurora_intensity_0_1 = if sin_elev <= 0.0 && lat_weight > 0.0 && season_factor < 0.35 {
        let raw = (solar_rot_wave * sub_beat - 0.55) / 0.45;
        (raw.max(0.0) * lat_weight).clamp(0.0, 1.0)
    } else {
        0.0
    };
    if aurora_intensity_0_1 > 0.15 {
        night_light = (night_light + 0.08 * aurora_intensity_0_1).min(0.45);
        if active_event == SkyEventKind::None {
            active_event = SkyEventKind::Aurora;
        }
    }

    // Semidiurnal tide modulated by lunar spring/neap cycle and inverse gravity.
    let g_scale = (9.80665 / f64::from(planet.gravity_m_s2.max(1.0))).clamp(0.25, 4.0);
    let tide_angle = 2.0 * PI * (time.elapsed_s / (0.5175 * day_len));
    let tide_amp = (0.8 + 0.4 * (2.0 * lunar_angle).cos().abs()) * g_scale;
    let tide_level_m = (tide_amp * tide_angle.sin()) as f32;

    SkyState {
        sun_elevation_rad: sun_elevation as f32,
        solar_irradiance_w_m2: solar_irradiance,
        moon_phase_0_1: moon_phase,
        night_light_0_1: night_light,
        tide_level_m,
        season_factor,
        eclipse_obscuration_0_1,
        meteor_shower_0_1,
        aurora_intensity_0_1,
        active_event,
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

    #[test]
    fn astronomical_events_fire_solar_eclipse_meteor_shower_and_aurora() {
        let mut saw_solar_eclipse = false;
        let mut saw_lunar_eclipse = false;
        let mut saw_meteor = false;
        let mut saw_aurora = false;
        let mut normal_noon_irr = 0.0f32;
        let mut eclipse_noon_irr = f32::MAX;

        // Scan 1 year at 2-hour resolution at 52° N latitude.
        for step in 0..(365 * 12) {
            let t = SimTime {
                tick: step,
                elapsed_s: (step as f64) * 7200.0,
                start_day_of_year: 1,
            };
            let s = compute_sky(&t, 52.0);
            match s.active_event {
                SkyEventKind::SolarEclipse => {
                    saw_solar_eclipse = true;
                    eclipse_noon_irr = eclipse_noon_irr.min(s.solar_irradiance_w_m2);
                }
                SkyEventKind::LunarEclipse => saw_lunar_eclipse = true,
                SkyEventKind::MeteorShower => saw_meteor = true,
                SkyEventKind::Aurora => saw_aurora = true,
                SkyEventKind::None => {
                    if s.sun_elevation_rad > 0.6 {
                        normal_noon_irr = normal_noon_irr.max(s.solar_irradiance_w_m2);
                    }
                }
            }
        }
        assert!(saw_solar_eclipse, "annual scan must hit syzygy solar eclipse");
        assert!(
            eclipse_noon_irr < normal_noon_irr * 0.5,
            "solar eclipse must physically attenuate sunlight ({eclipse_noon_irr:.1} vs {normal_noon_irr:.1})"
        );
        assert!(saw_lunar_eclipse, "annual scan must hit lunar eclipse");
        assert!(saw_meteor, "annual scan must hit orbital meteor shower window");
        assert!(saw_aurora, "high-latitude night scan must hit geomagnetic aurora");
        assert_eq!(SkyState::lunar_phase_label(0.0), "new moon");
        assert_eq!(SkyState::lunar_phase_label(LUNAR_CYCLE_DAYS * 0.5), "full moon");
    }
}
