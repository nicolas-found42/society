use crate::language::Lexicon;
use crate::memory::{ActionOp, OutcomeVec, RuleBank};
use crate::senses::{ObsVec, SenseProfile};
use crate::social::SocialMemory;
use serde::{Deserialize, Serialize};
use th_core::{CanonicalHasher, SimulationConstants, SplitMix64};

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
        }
    }
}

impl AgentMind {
    /// 5-step thinking loop from mind_spec.md. Writes intentions only (Stage 4 of Master Tick DAG).
    pub fn decide_next_action(
        &mut self,
        drives: &BodyDrives,
        constants: &SimulationConstants,
        has_nearby_peers: bool,
        has_records_nearby: bool,
        rng: &mut SplitMix64,
    ) -> IntendedAction {
        // Step 1: Compute survival-gated curiosity weight W_curiosity = W_max * surplus^2.
        let surplus = drives.survival_surplus.clamp(0.0, 1.0);
        self.curiosity_weight = constants.curiosity_w_max * surplus * surplus;

        // Step 3: If survival urgency exceeds threshold, plan toward top need or use newborn reflex.
        let urgency = drives.max_survival_urgency();
        if drives.fear > 0.65 {
            return self.commit_intent(ActionOp::Flee, ExperimentStrategy::SurvivalReflex, None, 0.0);
        }
        if urgency > 0.52 {
            // Try backward chaining (up to 4 steps) in own causal rules for the top need.
            if drives.thirst >= urgency - 0.02 {
                return self.commit_intent(ActionOp::Drink, ExperimentStrategy::SurvivalReflex, None, 0.0);
            }
            if drives.cold >= urgency - 0.02 {
                // Backward plan: look for a learned Heat or Insulate rule.
                if let Some(op) = self.backward_plan_for_heat_or_shelter() {
                    return self.commit_intent(op, ExperimentStrategy::BackwardPlan, Some(0), 120.0);
                }
                // Otherwise try striking/rubbing/heating or insulating nearby matter.
                let op = if rng.next_f32() < 0.55 {
                    ActionOp::Heat
                } else {
                    ActionOp::Insulate
                };
                return self.commit_intent(op, ExperimentStrategy::SurvivalReflex, Some(0), 80.0);
            }
            if drives.fatigue > 0.85 {
                return self.commit_intent(ActionOp::Rest, ExperimentStrategy::SurvivalReflex, None, 0.0);
            }
            // Hunger: if we have a sharp-edge or farming rule, use it; otherwise forage.
            if self.rule_bank.rules.iter().any(|r| r.occupied && r.action == ActionOp::PlantSeed && r.samples >= 2)
                && rng.next_f32() < 0.25
            {
                return self.commit_intent(ActionOp::PlantSeed, ExperimentStrategy::BackwardPlan, None, 0.0);
            }
            return self.commit_intent(ActionOp::Forage, ExperimentStrategy::SurvivalReflex, None, 0.0);
        }

        // Step 4: Survival is secure -> score candidate experiments & social transmission!
        // 4a. Cross-testing when a hidden sense channel just woke.
        if let Some(ch) = self.recently_woken_channel.take() {
            let op = match ch {
                6 => ActionOp::Insulate, // thermal_k
                7 => ActionOp::Induce,   // magnetic
                8 => ActionOp::Conduct,  // electrical
                _ => ActionOp::Switch,   // bandgap
            };
            return self.commit_intent(op, ExperimentStrategy::CrossTesting, Some(4), 1.5);
        }

        // 4b. Social transmission / external record keeping when peers or records are present.
        if has_records_nearby && rng.next_f32() < 0.14 {
            return self.commit_intent(ActionOp::ReadRecord, ExperimentStrategy::SocialTransmission, None, 0.0);
        }
        if has_nearby_peers && self.rule_bank.active_count() >= 3 && rng.next_f32() < 0.18 {
            let op = if rng.next_f32() < 0.45 {
                ActionOp::TeachNearby
            } else if rng.next_f32() < 0.65 {
                ActionOp::MarkRecord
            } else {
                ActionOp::ShareFood
            };
            return self.commit_intent(op, ExperimentStrategy::SocialTransmission, None, 0.0);
        }

        // 4c. Score One-Variable Sweeps across existing rules: W_curiosity * (LP + 0.35 * |grad|).
        let mut best_score = 0.0f32;
        let mut best_intent: Option<IntendedAction> = None;
        for r in &self.rule_bank.rules {
            if !r.occupied {
                continue;
            }
            let lp = r.learning_progress(constants.curiosity_beta_novel);
            let (axis, grad) = r.max_gradient();
            let score = self.curiosity_weight * (lp + 0.35 * grad);
            if score > best_score {
                best_score = score;
                // Escalate along the physical axis when a rule shows strong gradient!
                let next_op = self.escalate_op_from_rule(r.action, axis, rng);
                best_intent = Some(IntendedAction {
                    op: next_op,
                    strategy: ExperimentStrategy::OneVariableSweep,
                    sweep_axis: Some(axis as u8),
                    sweep_target_delta: if grad >= 0.0 { 1.0 } else { -1.0 },
                });
            }
        }

        if let Some(intent) = best_intent
            && best_score > 0.08
        {
            return self.commit_intent(intent.op, intent.strategy, intent.sweep_axis, intent.sweep_target_delta);
        }

        // 4d. Trying Things: apply an untried or low-sample operator to nearby matter.
        let op = self.choose_exploratory_op(rng);
        self.commit_intent(op, ExperimentStrategy::TryingThings, None, 0.0)
    }

    fn backward_plan_for_heat_or_shelter(&self) -> Option<ActionOp> {
        let mut best_op = None;
        let mut best_val = 0.05f32;
        for r in &self.rule_bank.rules {
            if !r.occupied {
                continue;
            }
            let val = (r.delta_pred.heat_gain_k / 400.0) + r.delta_pred.shelter_gain;
            if val > best_val {
                best_val = val;
                best_op = Some(r.action);
            }
        }
        best_op
    }

    fn escalate_op_from_rule(&self, base: ActionOp, axis: usize, rng: &mut SplitMix64) -> ActionOp {
        // Purely physical axis-driven escalation (no tech tree):
        // Pushing temperature -> Ventilate / Insulate / Refine / Cool
        // Pushing electricity/magnetism -> Induce / Conduct / Store / Switch / Radiate
        if self.senses.precision[ObsVec::BANDGAP] > 0.0 && rng.next_f32() < 0.35 {
            return if rng.next_f32() < 0.55 {
                ActionOp::Switch
            } else {
                ActionOp::Radiate
            };
        }
        if self.senses.precision[ObsVec::ELECTRICAL] > 0.0 && rng.next_f32() < 0.35 {
            return match rng.next_usize(3) {
                0 => ActionOp::Conduct,
                1 => ActionOp::Store,
                _ => ActionOp::Induce,
            };
        }
        match (base, axis) {
            (ActionOp::Heat, _) => match rng.next_usize(4) {
                0 => ActionOp::Ventilate,
                1 => ActionOp::Refine,
                2 => ActionOp::Cool,
                _ => ActionOp::Insulate,
            },
            (ActionOp::Strike, _) => match rng.next_usize(3) {
                0 => ActionOp::Grind,
                1 => ActionOp::Cut,
                _ => ActionOp::Bind,
            },
            (ActionOp::Mix, _) => match rng.next_usize(3) {
                0 => ActionOp::React,
                1 => ActionOp::Dissolve,
                _ => ActionOp::Refine,
            },
            _ => base,
        }
    }

    fn choose_exploratory_op(&self, rng: &mut SplitMix64) -> ActionOp {
        // Combine basic physical actions with any newly unlocked sensory domains & ecology actions.
        let mut pool: Vec<ActionOp> = ActionOp::BASIC_EXPLORE_OPS.to_vec();
        pool.push(ActionOp::Cut);
        pool.push(ActionOp::Ventilate);
        pool.push(ActionOp::Cool);
        pool.push(ActionOp::PlantSeed);
        pool.push(ActionOp::TendAnimal);
        pool.push(ActionOp::Spin);
        pool.push(ActionOp::Press);
        pool.push(ActionOp::Refine);
        pool.push(ActionOp::React);
        if self.senses.precision[ObsVec::MAGNETIC] > 0.0 || self.senses.precision[ObsVec::ELECTRICAL] > 0.0 {
            pool.push(ActionOp::Conduct);
            pool.push(ActionOp::Induce);
            pool.push(ActionOp::Store);
        }
        if self.senses.precision[ObsVec::BANDGAP] > 0.0 {
            pool.push(ActionOp::Switch);
            pool.push(ActionOp::Radiate);
        }
        pool[rng.next_usize(pool.len())]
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

    pub fn learn_from_outcome(
        &mut self,
        action: ActionOp,
        obs_a: &ObsVec,
        env_vals: [f32; 6],
        outcome: OutcomeVec,
        tick: u32,
    ) {
        self.rule_bank
            .update_from_experience(action, obs_a, env_vals, outcome, tick, &self.senses);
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
        let intent = mind.decide_next_action(&starving, &constants, false, false, &mut rng);
        assert_eq!(mind.curiosity_weight, 0.0);
        assert_eq!(intent.op, ActionOp::Forage);

        let secure = BodyDrives {
            hunger: 0.1,
            thirst: 0.1,
            survival_surplus: 0.8,
            ..Default::default()
        };
        let _ = mind.decide_next_action(&secure, &constants, false, false, &mut rng);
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
}
