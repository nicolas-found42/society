use serde::{Deserialize, Serialize};

pub const SECONDS_PER_MINUTE: f64 = 60.0;
pub const SECONDS_PER_HOUR: f64 = 3_600.0;
pub const SECONDS_PER_DAY: f64 = 86_400.0;
pub const DAYS_PER_YEAR: f64 = 365.0;
pub const SECONDS_PER_YEAR: f64 = SECONDS_PER_DAY * DAYS_PER_YEAR;

/// Variable time-stepping tiers chosen purely from world state (PRD 3.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CadenceTier {
    /// 1/60 s — active strikes, fractures, fast reactions, circuits.
    Fast,
    /// 0.25 s — event-driven thinking ceiling (4 Hz).
    Thinking,
    /// 60 s — body needs, local weather, condition & decay.
    Body,
    /// 3600 s — macro growth, far-away counts, regional weather, ageing.
    Macro,
}

impl CadenceTier {
    #[inline]
    pub const fn dt_seconds(self) -> f64 {
        match self {
            Self::Fast => 1.0 / 60.0,
            Self::Thinking => 0.25,
            Self::Body => 60.0,
            Self::Macro => 3600.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SimTime {
    pub tick: u64,
    pub elapsed_s: f64,
    pub start_day_of_year: u16,
}

impl SimTime {
    pub const fn new(start_day_of_year: u16) -> Self {
        Self {
            tick: 0,
            elapsed_s: 0.0,
            start_day_of_year,
        }
    }

    #[inline]
    pub fn advance(&mut self, dt_s: f64) {
        self.tick = self.tick.wrapping_add(1);
        self.elapsed_s += dt_s;
    }

    #[inline]
    pub fn total_days(&self) -> f64 {
        self.elapsed_s / SECONDS_PER_DAY
    }

    #[inline]
    pub fn total_years(&self) -> f64 {
        self.elapsed_s / SECONDS_PER_YEAR
    }

    /// Fractional day of year in [0.0, 365.0).
    #[inline]
    pub fn day_of_year(&self) -> f64 {
        (f64::from(self.start_day_of_year) + self.total_days()) % DAYS_PER_YEAR
    }

    /// Fractional hour of day in [0.0, 24.0).
    #[inline]
    pub fn hour_of_day(&self) -> f64 {
        ((self.elapsed_s % SECONDS_PER_DAY) / SECONDS_PER_HOUR + 8.0) % 24.0
    }
}
