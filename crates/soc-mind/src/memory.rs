use crate::senses::{ObsVec, SenseProfile};
use serde::{Deserialize, Serialize};
use soc_core::CanonicalHasher;

/// All 21 physical operators (PRD 5.3 / OQ-17) plus basic survival/social/skill actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum ActionOp {
    // 7 Mechanical operators
    Strike = 0,
    Grind = 1,
    Bend = 2,
    Cut = 3,
    Bind = 4,
    Spin = 5,
    Press = 6,
    // 4 Thermal operators
    Heat = 7,
    Cool = 8,
    Insulate = 9,
    Ventilate = 10,
    // 5 Chemical operators
    Mix = 11,
    Dissolve = 12,
    Ferment = 13,
    React = 14,
    Refine = 15,
    // 5 Electromagnetic operators
    Conduct = 16,
    Induce = 17,
    Store = 18,
    Switch = 19,
    Radiate = 20,
    // Embodied survival & social actions
    Forage = 21,
    Drink = 22,
    Rest = 23,
    Flee = 24,
    PlantSeed = 25,
    TendAnimal = 26,
    MarkRecord = 27,
    ReadRecord = 28,
    ShareFood = 29,
    TeachNearby = 30,
    BundledSkill = 31,
    SeekComfort = 32,
    SeekCompany = 33,
}

impl ActionOp {
    pub const PHYSICAL_OPS: [ActionOp; 21] = [
        Self::Strike,
        Self::Grind,
        Self::Bend,
        Self::Cut,
        Self::Bind,
        Self::Spin,
        Self::Press,
        Self::Heat,
        Self::Cool,
        Self::Insulate,
        Self::Ventilate,
        Self::Mix,
        Self::Dissolve,
        Self::Ferment,
        Self::React,
        Self::Refine,
        Self::Conduct,
        Self::Induce,
        Self::Store,
        Self::Switch,
        Self::Radiate,
    ];

    pub const BASIC_EXPLORE_OPS: [ActionOp; 6] = [
        Self::Strike,
        Self::Grind,
        Self::Bind,
        Self::Heat,
        Self::Mix,
        Self::Insulate,
    ];

    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Strike),
            1 => Some(Self::Grind),
            2 => Some(Self::Bend),
            3 => Some(Self::Cut),
            4 => Some(Self::Bind),
            5 => Some(Self::Spin),
            6 => Some(Self::Press),
            7 => Some(Self::Heat),
            8 => Some(Self::Cool),
            9 => Some(Self::Insulate),
            10 => Some(Self::Ventilate),
            11 => Some(Self::Mix),
            12 => Some(Self::Dissolve),
            13 => Some(Self::Ferment),
            14 => Some(Self::React),
            15 => Some(Self::Refine),
            16 => Some(Self::Conduct),
            17 => Some(Self::Induce),
            18 => Some(Self::Store),
            19 => Some(Self::Switch),
            20 => Some(Self::Radiate),
            21 => Some(Self::Forage),
            22 => Some(Self::Drink),
            23 => Some(Self::Rest),
            24 => Some(Self::Flee),
            25 => Some(Self::PlantSeed),
            26 => Some(Self::TendAnimal),
            27 => Some(Self::MarkRecord),
            28 => Some(Self::ReadRecord),
            29 => Some(Self::ShareFood),
            30 => Some(Self::TeachNearby),
            31 => Some(Self::BundledSkill),
            32 => Some(Self::SeekComfort),
            33 => Some(Self::SeekCompany),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct PropInterval {
    pub min: f32,
    pub max: f32,
    /// false = this property does not matter to the rule.
    pub active: bool,
}

impl PropInterval {
    pub const fn inactive() -> Self {
        Self {
            min: 0.0,
            max: 0.0,
            active: false,
        }
    }

    pub fn around(val: f32, half_width: f32) -> Self {
        Self {
            min: val - half_width,
            max: val + half_width,
            active: true,
        }
    }

    pub fn contains(&self, val: f32) -> bool {
        !self.active || (val >= self.min && val <= self.max)
    }

    pub fn midpoint(&self) -> f32 {
        0.5 * (self.min + self.max)
    }

    pub fn span(&self) -> f32 {
        (self.max - self.min).abs()
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_f32(self.min);
        hasher.write_f32(self.max);
        hasher.write_u8(u8::from(self.active));
    }
}

/// Perceived physical outcome vector of an action (no material IDs, no English labels).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct OutcomeVec {
    pub sharpness_gain: f32,
    pub heat_gain_k: f32,
    /// Food energy taken in (MJ).
    pub food_or_water_gain: f32,
    /// Water drunk (kg).
    #[serde(default)]
    pub water_gain: f32,
    pub shelter_gain: f32,
    pub voltage_gain_v: f32,
    pub signal_gain: f32,
    pub pain_incurred: f32,
}

impl OutcomeVec {
    pub fn mse(&self, other: &Self) -> f32 {
        let d0 = self.sharpness_gain - other.sharpness_gain;
        let d1 = (self.heat_gain_k - other.heat_gain_k) / 500.0;
        let d2 = self.food_or_water_gain - other.food_or_water_gain;
        let d3 = self.shelter_gain - other.shelter_gain;
        let d4 = self.voltage_gain_v - other.voltage_gain_v;
        let d5 = self.signal_gain - other.signal_gain;
        let d6 = self.pain_incurred - other.pain_incurred;
        let d7 = self.water_gain - other.water_gain;
        (d0 * d0 + d1 * d1 + d2 * d2 + d3 * d3 + d4 * d4 + d5 * d5 + d6 * d6 + d7 * d7) / 8.0
    }

    pub fn utility_magnitude(&self) -> f32 {
        self.sharpness_gain.max(0.0)
            + (self.heat_gain_k.max(0.0) / 400.0)
            + self.food_or_water_gain.max(0.0)
            + self.water_gain.max(0.0)
            + self.shelter_gain.max(0.0)
            + self.voltage_gain_v.max(0.0)
            + self.signal_gain.max(0.0)
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_f32(self.sharpness_gain);
        hasher.write_f32(self.heat_gain_k);
        hasher.write_f32(self.food_or_water_gain);
        hasher.write_f32(self.shelter_gain);
        hasher.write_f32(self.voltage_gain_v);
        hasher.write_f32(self.signal_gain);
        hasher.write_f32(self.pain_incurred);
        hasher.write_f32(self.water_gain);
    }

    /// The component of this outcome that serves `goal`.
    pub fn component(&self, goal: Goal) -> f32 {
        match goal {
            Goal::Sharpness => self.sharpness_gain,
            Goal::Heat => self.heat_gain_k / 400.0,
            Goal::Food => self.food_or_water_gain,
            Goal::Water => self.water_gain,
            Goal::Shelter => self.shelter_gain,
            Goal::Voltage => self.voltage_gain_v,
            Goal::Signal => self.signal_gain,
        }
    }
}

/// A result a person can want: one component of [`OutcomeVec`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum Goal {
    Sharpness = 0,
    Heat = 1,
    Food = 2,
    Water = 3,
    Shelter = 4,
    Voltage = 5,
    Signal = 6,
}

impl Goal {
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Sharpness),
            1 => Some(Self::Heat),
            2 => Some(Self::Food),
            3 => Some(Self::Water),
            4 => Some(Self::Shelter),
            5 => Some(Self::Voltage),
            6 => Some(Self::Signal),
            _ => None,
        }
    }

    /// The goal that raises control axis `axis` ([T, P, vent, dT/dt, V_ext, I_uv]), if any result
    /// a person can bring about moves it.
    pub const fn for_axis(axis: usize) -> Option<Self> {
        match axis {
            0 => Some(Self::Heat),
            4 => Some(Self::Voltage),
            _ => None,
        }
    }
}

/// One cause-and-effect rule in a villager's 256-slot bank (mind_spec.md).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CausalRule {
    pub id: u16,
    pub occupied: bool,
    pub pre_a: [PropInterval; 10],
    pub pre_b: [PropInterval; 10],
    /// 6 control axes: [T, P, vent, dT/dt, V_ext, I_uv].
    pub env: [PropInterval; 6],
    pub action: ActionOp,
    pub delta_pred: OutcomeVec,
    pub mse_prev: f32,
    pub mse_curr: f32,
    pub samples: u16,
    pub last_used_tick: u32,
    pub grad_hint: [f32; 6],
    pub risk_discount: f32,
    pub stagnant_trials: u8,
    pub recorded_externally: bool,
}

impl Default for CausalRule {
    fn default() -> Self {
        Self {
            id: 0,
            occupied: false,
            pre_a: [PropInterval::inactive(); 10],
            pre_b: [PropInterval::inactive(); 10],
            env: [PropInterval::inactive(); 6],
            action: ActionOp::Forage,
            delta_pred: OutcomeVec::default(),
            mse_prev: 1.0,
            mse_curr: 1.0,
            samples: 0,
            last_used_tick: 0,
            grad_hint: [0.0; 6],
            risk_discount: 1.0,
            stagnant_trials: 0,
            recorded_externally: false,
        }
    }
}

impl CausalRule {
    /// Learning progress LP(r) = max(0, MSE_prev - MSE_curr) + beta_novel * [samples < 3] (mind_spec.md).
    pub fn learning_progress(&self, beta_novel: f32) -> f32 {
        let lp = (self.mse_prev - self.mse_curr).max(0.0);
        let novel = if self.samples < 3 { beta_novel } else { 0.0 };
        (lp + novel) * self.noise_penalty()
    }

    /// A rule whose error has stopped falling for 10 trials is penalized, so people walk away
    /// from randomness (mind_spec.md, guardrails).
    pub fn noise_penalty(&self) -> f32 {
        if self.stagnant_trials >= 10 { 0.05 } else { 1.0 }
    }

    pub fn max_gradient(&self) -> (usize, f32) {
        let mut best_axis = 0;
        let mut best_g = 0.0f32;
        for (i, &g) in self.grad_hint.iter().enumerate() {
            if g.abs() > best_g {
                best_g = g.abs();
                best_axis = i;
            }
        }
        (best_axis, best_g)
    }

    /// Physical fingerprint for deduplicating rules across population telemetry (no material IDs).
    /// Fast deterministic 64-bit SplitMix/FNV mixer (avoids full BLAKE3 setup in inner loops).
    #[inline]
    pub fn fingerprint(&self) -> u64 {
        let mut x = 0xcbf2_9ce4_8422_2325u64 ^ u64::from(self.action as u8);
        x = x.wrapping_mul(0x0000_0100_0000_01b3);
        for p in &self.pre_a {
            x ^= u64::from(p.active);
            x = x.wrapping_mul(0x0000_0100_0000_01b3);
            if p.active {
                let q = (p.midpoint() * 10.0).round() as i32 as u32;
                x ^= u64::from(q);
                x = x.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        x ^= x >> 30;
        x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x ^= x >> 27;
        x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^ (x >> 31)
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u16(self.id);
        hasher.write_u8(u8::from(self.occupied));
        if !self.occupied {
            return;
        }
        for p in &self.pre_a {
            p.hash_into(hasher);
        }
        for p in &self.pre_b {
            p.hash_into(hasher);
        }
        for e in &self.env {
            e.hash_into(hasher);
        }
        hasher.write_u8(self.action as u8);
        self.delta_pred.hash_into(hasher);
        hasher.write_f32(self.mse_prev);
        hasher.write_f32(self.mse_curr);
        hasher.write_u16(self.samples);
        hasher.write_u32(self.last_used_tick);
        for g in self.grad_hint {
            hasher.write_f32(g);
        }
        hasher.write_f32(self.risk_discount);
        hasher.write_u8(self.stagnant_trials);
        hasher.write_u8(u8::from(self.recorded_externally));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct TrialRecord {
    pub tick: u32,
    pub action: u8,
    pub error: f32,
    pub pain: f32,
    pub env_axis_swept: u8,
}

impl TrialRecord {
    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u32(self.tick);
        hasher.write_u8(self.action);
        hasher.write_f32(self.error);
        hasher.write_f32(self.pain);
        hasher.write_u8(self.env_axis_swept);
    }
}

/// Multi-step plan collapsed into one bundled skill after 5 successes (mind_spec.md).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct BundledSkill {
    pub active: bool,
    pub steps: [u8; 4],
    pub step_count: u8,
    pub success_count: u16,
    /// The [`Goal`] the bundled plan achieves.
    #[serde(default)]
    pub goal: u8,
}

impl BundledSkill {
    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u8(u8::from(self.active));
        hasher.write_bytes(&self.steps);
        hasher.write_u8(self.step_count);
        hasher.write_u16(self.success_count);
        hasher.write_u8(self.goal);
    }
}

pub const MAX_RULES: usize = 256;
pub const TRIAL_RING_LEN: usize = 64;

/// Zero-allocation fixed-capacity rule bank + 64-trial ring buffer (mind_spec.md).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuleBank {
    pub rules: Vec<CausalRule>,
    pub trials: Vec<TrialRecord>,
    pub trial_head: usize,
    pub next_rule_id: u16,
    pub skills: [BundledSkill; 16],
}

impl Default for RuleBank {
    fn default() -> Self {
        Self {
            rules: Vec::new(),
            trials: vec![TrialRecord::default(); TRIAL_RING_LEN],
            trial_head: 0,
            next_rule_id: 1,
            skills: [BundledSkill::default(); 16],
        }
    }
}

impl RuleBank {
    pub fn active_count(&self) -> usize {
        self.rules.iter().filter(|r| r.occupied).count()
    }

    pub fn record_trial(&mut self, rec: TrialRecord) {
        self.trials[self.trial_head] = rec;
        self.trial_head = (self.trial_head + 1) % TRIAL_RING_LEN;
    }

    /// Find matching rule for (action, obs_a) or allocate/evict a slot.
    pub fn update_from_experience(
        &mut self,
        action: ActionOp,
        obs_a: &ObsVec,
        env_vals: [f32; 6],
        mut actual: OutcomeVec,
        tick: u32,
        senses: &SenseProfile,
    ) {
        const SURPRISE_ERR_THRESHOLD: f32 = 0.25;
        if !senses.can_observe_axis(4) {
            actual.voltage_gain_v = 0.0;
        }

        // Look for an existing matching rule.
        let matched_idx = self.rules.iter().position(|r| {
            r.occupied
                && r.action == action
                && (0..10).all(|i| senses.precision[i] == 0.0 || r.pre_a[i].contains(obs_a.channels[i].value))
        });

        if let Some(idx) = matched_idx {
            let err = self.rules[idx].delta_pred.mse(&actual);
            self.record_trial(TrialRecord {
                tick,
                action: action as u8,
                error: err,
                pain: actual.pain_incurred,
                env_axis_swept: 0,
            });

            if err <= SURPRISE_ERR_THRESHOLD {
                // ON SUCCESS: widen intervals, inactivate irrelevant (>70% span), update gradients.
                let r = &mut self.rules[idx];
                r.mse_prev = r.mse_curr;
                r.mse_curr = 0.7 * r.mse_curr + 0.3 * err;
                if r.mse_curr >= r.mse_prev - 1e-4 {
                    r.stagnant_trials = r.stagnant_trials.saturating_add(1);
                } else {
                    r.stagnant_trials = 0;
                }
                r.samples = r.samples.saturating_add(1);
                r.last_used_tick = tick;
                if actual.pain_incurred > 0.05 {
                    r.risk_discount = (r.risk_discount * 0.8).clamp(0.1, 1.0);
                }
                // Blend prediction toward observed outcome.
                let alpha = (1.0 / f32::from(r.samples.min(10))).clamp(0.1, 0.5);
                r.delta_pred.sharpness_gain += alpha * (actual.sharpness_gain - r.delta_pred.sharpness_gain);
                r.delta_pred.heat_gain_k += alpha * (actual.heat_gain_k - r.delta_pred.heat_gain_k);
                r.delta_pred.food_or_water_gain += alpha * (actual.food_or_water_gain - r.delta_pred.food_or_water_gain);
                r.delta_pred.shelter_gain += alpha * (actual.shelter_gain - r.delta_pred.shelter_gain);
                r.delta_pred.voltage_gain_v += alpha * (actual.voltage_gain_v - r.delta_pred.voltage_gain_v);
                r.delta_pred.signal_gain += alpha * (actual.signal_gain - r.delta_pred.signal_gain);
                r.delta_pred.pain_incurred += alpha * (actual.pain_incurred - r.delta_pred.pain_incurred);
                r.delta_pred.water_gain += alpha * (actual.water_gain - r.delta_pred.water_gain);

                for i in 0..10 {
                    if senses.precision[i] == 0.0 {
                        r.pre_a[i].active = false;
                        continue;
                    }
                    if r.pre_a[i].active {
                        let v = obs_a.channels[i].value;
                        r.pre_a[i].min = r.pre_a[i].min.min(v);
                        r.pre_a[i].max = r.pre_a[i].max.max(v);
                        if r.pre_a[i].span() > 0.70 * ObsVec::CHANNEL_SPANS[i] {
                            r.pre_a[i].active = false;
                        }
                    }
                }
                // Update control axis bounds & gradient hints.
                let out_mag = actual.utility_magnitude();
                for (ax, &env_v) in env_vals.iter().enumerate() {
                    if !senses.can_observe_axis(ax) {
                        continue;
                    }
                    let prev_mid = r.env[ax].midpoint();
                    if r.env[ax].active {
                        let dx = env_v - prev_mid;
                        if dx.abs() > 1e-3 {
                            let g = ((out_mag - r.delta_pred.utility_magnitude()) / dx).clamp(-5.0, 5.0);
                            r.grad_hint[ax] = 0.75 * r.grad_hint[ax] + 0.25 * g;
                        }
                        r.env[ax].min = r.env[ax].min.min(env_v);
                        r.env[ax].max = r.env[ax].max.max(env_v);
                    } else {
                        r.env[ax] = PropInterval::around(env_v, 0.1 * env_v.abs().max(1.0));
                    }
                }
            } else {
                // ON SURPRISE: find dimension d* furthest from past successes, narrow old rule, spawn sibling!
                // A surprise is a failure to predict: it counts toward giving up on noise.
                let r = &mut self.rules[idx];
                r.stagnant_trials = r.stagnant_trials.saturating_add(1);
                r.last_used_tick = tick;
                let mut d_star = 0usize;
                let mut best_z = -1.0f32;
                for i in 0..10 {
                    if senses.precision[i] == 0.0 {
                        continue;
                    }
                    let interval = self.rules[idx].pre_a[i];
                    let mu = interval.midpoint();
                    let sigma = interval.span() * 0.5 + 0.05;
                    let z = (obs_a.channels[i].value - mu).abs() / sigma;
                    if z > best_z {
                        best_z = z;
                        d_star = i;
                    }
                }
                let x_fail = obs_a.channels[d_star].value;
                let mu = self.rules[idx].pre_a[d_star].midpoint();
                if x_fail >= mu {
                    self.rules[idx].pre_a[d_star].max = self.rules[idx].pre_a[d_star].max.min(x_fail - 0.01);
                } else {
                    self.rules[idx].pre_a[d_star].min = self.rules[idx].pre_a[d_star].min.max(x_fail + 0.01);
                }
                self.rules[idx].pre_a[d_star].active = true;
                self.insert_new_rule(action, obs_a, env_vals, actual, tick, senses);
            }
        } else {
            self.insert_new_rule(action, obs_a, env_vals, actual, tick, senses);
        }
    }

    pub fn insert_new_rule(
        &mut self,
        action: ActionOp,
        obs_a: &ObsVec,
        env_vals: [f32; 6],
        actual: OutcomeVec,
        tick: u32,
        senses: &SenseProfile,
    ) {
        let slot = self.find_or_evict_slot(tick);
        let mut pre_a = [PropInterval::inactive(); 10];
        for (i, slot) in pre_a.iter_mut().enumerate() {
            if senses.precision[i] > 0.0 {
                let half_w = ObsVec::CHANNEL_SPANS[i] * 0.15 * (1.1 - senses.precision[i]);
                *slot = PropInterval::around(obs_a.channels[i].value, half_w.max(0.05));
            }
        }
        let mut env = [PropInterval::inactive(); 6];
        for ax in 0..6 {
            if senses.can_observe_axis(ax) {
                env[ax] = PropInterval::around(env_vals[ax], 0.1 * env_vals[ax].abs().max(1.0));
            }
        }
        let id = self.next_rule_id;
        self.next_rule_id = self.next_rule_id.wrapping_add(1).max(1);
        let new_rule = CausalRule {
            id,
            occupied: true,
            pre_a,
            pre_b: [PropInterval::inactive(); 10],
            env,
            action,
            delta_pred: actual,
            // No progress has been measured yet: the novelty bonus alone carries a new rule.
            mse_prev: 0.3,
            mse_curr: 0.3,
            samples: 1,
            last_used_tick: tick,
            grad_hint: [0.0; 6],
            risk_discount: if actual.pain_incurred > 0.05 { 0.65 } else { 1.0 },
            stagnant_trials: 0,
            recorded_externally: false,
        };
        if slot == self.rules.len() {
            self.rules.push(new_rule);
        } else {
            self.rules[slot] = new_rule;
        }
    }

    /// Copy a witnessed or read rule at sample count 1, respecting sensory mask (INV-05).
    pub fn copy_rule_masked(&mut self, mut src: CausalRule, tick: u32, senses: &SenseProfile) {
        // Mask out any hidden channel this learner has not woken yet!
        for i in 6..10 {
            if senses.precision[i] == 0.0 {
                src.pre_a[i] = PropInterval::inactive();
                src.pre_b[i] = PropInterval::inactive();
            }
        }
        for ax in 3..6 {
            if !senses.can_observe_axis(ax) {
                src.env[ax] = PropInterval::inactive();
                src.grad_hint[ax] = 0.0;
            }
        }
        if !senses.can_observe_axis(4) {
            src.delta_pred.voltage_gain_v = 0.0;
        }
        // Avoid duplicating an identical fingerprint (short-circuit on action first!).
        let fp = src.fingerprint();
        if self.rules.iter().any(|r| r.occupied && r.action == src.action && r.fingerprint() == fp) {
            return;
        }
        let slot = self.find_or_evict_slot(tick);
        src.id = self.next_rule_id;
        self.next_rule_id = self.next_rule_id.wrapping_add(1).max(1);
        src.occupied = true;
        src.samples = 1;
        src.last_used_tick = tick;
        if slot == self.rules.len() {
            self.rules.push(src);
        } else {
            self.rules[slot] = src;
        }
    }

    /// Record that a multi-step plan reached its goal; after 5 successes it collapses into one
    /// bundled skill (mind_spec.md).
    pub fn register_plan_success(&mut self, plan: &[ActionOp], goal: Goal) {
        if plan.len() < 2 || plan.len() > 4 {
            return;
        }
        let mut steps = [0u8; 4];
        for (i, &op) in plan.iter().enumerate() {
            steps[i] = op as u8;
        }
        let len = plan.len() as u8;
        if let Some(s) = self.skills.iter_mut().find(|s| s.step_count == len && s.steps == steps && s.goal == goal as u8) {
            s.success_count = s.success_count.saturating_add(1);
            if s.success_count >= 5 {
                s.active = true;
            }
            return;
        }
        if let Some(empty) = self.skills.iter_mut().find(|s| s.step_count == 0) {
            *empty = BundledSkill {
                active: false,
                steps,
                step_count: len,
                success_count: 1,
                goal: goal as u8,
            };
        }
    }

    /// How many trials of `op` this person has learned from, across all rules.
    pub fn samples_of(&self, op: ActionOp) -> u32 {
        self.rules.iter().filter(|r| r.occupied && r.action == op).map(|r| u32::from(r.samples)).sum()
    }

    /// The rule that would predict the result of `op` on a thing perceived as `obs_a`.
    pub fn matching(&self, op: ActionOp, obs_a: &ObsVec, senses: &SenseProfile) -> Option<&CausalRule> {
        self.rules.iter().find(|r| {
            r.occupied && r.action == op && (0..10).all(|i| senses.precision[i] == 0.0 || r.pre_a[i].contains(obs_a.channels[i].value))
        })
    }

    fn find_or_evict_slot(&self, tick: u32) -> usize {
        if let Some(empty) = self.rules.iter().position(|r| !r.occupied) {
            return empty;
        }
        // Keep the rule bank tight and high-signal: above 24 rules, recycle stale unconfirmed or
        // zero-utility noise rules before expanding further toward MAX_RULES (256).
        if self.rules.len() >= 24
            && let Some(stale) = self.rules.iter().position(|r| {
                (r.samples <= 1 && tick.saturating_sub(r.last_used_tick) >= 8)
                    || (r.delta_pred.utility_magnitude() < 0.01 && tick.saturating_sub(r.last_used_tick) >= 12)
            })
        {
            return stale;
        }
        if self.rules.len() < MAX_RULES {
            return self.rules.len();
        }
        // Evict least-recently-used, lowest-value rule (enables emergent specialization!).
        let mut worst_idx = 0;
        let mut worst_score = f32::INFINITY;
        for (i, r) in self.rules.iter().enumerate() {
            let value = r.delta_pred.utility_magnitude() * (f32::from(r.samples).ln_1p())
                + (r.last_used_tick as f32) * 1e-5;
            if value < worst_score {
                worst_score = value;
                worst_idx = i;
            }
        }
        worst_idx
    }

    /// INV-05 no-leak audit: verify no occupied rule uses a hidden sense channel with precision == 0.0.
    pub fn audit_no_leak(&self, senses: &SenseProfile) -> bool {
        for r in &self.rules {
            if !r.occupied {
                continue;
            }
            for i in 6..10 {
                if senses.precision[i] == 0.0 && (r.pre_a[i].active || r.pre_b[i].active) {
                    return false;
                }
            }
            if (3..6).any(|axis| !senses.can_observe_axis(axis) && (r.env[axis].active || r.grad_hint[axis] != 0.0))
                || (!senses.can_observe_axis(4) && r.delta_pred.voltage_gain_v != 0.0)
            {
                return false;
            }
        }
        true
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u16(self.next_rule_id);
        hasher.write_u32(self.trial_head as u32);
        let occupied_rules = self.rules.iter().filter(|r| r.occupied).count() as u16;
        hasher.write_u16(occupied_rules);
        for (slot, r) in self.rules.iter().enumerate() {
            if r.occupied {
                hasher.write_u16(slot as u16);
                r.hash_into(hasher);
            }
        }
        for t in &self.trials {
            if t.tick != 0 {
                t.hash_into(hasher);
            }
        }
        for (idx, s) in self.skills.iter().enumerate() {
            if s.step_count > 0 {
                hasher.write_u8(idx as u8);
                s.hash_into(hasher);
            }
        }
    }
}
