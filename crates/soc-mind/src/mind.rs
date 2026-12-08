use crate::language::Lexicon;
use crate::memory::{ActionOp, Goal, OutcomeVec, RuleBank};
use crate::senses::{ObsVec, SenseProfile};
use crate::social::SocialMemory;
use serde::{Deserialize, Serialize};
use soc_core::{CanonicalHasher, SimulationConstants, SplitMix64};

/// Normalized body drives [0.0 = satisfied, 1.0 = critical urgency].
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct BodyDrives {
    pub hunger: f32,
    pub thirst: f32,
    pub cold: f32,
    pub heat: f32,
    pub injury: f32,
    pub fear: f32,
    pub fatigue: f32,
    /// Survival surplus [0.0..1.0] from stored food, clean water, and shelter.
    pub survival_surplus: f32,
}

impl BodyDrives {
    pub fn max_survival_urgency(&self) -> f32 {
        self.hunger
            .max(self.thirst)
            .max(self.cold)
            .max(self.heat)
            .max(self.injury)
            .max(self.fear)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExperimentStrategy {
    SurvivalReflex,
    BackwardPlan,
    TryingThings,
    OneVariableSweep,
    CrossTesting,
    SocialTransmission,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct IntendedAction {
    pub op: ActionOp,
    pub strategy: ExperimentStrategy,
    /// If sweeping a control axis [0..6], which axis and target push direction (+1 or -1).
    pub sweep_axis: Option<u8>,
    pub sweep_target_delta: f32,
}

/// What a person can tell about their situation when they think.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct DecisionContext {
    pub has_nearby_peers: bool,
    pub company_desire: f32,
    pub has_records_nearby: bool,
    /// Holding something they have eaten before.
    pub holding_food: bool,
    /// Current values of the six control axes [T, P, vent, dT/dt, V_ext, I_uv].
    pub env_now: [f32; 6],
    /// How the thing in hand (or the nearest loose thing) looks right now. Only rules about it
    /// can be re-tested by acting.
    pub at_hand: ObsVec,
}

/// Urgency above which survival overrides exploring (mind_spec step 3).
const URGENCY_THRESHOLD: f32 = 0.5;
/// Smallest predicted gain that makes a rule worth planning with.
const MIN_GAIN: f32 = 0.02;
/// Minimum sweep score worth acting on (mind_spec step 4).
const MIN_SWEEP_SCORE: f32 = 0.08;
/// How many different things a new capability is tried on.
const CROSS_TEST_TRIALS: u8 = 6;

/// Actions a person can try on the things around them. Survival and social actions are excluded:
/// they are driven by needs and by other people.
const TRYABLE: [ActionOp; 24] = [
    ActionOp::Strike,
    ActionOp::Grind,
    ActionOp::Bend,
    ActionOp::Cut,
    ActionOp::Bind,
    ActionOp::Spin,
    ActionOp::Press,
    ActionOp::Heat,
    ActionOp::Cool,
    ActionOp::Insulate,
    ActionOp::Ventilate,
    ActionOp::Mix,
    ActionOp::Dissolve,
    ActionOp::Ferment,
    ActionOp::React,
    ActionOp::Refine,
    ActionOp::Conduct,
    ActionOp::Induce,
    ActionOp::Store,
    ActionOp::Switch,
    ActionOp::Radiate,
    ActionOp::PlantSeed,
    ActionOp::TendAnimal,
    ActionOp::MarkRecord,
];

/// Full numeric cognitive state of one human (PRD 5.4 & mind_spec.md).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentMind {
    pub senses: SenseProfile,
    pub rule_bank: RuleBank,
    pub lexicon: Lexicon,
    pub social: SocialMemory,
    pub last_think_s: f64,
    pub curiosity_weight: f32,
    pub recently_woken_channel: Option<u8>,
    pub last_strategy: ExperimentStrategy,
    pub last_action: ActionOp,
    /// Plan being carried out: steps, length, next step, and the goal it serves.
    #[serde(default)]
    pub plan: [u8; 4],
    #[serde(default)]
    pub plan_len: u8,
    #[serde(default)]
    pub plan_pos: u8,
    #[serde(default)]
    pub plan_goal: u8,
    /// A newly gained capability being tried on different things, and how many trials remain.
    #[serde(default)]
    pub cross_test_op: Option<ActionOp>,
    #[serde(default)]
    pub cross_test_left: u8,
}

impl Default for AgentMind {
    fn default() -> Self {
        Self {
            senses: SenseProfile::default(),
            rule_bank: RuleBank::default(),
            lexicon: Lexicon::default(),
            social: SocialMemory::default(),
            last_think_s: -10.0,
            curiosity_weight: 0.0,
            recently_woken_channel: None,
            last_strategy: ExperimentStrategy::SurvivalReflex,
            last_action: ActionOp::Forage,
            plan: [0; 4],
            plan_len: 0,
            plan_pos: 0,
            plan_goal: 0,
            cross_test_op: None,
            cross_test_left: 0,
        }
    }
}

impl AgentMind {
    /// The thinking loop of mind_spec.md. Writes intentions only (Stage 4 of the Master Tick DAG).
    /// Step 2 (learning from a finished experiment) happens in [`Self::learn_from_outcome`].
    pub fn decide_next_action(
        &mut self,
        drives: &BodyDrives,
        constants: &SimulationConstants,
        ctx: &DecisionContext,
        rng: &mut SplitMix64,
    ) -> IntendedAction {
        // Step 1: curiosity weight W = W_max * surplus^2.
        let surplus = drives.survival_surplus.clamp(0.0, 1.0);
        self.curiosity_weight = constants.curiosity_w_max * surplus * surplus;

        // Step 3: survival first. Fear and exhaustion are felt drives with innate responses.
        if drives.fear > 0.65 {
            return self.commit_intent(ActionOp::Flee, ExperimentStrategy::SurvivalReflex, None, 0.0);
        }
        let urgency = drives.max_survival_urgency();
        if urgency > URGENCY_THRESHOLD {
            let goal = if drives.thirst >= urgency {
                Goal::Water
            } else if drives.hunger >= urgency {
                Goal::Food
            } else if drives.cold >= urgency {
                Goal::Heat
            } else if drives.heat >= urgency {
                Goal::Shelter
            } else {
                // Injury: lie still.
                return self.commit_intent(ActionOp::Rest, ExperimentStrategy::SurvivalReflex, None, 0.0);
            };
            if let Some(op) = self.continue_plan(goal) {
                return self.commit_intent(op, ExperimentStrategy::BackwardPlan, None, 0.0);
            }
            if let Some(plan) = self.backward_plan(goal, &ctx.env_now) {
                return self.start_plan(&plan, goal);
            }
            self.plan_len = 0;
            if drives.fatigue > 0.9 {
                return self.commit_intent(ActionOp::Rest, ExperimentStrategy::SurvivalReflex, None, 0.0);
            }
            // With no learned remedy, respond to the sensation with a basic reflex.
            let op = match goal {
                Goal::Water => ActionOp::Drink,
                Goal::Food => ActionOp::Forage,
                Goal::Heat | Goal::Shelter => ActionOp::SeekComfort,
                _ => ActionOp::Rest,
            };
            return self.commit_intent(op, ExperimentStrategy::SurvivalReflex, None, 0.0);
        }
        if drives.fatigue > 0.9 {
            return self.commit_intent(ActionOp::Rest, ExperimentStrategy::SurvivalReflex, None, 0.0);
        }

        // Step 4: survival is secure, score experiments.
        // Cross-testing: a capability just gained (a sense woke while doing it, or it first gave a
        // result) is tried on one sample of every kind of thing within reach.
        if self.recently_woken_channel.take().is_some() {
            self.cross_test_op = Some(self.last_action);
            self.cross_test_left = CROSS_TEST_TRIALS;
        }
        if let Some(op) = self.cross_test_op
            && self.cross_test_left > 0
            && self.curiosity_weight > 0.05
        {
            self.cross_test_left -= 1;
            if self.cross_test_left == 0 {
                self.cross_test_op = None;
            }
            return self.commit_intent(op, ExperimentStrategy::CrossTesting, None, 0.0);
        }

        // Social drives: reading what others left, teaching, sharing.
        if ctx.company_desire > 0.0 && rng.next_f32() < 0.12 * ctx.company_desire {
            return self.commit_intent(ActionOp::SeekCompany, ExperimentStrategy::SocialTransmission, None, 0.0);
        }
        if ctx.has_records_nearby && rng.next_f32() < 0.14 {
            return self.commit_intent(ActionOp::ReadRecord, ExperimentStrategy::SocialTransmission, None, 0.0);
        }
        if ctx.has_nearby_peers && rng.next_f32() < 0.12 {
            let marks_last = self
                .rule_bank
                .rules
                .iter()
                .any(|r| r.occupied && r.action == ActionOp::MarkRecord && r.delta_pred.signal_gain > 0.1 && r.samples >= 2);
            let op = if ctx.holding_food && drives.hunger < 0.2 && rng.next_f32() < 0.3 {
                ActionOp::ShareFood
            } else if marks_last && rng.next_f32() < 0.4 {
                ActionOp::MarkRecord
            } else if self.rule_bank.active_count() >= 3 {
                ActionOp::TeachNearby
            } else {
                ActionOp::Forage
            };
            if op != ActionOp::Forage {
                return self.commit_intent(op, ExperimentStrategy::SocialTransmission, None, 0.0);
            }
        }

        // Sweeps: score = W_curiosity * (LP + 0.35 * |gradient|), discounted by past pain.
        let mut best: Option<(f32, usize)> = None;
        for (i, r) in self.rule_bank.rules.iter().enumerate() {
            // Holding everything else fixed needs the rule's own kind of thing at hand.
            if !r.occupied || !(0..10).all(|c| self.senses.precision[c] == 0.0 || r.pre_a[c].contains(ctx.at_hand.channels[c].value)) {
                continue;
            }
            let lp = r.learning_progress(constants.curiosity_beta_novel);
            let (_, grad) = r.max_gradient();
            let score = self.curiosity_weight * (lp + 0.35 * grad * r.noise_penalty()) * r.risk_discount;
            if best.is_none_or(|b| score > b.0) {
                best = Some((score, i));
            }
        }
        if let Some((score, i)) = best
            && score > MIN_SWEEP_SCORE
        {
            let r = self.rule_bank.rules[i];
            let (axis, g) = r.max_gradient();
            if g > 0.05 {
                // Push the axis past its tested limit, in the direction that helped.
                let dir = r.grad_hint[axis].signum();
                let now = ctx.env_now[axis];
                let beyond = if dir > 0.0 { now > r.env[axis].max } else { now < r.env[axis].min };
                if !beyond
                    && dir > 0.0
                    && let Some(sub) = Goal::for_axis(axis)
                    && let Some(plan) = self.backward_plan(sub, &ctx.env_now)
                {
                    // The workspace is not there yet: reaching it becomes a sub-goal.
                    let mut out = self.start_plan(&plan, sub);
                    out.strategy = ExperimentStrategy::OneVariableSweep;
                    out.sweep_axis = Some(axis as u8);
                    out.sweep_target_delta = dir;
                    return out;
                }
                return self.commit_intent(r.action, ExperimentStrategy::OneVariableSweep, Some(axis as u8), dir);
            }
            // No axis matters yet: repeat the rule to sharpen it.
            return self.commit_intent(r.action, ExperimentStrategy::OneVariableSweep, None, 0.0);
        }

        // Trying things: the least-tried action on what is at hand.
        let op = self.least_tried_action(rng);
        self.commit_intent(op, ExperimentStrategy::TryingThings, None, 0.0)
    }

    /// Next step of a plan already under way for `goal`.
    fn continue_plan(&mut self, goal: Goal) -> Option<ActionOp> {
        if self.plan_len == 0 || self.plan_goal != goal as u8 || self.plan_pos >= self.plan_len {
            return None;
        }
        ActionOp::from_u8(self.plan[self.plan_pos as usize])
    }

    fn start_plan(&mut self, plan: &[ActionOp], goal: Goal) -> IntendedAction {
        self.plan = [0; 4];
        for (i, &op) in plan.iter().take(4).enumerate() {
            self.plan[i] = op as u8;
        }
        self.plan_len = plan.len().min(4) as u8;
        self.plan_pos = 0;
        self.plan_goal = goal as u8;
        self.commit_intent(plan[0], ExperimentStrategy::BackwardPlan, None, 0.0)
    }

    /// Work backward from `goal` through own rules, at most 4 steps deep (mind_spec.md).
    ///
    /// A rule that brings the goal about is usable as is when the current conditions fall inside
    /// the conditions it was learned under on every axis it is sensitive to. Otherwise the unmet
    /// axis becomes a sub-goal, planned for in the same way. A bundled skill for the goal stands in
    /// for its whole plan.
    pub fn backward_plan(&self, goal: Goal, env_now: &[f32; 6]) -> Option<Vec<ActionOp>> {
        if self
            .rule_bank
            .skills
            .iter()
            .any(|s| s.active && s.goal == goal as u8 && s.step_count >= 2)
        {
            return Some(vec![ActionOp::BundledSkill]);
        }
        let mut plan = Vec::with_capacity(4);
        self.plan_toward(goal, env_now, 0, &mut plan).then_some(plan)
    }

    fn plan_toward(&self, goal: Goal, env_now: &[f32; 6], depth: usize, plan: &mut Vec<ActionOp>) -> bool {
        if depth >= 4 || plan.len() >= 4 {
            return false;
        }
        // Maintain top-4 candidate rules on the stack (zero heap Vec allocation, zero full sort).
        let mut top: [(f32, usize); 4] = [(0.0, usize::MAX); 4];
        let mut top_len = 0usize;
        for (i, r) in self.rule_bank.rules.iter().enumerate() {
            if !r.occupied || r.action == ActionOp::BundledSkill {
                continue;
            }
            let gain = r.delta_pred.component(goal);
            if gain <= MIN_GAIN {
                continue;
            }
            let confidence = (f32::from(r.samples) / 3.0).min(1.0);
            let pain = 1.0 - r.delta_pred.pain_incurred.clamp(0.0, 0.9);
            let score = gain * confidence * r.risk_discount * pain;
            if score <= MIN_GAIN {
                continue;
            }
            // Insert into sorted descending top-4 (tie-break by smaller index i).
            let mut pos = top_len;
            while pos > 0 {
                let (ps, pi) = top[pos - 1];
                if score > ps || (score == ps && i < pi) {
                    if pos < 4 {
                        top[pos] = top[pos - 1];
                    }
                    pos -= 1;
                } else {
                    break;
                }
            }
            if pos < 4 {
                top[pos] = (score, i);
                if top_len < 4 {
                    top_len += 1;
                }
            }
        }
        for &(_, i) in &top[..top_len] {
            let r = &self.rule_bank.rules[i];
            if plan.contains(&r.action) {
                continue;
            }
            // Axes this rule is sensitive to whose current value lies below what it needs.
            let unmet = (0..6).find(|&ax| r.env[ax].active && r.grad_hint[ax] > 0.1 && env_now[ax] < r.env[ax].min);
            match unmet {
                None => {
                    plan.push(r.action);
                    return true;
                }
                Some(ax) => {
                    let Some(sub) = Goal::for_axis(ax) else { continue };
                    if sub == goal {
                        continue;
                    }
                    let mark = plan.len();
                    if self.plan_toward(sub, env_now, depth + 1, plan) && plan.len() < 4 {
                        plan.push(r.action);
                        return true;
                    }
                    plan.truncate(mark);
                }
            }
        }
        false
    }

    fn least_tried_action(&self, rng: &mut SplitMix64) -> ActionOp {
        let mut best: Vec<ActionOp> = Vec::new();
        let mut fewest = u32::MAX;
        for op in TRYABLE {
            let n = self.rule_bank.samples_of(op);
            if n < fewest {
                fewest = n;
                best.clear();
            }
            if n == fewest {
                best.push(op);
            }
        }
        best[rng.next_usize(best.len())]
    }

    fn commit_intent(
        &mut self,
        op: ActionOp,
        strategy: ExperimentStrategy,
        sweep_axis: Option<u8>,
        sweep_target_delta: f32,
    ) -> IntendedAction {
        self.last_action = op;
        self.last_strategy = strategy;
        IntendedAction {
            op,
            strategy,
            sweep_axis,
            sweep_target_delta,
        }
    }

    /// Advance the plan under way after doing `action`; when its last step reaches the goal, the
    /// plan counts as a success toward bundling.
    fn advance_plan(&mut self, action: ActionOp, outcome: &OutcomeVec) {
        if self.plan_len == 0 || self.plan_pos >= self.plan_len {
            return;
        }
        if action == ActionOp::BundledSkill {
            self.plan_len = 0;
            return;
        }
        if self.plan[self.plan_pos as usize] != action as u8 {
            self.plan_len = 0;
            return;
        }
        self.plan_pos += 1;
        if self.plan_pos == self.plan_len {
            let goal = Goal::from_u8(self.plan_goal).unwrap_or(Goal::Food);
            if outcome.component(goal) > MIN_GAIN {
                let steps: Vec<ActionOp> = self.plan[..self.plan_len as usize].iter().filter_map(|&b| ActionOp::from_u8(b)).collect();
                self.rule_bank.register_plan_success(&steps, goal);
            }
            self.plan_len = 0;
        }
    }

    pub fn learn_from_outcome(
        &mut self,
        action: ActionOp,
        obs_a: &ObsVec,
        env_vals: [f32; 6],
        mut outcome: OutcomeVec,
        tick: u32,
    ) {
        if !self.senses.can_observe_axis(4) {
            outcome.voltage_gain_v = 0.0;
        }
        // A first useful result from an action is a new capability worth cross-testing.
        let first_success = outcome.utility_magnitude() > MIN_GAIN
            && TRYABLE.contains(&action)
            && !self.rule_bank.rules.iter().any(|r| r.occupied && r.action == action && r.delta_pred.utility_magnitude() > MIN_GAIN);
        self.advance_plan(action, &outcome);
        self.rule_bank
            .update_from_experience(action, obs_a, env_vals, outcome, tick, &self.senses);
        if first_success && self.cross_test_op.is_none() {
            self.cross_test_op = Some(action);
            self.cross_test_left = CROSS_TEST_TRIALS;
        }
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        self.senses.hash_into(hasher);
        self.rule_bank.hash_into(hasher);
        self.lexicon.hash_into(hasher);
        self.social.hash_into(hasher);
        hasher.write_f64(self.last_think_s);
        hasher.write_f32(self.curiosity_weight);
        hasher.write_u8(self.recently_woken_channel.unwrap_or(255));
        hasher.write_u8(self.last_strategy as u8);
        hasher.write_u8(self.last_action as u8);
        hasher.write_bytes(&self.plan);
        hasher.write_u8(self.plan_len);
        hasher.write_u8(self.plan_pos);
        hasher.write_u8(self.plan_goal);
        hasher.write_u8(self.cross_test_op.map_or(255, |o| o as u8));
        hasher.write_u8(self.cross_test_left);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curiosity_is_gated_by_survival_surplus_squared() {
        let mut mind = AgentMind::default();
        let constants = SimulationConstants::default();
        let mut rng = SplitMix64::new(7);

        let starving = BodyDrives {
            hunger: 0.9,
            survival_surplus: 0.0,
            ..Default::default()
        };
        let ctx = DecisionContext { env_now: [293.0, 1e5, 0.0, 0.0, 0.0, 0.0], ..Default::default() };
        let intent = mind.decide_next_action(&starving, &constants, &ctx, &mut rng);
        assert_eq!(mind.curiosity_weight, 0.0);
        assert_eq!(intent.op, ActionOp::Forage);

        let secure = BodyDrives {
            hunger: 0.1,
            thirst: 0.1,
            survival_surplus: 0.8,
            ..Default::default()
        };
        let _ = mind.decide_next_action(&secure, &constants, &ctx, &mut rng);
        assert!((mind.curiosity_weight - 0.64).abs() < 1e-5);
    }

    #[test]
    fn rule_surprise_splits_into_sibling_and_passes_no_leak_audit() {
        let mut mind = AgentMind::default();
        let mut obs_flint = ObsVec::default();
        obs_flint.channels[ObsVec::HARDNESS] = crate::senses::PerceivedChannel { value: 7.0, precision: 0.35 };
        obs_flint.channels[ObsVec::BRITTLENESS] = crate::senses::PerceivedChannel { value: 0.94, precision: 0.30 };

        let mut obs_clay = ObsVec::default();
        obs_clay.channels[ObsVec::HARDNESS] = crate::senses::PerceivedChannel { value: 1.0, precision: 0.35 };
        obs_clay.channels[ObsVec::BRITTLENESS] = crate::senses::PerceivedChannel { value: 0.05, precision: 0.30 };

        let flake_out = OutcomeVec { sharpness_gain: 0.9, ..Default::default() };
        let squash_out = OutcomeVec { shelter_gain: 0.6, ..Default::default() };

        mind.learn_from_outcome(ActionOp::Strike, &obs_flint, [293.0, 1e5, 0.0, 0.0, 0.0, 0.0], flake_out, 1);
        assert_eq!(mind.rule_bank.active_count(), 1);

        // Striking soft clay gives a very different result -> spawns sibling rule instead of overwriting!
        mind.learn_from_outcome(ActionOp::Strike, &obs_clay, [293.0, 1e5, 0.0, 0.0, 0.0, 0.0], squash_out, 2);
        assert_eq!(mind.rule_bank.active_count(), 2);
        assert!(mind.rule_bank.audit_no_leak(&mind.senses));
    }

    fn learn_n(mind: &mut AgentMind, op: ActionOp, env: [f32; 6], out: OutcomeVec, n: u32) {
        for t in 0..n {
            mind.learn_from_outcome(op, &ObsVec::default(), env, out, t);
        }
    }

    #[test]
    fn hunger_plans_from_learned_rules_and_bundles_after_five_successes() {
        let mut mind = AgentMind::default();
        let constants = SimulationConstants::default();
        let mut rng = SplitMix64::new(1);
        let env = [293.0, 1e5, 0.0, 0.0, 0.0, 0.0];
        learn_n(&mut mind, ActionOp::Forage, env, OutcomeVec { food_or_water_gain: 0.8, ..Default::default() }, 3);
        let hungry = BodyDrives { hunger: 0.8, ..Default::default() };
        let ctx = DecisionContext { env_now: env, ..Default::default() };
        let intent = mind.decide_next_action(&hungry, &constants, &ctx, &mut rng);
        assert_eq!(intent.op, ActionOp::Forage);
        assert_eq!(intent.strategy, ExperimentStrategy::BackwardPlan);
        // Drinking does not answer hunger.
        let mut m2 = AgentMind::default();
        learn_n(&mut m2, ActionOp::Drink, env, OutcomeVec { water_gain: 1.0, ..Default::default() }, 3);
        assert!(m2.backward_plan(Goal::Food, &env).is_none());
        assert_eq!(m2.backward_plan(Goal::Water, &env), Some(vec![ActionOp::Drink]));
    }

    #[test]
    fn backward_chaining_reaches_an_unmet_axis_through_a_sub_goal() {
        let mut mind = AgentMind::default();
        mind.senses.try_wake_hidden(ObsVec::ELECTRICAL, 1.0, 0.15);
        let cold_env = [280.0, 1e5, 0.0, 0.0, 0.0, 0.0];
        // Heating gives heat anywhere.
        learn_n(&mut mind, ActionOp::Heat, cold_env, OutcomeVec { heat_gain_k: 300.0, ..Default::default() }, 3);
        // Refining gave voltage only in warm conditions, and warmth mattered.
        learn_n(&mut mind, ActionOp::Refine, [330.0, 1e5, 0.0, 0.0, 0.0, 0.0], OutcomeVec { voltage_gain_v: 1.0, ..Default::default() }, 3);
        let r = mind.rule_bank.rules.iter_mut().find(|r| r.occupied && r.action == ActionOp::Refine).unwrap();
        r.grad_hint[0] = 0.5;
        let plan = mind.backward_plan(Goal::Voltage, &cold_env).expect("two-step plan");
        assert_eq!(plan, vec![ActionOp::Heat, ActionOp::Refine]);
        // Carrying the plan out five times bundles it into one skill.
        for _ in 0..5 {
            let mut m = mind.clone();
            m.start_plan(&plan, Goal::Voltage);
            m.advance_plan(ActionOp::Heat, &OutcomeVec::default());
            m.advance_plan(ActionOp::Refine, &OutcomeVec { voltage_gain_v: 1.0, ..Default::default() });
            mind.rule_bank = m.rule_bank;
        }
        assert!(mind.rule_bank.skills.iter().any(|s| s.active && s.success_count >= 5 && s.goal == Goal::Voltage as u8));
        assert_eq!(mind.backward_plan(Goal::Voltage, &cold_env), Some(vec![ActionOp::BundledSkill]));
    }

    #[test]
    fn blind_learners_discard_voltage_conditions_and_predictions() {
        let environment = [293.0, 1e5, 0.0, 0.0, 1.2, 0.0];
        let outcome = OutcomeVec { voltage_gain_v: 1.2, ..Default::default() };
        let mut experienced = AgentMind::default();
        experienced.senses.try_wake_hidden(ObsVec::ELECTRICAL, 1.0, 0.15);
        learn_n(&mut experienced, ActionOp::Conduct, environment, outcome, 3);
        let rule = *experienced.rule_bank.rules.iter().find(|r| r.occupied).unwrap();
        assert!(rule.env[4].active);
        assert_eq!(rule.delta_pred.voltage_gain_v, 1.2);

        let mut blind = AgentMind::default();
        blind.rule_bank.copy_rule_masked(rule, 1, &blind.senses);
        assert!(blind.rule_bank.audit_no_leak(&blind.senses));
        let copied = blind.rule_bank.rules.iter().find(|r| r.occupied).unwrap();
        assert!(!copied.env[4].active);
        assert_eq!(copied.delta_pred.voltage_gain_v, 0.0);

        let mut new = AgentMind::default();
        learn_n(&mut new, ActionOp::Conduct, environment, outcome, 3);
        assert!(new.rule_bank.audit_no_leak(&new.senses));
        assert!(new.backward_plan(Goal::Voltage, &environment).is_none());
    }

    #[test]
    fn thermal_discomfort_without_a_learned_remedy_triggers_basic_comfort_seeking() {
        let mut mind = AgentMind::default();
        let drives = BodyDrives { cold: 0.9, ..BodyDrives::default() };
        let mut rng = SplitMix64::new(11);
        let intent = mind.decide_next_action(&drives, &SimulationConstants::default(), &DecisionContext::default(), &mut rng);
        assert_eq!(intent.op, ActionOp::SeekComfort);
        assert_eq!(intent.strategy, ExperimentStrategy::SurvivalReflex);
        assert_eq!(mind.rule_bank.active_count(), 0);
    }

    #[test]
    fn a_new_capability_is_cross_tested_and_noise_loses_interest() {
        let mut mind = AgentMind::default();
        let constants = SimulationConstants::default();
        let mut rng = SplitMix64::new(5);
        let env = [293.0, 1e5, 0.0, 0.0, 0.0, 0.0];
        mind.learn_from_outcome(ActionOp::Strike, &ObsVec::default(), env, OutcomeVec { sharpness_gain: 0.5, ..Default::default() }, 1);
        assert_eq!(mind.cross_test_op, Some(ActionOp::Strike));
        let secure = BodyDrives { survival_surplus: 1.0, ..Default::default() };
        let ctx = DecisionContext { env_now: env, ..Default::default() };
        let intent = mind.decide_next_action(&secure, &constants, &ctx, &mut rng);
        assert_eq!((intent.op, intent.strategy), (ActionOp::Strike, ExperimentStrategy::CrossTesting));

        // A rule whose error never falls is penalized after 10 trials.
        let fresh = crate::memory::CausalRule { occupied: true, samples: 12, mse_prev: 0.5, mse_curr: 0.3, ..Default::default() };
        let stale = crate::memory::CausalRule { stagnant_trials: 10, ..fresh };
        assert!(stale.learning_progress(0.2) <= 0.05 * fresh.learning_progress(0.2) + 1e-6);
    }
}
