use serde::{Deserialize, Serialize};
use th_core::{CanonicalHasher, SettlementId, SplitMix64, WorldPos};

/// Milestone 4: Cheaper summarized mode for far-away human settlements.
/// Strictly conserves people, goods, and knowledge, and supports M7 inter-settlement signal links.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SummarizedSettlement {
    pub id: SettlementId,
    pub pos: WorldPos,
    pub population: u32,
    pub stored_food_kg: f32,
    pub stored_water_l: f32,
    pub refined_metal_kg: f32,
    pub distinct_rules: u32,
    pub recorded_rules: u32,
    pub max_temp_k: f32,
    pub switching_freq_hz: f64,
    pub signal_range_m: f32,
    pub signal_bitrate_bps: f64,
    pub symbols_received: u64,
}

impl SummarizedSettlement {
    pub fn new(id: SettlementId, pos: WorldPos, population: u32) -> Self {
        Self {
            id,
            pos,
            population,
            stored_food_kg: (population as f32) * 12.0,
            stored_water_l: (population as f32) * 20.0,
            refined_metal_kg: 0.0,
            distinct_rules: 8,
            recorded_rules: 0,
            max_temp_k: 850.0,
            switching_freq_hz: 0.0,
            signal_range_m: 0.0,
            signal_bitrate_bps: 0.0,
            symbols_received: 0,
        }
    }

    /// Macro-step update conserving people, food/water stocks, and knowledge growth.
    pub fn step_macro(&mut self, dt_days: f32, season_factor: f32, rng: &mut SplitMix64) {
        if self.population == 0 || dt_days <= 0.0 {
            return;
        }
        let pop_f = self.population as f32;
        let harvest_mult = (0.75 + 0.45 * season_factor).clamp(0.25, 1.3);
        let food_in = pop_f * 0.72 * harvest_mult * dt_days;
        let food_out = pop_f * 0.65 * dt_days;
        self.stored_food_kg = (self.stored_food_kg + food_in - food_out).max(0.0);

        let water_in = pop_f * 2.7 * dt_days;
        let water_out = pop_f * 2.5 * dt_days;
        self.stored_water_l = (self.stored_water_l + water_in - water_out).max(0.0);

        // Births/deaths conserve population coherently with food surplus.
        let food_days = self.stored_food_kg / (pop_f * 0.65).max(0.1);
        if food_days > 10.0 && rng.next_f32() < 0.0012 * dt_days {
            self.population += 1;
        } else if food_days < 0.5 && rng.next_f32() < 0.004 * dt_days {
            self.population = self.population.saturating_sub(1);
            // Unrecorded rules can erode on death; recorded rules survive!
            if self.distinct_rules > self.recorded_rules {
                self.distinct_rules -= 1;
            }
        }

        // Knowledge accumulates when surplus is positive.
        if food_days > 6.0 && rng.next_f32() < 0.015 * dt_days {
            self.distinct_rules = self.distinct_rules.saturating_add(1);
            if self.distinct_rules > 25 {
                self.recorded_rules = self.recorded_rules.saturating_add(1).min(self.distinct_rules);
            }
        }
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u64(self.id.raw());
        hasher.write_f64(self.pos.x_m);
        hasher.write_f64(self.pos.y_m);
        hasher.write_u32(self.population);
        hasher.write_f32(self.stored_food_kg);
        hasher.write_f32(self.stored_water_l);
        hasher.write_f32(self.refined_metal_kg);
        hasher.write_u32(self.distinct_rules);
        hasher.write_u32(self.recorded_rules);
        hasher.write_f32(self.max_temp_k);
        hasher.write_f64(self.switching_freq_hz);
        hasher.write_f32(self.signal_range_m);
        hasher.write_f64(self.signal_bitrate_bps);
        hasher.write_u64(self.symbols_received);
    }
}
