//! Two-Timescale Homeostatic Active-Inference & Fast Quantized Sensorimotor Policy (`AgentMind`)
//! (Issue #52 Phase 4, US #28, #29, #30, #31 & Decision §6).
//!
//! 1. **Fast Sensorimotor Reflex & Habit Network (`FastHabitNet`):**
//!    - Quantized `int8` weight matrix (`10 × 16`) evaluated via exact `int8 × int8 -> int32` integer
//!      dot products (matching Apple Silicon NEON `SMULL` / `FEAT_I8MM` `SMMLA`) + `i16` Hebbian
//!      eligibility traces + compiled multi-step [`MotorHabit`] chains.
//! 2. **Event-Driven Active-Inference Latent World Model (`LatentWorldModel`):**
//!    - Maintains a compact latent belief `z ∈ [-1, 1]^8` derived strictly from masked [`ObsVec`] +
//!      [`Interoception`] (zero `INV-05` leaks: blind hidden channels are multiplied by `0.0`).
//!    - Wakes only when prediction surprise, homeostatic urgency, or a salient physical acoustic or
//!      surface-mark stimulus crosses threshold.
//!    - Selects continuous [`MotorPrimitive`] actions minimizing **Expected Free Energy**:
//!      `EFE(a) = E[homeostatic_free_energy(intero_{t+1} | z_t, a)] - epistemic_weight * surplus^2 * uncertainty(a)`.
//! 3. **Decentralized Collective Predictive Coding (`CpcCodec`):**
//!    - Grounds `EmitAcoustic` formant vectors and `AlterSurface` 2D stroke glyphs strictly through
//!      local contrastive predictive coding on physical acoustic waves & visual mark bitmaps.

use crate::cpc::{ACOUSTIC_DIM, CpcCodec, LATENT_DIM, PeerFamiliarity};
use crate::interoception::{INTERO_DIM, Interoception};
use crate::motor::{
    HandSide, HandsMode, IngestMode, MOTOR_PRIMITIVE_COUNT, MatterEndpoint, MotorAction,
    MotorHabit, MotorPrimitive, PolicyLayer,
};
use crate::senses::{ObsVec, PerceptualField, SenseProfile};
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;
use soc_core::{CanonicalHasher, SimulationConstants, SkinZone, SplitMix64};

pub const HABIT_INPUT_DIM: usize = 16;
pub const MAX_MOTOR_HABITS: usize = 12;
pub const SURPRISE_TRACE_LEN: usize = 24;

/// Fast quantized sensorimotor reflex & habit policy (`int8 × int8 -> int32` integer dot product
/// + Hebbian eligibility traces + compiled multi-step motor habits).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FastHabitNet {
    /// Quantized `int8` policy weights `[primitive_idx][input_idx]`.
    pub weights_i8: [[i8; HABIT_INPUT_DIM]; MOTOR_PRIMITIVE_COUNT],
    /// Quantized `i16` eligibility traces for fast online Hebbian reward-modulated updates.
    pub eligibility_i16: [[i16; HABIT_INPUT_DIM]; MOTOR_PRIMITIVE_COUNT],
    /// Compiled multi-step motor habits formed by repeated homeostatic free-energy reduction.
    pub habits: SmallVec<[MotorHabit; MAX_MOTOR_HABITS]>,
}

impl Default for FastHabitNet {
    fn default() -> Self {
        let mut w = [[0i8; HABIT_INPUT_DIM]; MOTOR_PRIMITIVE_COUNT];
        // Innate mammalian sensorimotor priors (purely homeostatic & physical, ZERO tech concepts!):
        // Inputs [0..8] = 8 interoceptive errors:
        //   0: energy_deficit, 1: hydration_deficit, 2: cold, 3: heat,
        //   4: pain, 5: fatigue, 6: o2_stress, 7: social_affiliation
        // Inputs [8..16] = binary/continuous immediate bodily readiness cues:
        //   8: threat_arousal, 9: holding_edible, 10: holding_liquid_or_water_underfoot,
        //  11: holding_wrap_and_uncovered, 12: reachable_edible_or_loose, 13: held_count_norm,
        //  14: near_fire_ember, 15: peer_or_mark_nearby
        //
        // 0: Locomote -> driven by threat, oxygen stress, cold/heat, energy/hydration search, social
        w[0][0] = 35;
        w[0][1] = 40;
        w[0][2] = 30;
        w[0][3] = 30;
        w[0][6] = 55;
        w[0][7] = 28;
        w[0][8] = 75;
        // 1: Orient -> driven by fatigue (rest/watch), marks nearby, curiosity
        w[1][5] = 45;
        w[1][15] = 22;
        // 2: GraspRelease -> driven by energy deficit + reachable edible/loose
        w[2][0] = 30;
        w[2][12] = 48;
        // 3: ApplyImpulse -> held objects present, low pain
        w[3][4] = -30;
        w[3][13] = 24;
        // 4: ApplySustainedForce -> held objects present, cold/exploring
        w[4][2] = 16;
        w[4][13] = 24;
        // 5: TransferMatter -> held items & exploring/nesting
        w[5][13] = 22;
        w[5][7] = 12;
        // 6: AttachDetachBody -> cold + holding flexible insulating wrap + uncovered skin zone
        w[6][2] = 55;
        w[6][11] = 75;
        // 7: IngestExhale -> eating when hungry & holding edible, drinking when thirsty & water at mouth
        w[7][0] = 50;
        w[7][1] = 58;
        w[7][9] = 62;
        w[7][10] = 68;
        w[7][14] = 18;
        // 8: EmitAcoustic -> social affiliation + peer nearby
        w[8][7] = 32;
        w[8][15] = 36;
        // 9: AlterSurface -> held stylus + nearby peer/mark context
        w[9][13] = 20;
        w[9][15] = 22;

        Self {
            weights_i8: w,
            eligibility_i16: [[0; HABIT_INPUT_DIM]; MOTOR_PRIMITIVE_COUNT],
            habits: SmallVec::new(),
        }
    }
}

impl FastHabitNet {
    /// Quantize `PerceptualField` into 16 `i8` sensorimotor inputs in `[-127, 127]`.
    #[inline]
    pub fn quantize_inputs(f: &PerceptualField) -> [i8; HABIT_INPUT_DIM] {
        let q = |v: f32| -> i8 { (v.clamp(-1.0, 1.0) * 127.0).round() as i8 };
        let i = &f.intero;
        let reachable_edible_or_loose = if f.nearest_edible.is_some_and(|b| b.dist_m <= 2.6)
            || f.nearest_loose_solid.is_some_and(|b| b.dist_m <= 2.6)
        {
            1.0
        } else {
            0.0
        };
        [
            q(i.energy_deficit),
            q(i.hydration_deficit),
            q(i.thermal_cold_error),
            q(i.thermal_heat_error),
            q(i.nociceptive_pain),
            q(i.fatigue),
            q(i.oxygen_stress),
            q(i.social_affiliation_drive),
            q(i.threat_arousal),
            q(if f.holding_edible { 1.0 } else { 0.0 }),
            q(if f.holding_liquid || f.surface_water_underfoot { 1.0 } else { 0.0 }),
            q(if f.holding_insulating_wrap && f.has_uncovered_zone { 1.0 } else { 0.0 }),
            q(reachable_edible_or_loose),
            q((f32::from(f.held_count) / 3.0).clamp(0.0, 1.0)),
            q(if f.near_fire_ember { 1.0 } else { 0.0 }),
            q(if f.nearest_peer.is_some_and(|b| b.dist_m <= 24.0)
                || f.nearest_marked.is_some_and(|b| b.dist_m <= 6.0)
            {
                1.0
            } else {
                0.0
            }),
        ]
    }

    /// Exact deterministic `int8 × int8 -> int32` forward pass across all 10 motor primitive families
    /// (matches NEON `SMULL` / `FEAT_I8MM` `SMMLA` arithmetic bit-for-bit!).
    #[inline]
    pub fn evaluate_logits_i32(&self, x: &[i8; HABIT_INPUT_DIM]) -> [i32; MOTOR_PRIMITIVE_COUNT] {
        let mut out = [0i32; MOTOR_PRIMITIVE_COUNT];
        for (row, dst) in self.weights_i8.iter().zip(out.iter_mut()) {
            let mut acc = 0i32;
            for (&w, &xi) in row.iter().zip(x.iter()) {
                acc += i32::from(w) * i32::from(xi);
            }
            *dst = acc;
        }
        out
    }

    /// Online Hebbian eligibility-trace update modulated by actual homeostatic free-energy reduction
    /// `fe_reduction = free_energy_before - free_energy_after`.
    pub fn reinforce(&mut self, chosen_kind: usize, x: &[i8; HABIT_INPUT_DIM], fe_reduction: f32) {
        if chosen_kind >= MOTOR_PRIMITIVE_COUNT {
            return;
        }
        // Decay eligibility traces and stamp chosen row.
        for (r, row) in self.eligibility_i16.iter_mut().enumerate() {
            for (c, e) in row.iter_mut().enumerate() {
                let decayed = (*e * 3) / 4;
                let stamp = if r == chosen_kind { i16::from(x[c]) } else { 0 };
                *e = decayed.saturating_add(stamp).clamp(-1024, 1024);
            }
        }
        let reward_step = (fe_reduction * 10.0).clamp(-3.0, 3.0);
        if reward_step.abs() < 0.08 {
            return;
        }
        for (r, w_row) in self.weights_i8.iter_mut().enumerate() {
            for (c, w) in w_row.iter_mut().enumerate() {
                let e = f32::from(self.eligibility_i16[r][c]) / 128.0;
                let dw = (reward_step * e).round() as i32;
                if dw != 0 {
                    *w = (i32::from(*w) + dw).clamp(-120, 120) as i8;
                }
            }
        }
    }

    pub fn record_habit(&mut self, context: u8, seq: &[MotorPrimitive], fe_reduction: f32) {
        if seq.is_empty() || fe_reduction <= 0.02 {
            return;
        }
        let len = seq.len().min(4) as u8;
        if let Some(h) = self
            .habits
            .iter_mut()
            .find(|h| h.trigger_context == context && h.step_len == len && h.steps[0].kind_index() == seq[0].kind_index())
        {
            h.reinforcements = h.reinforcements.saturating_add(1);
            h.mean_fe_reduction = h.mean_fe_reduction * 0.8 + fe_reduction * 0.2;
            return;
        }
        let mut steps = [MotorPrimitive::default(); 4];
        for (i, &s) in seq.iter().take(4).enumerate() {
            steps[i] = s;
        }
        let habit = MotorHabit {
            trigger_context: context,
            steps,
            step_len: len,
            reinforcements: 1,
            mean_fe_reduction: fe_reduction,
        };
        if self.habits.len() < MAX_MOTOR_HABITS {
            self.habits.push(habit);
        } else if let Some((min_i, _)) = self.habits.iter().enumerate().min_by_key(|(_, h)| h.reinforcements) {
            self.habits[min_i] = habit;
        }
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        for row in &self.weights_i8 {
            let bytes: [u8; HABIT_INPUT_DIM] = std::array::from_fn(|i| row[i] as u8);
            h.write_bytes(&bytes);
        }
        for row in &self.eligibility_i16 {
            for &v in row {
                h.write_u16(v as u16);
            }
        }
        h.write_u32(self.habits.len() as u32);
        for hab in &self.habits {
            hab.hash_into(h);
        }
    }
}

/// Compact event-driven Active-Inference Latent World Model `P(z_{t+1}, intero_{t+1} | z_t, motor_t)`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LatentWorldModel {
    /// Current 8-D latent perceptual/bodily state belief `z ∈ [-1, 1]^8`.
    /// Channels `0..4` track bare exteroceptive + interoceptive summaries; channels `4..8` map
    /// 1:1 to hidden sensory channels `ObsVec[6..10]` and MUST remain `0.0` while blind (`INV-05`).
    pub belief_z: [f32; LATENT_DIM],
    /// Predicted interoceptive delta `Δintero_i = sum_k W_intero[motor][i][k] * z_k`.
    pub w_intero: [[[f32; LATENT_DIM]; INTERO_DIM]; MOTOR_PRIMITIVE_COUNT],
    /// Visit count per motor primitive family (drives epistemic information-gain bonus!).
    pub visits: [u32; MOTOR_PRIMITIVE_COUNT],
    /// Exponential moving average of prediction error per motor primitive family.
    pub pred_error_ema: [f32; MOTOR_PRIMITIVE_COUNT],
    /// Total causal latent updates performed across the agent's life.
    pub total_updates: u32,
}

impl Default for LatentWorldModel {
    fn default() -> Self {
        Self {
            belief_z: [0.0; LATENT_DIM],
            w_intero: [[[0.0; LATENT_DIM]; INTERO_DIM]; MOTOR_PRIMITIVE_COUNT],
            visits: [0; MOTOR_PRIMITIVE_COUNT],
            pred_error_ema: [0.35; MOTOR_PRIMITIVE_COUNT],
            total_updates: 0,
        }
    }
}

impl LatentWorldModel {
    /// Encode current masked [`ObsVec`] and [`Interoception`] into `belief_z`, strictly enforcing
    /// `INV-05`: channels `4..8` stay identically `0.0` whenever the corresponding hidden sense
    /// `senses.precision[6..10]` is `0.0`!
    pub fn encode_belief(&self, obs: &ObsVec, intero: &Interoception, senses: &SenseProfile) -> [f32; LATENT_DIM] {
        let m = obs.normalized_masked();
        [
            (0.45 * m[ObsVec::HARDNESS] + 0.35 * m[ObsVec::BRITTLENESS] + 0.20 * m[ObsVec::DENSITY]).clamp(-1.0, 1.0),
            (0.65 * m[ObsVec::TEMP] + 0.35 * (intero.thermal_heat_error - intero.thermal_cold_error)).clamp(-1.0, 1.0),
            (0.60 * m[ObsVec::BIO] - 0.40 * intero.energy_deficit).clamp(-1.0, 1.0),
            (0.50 * m[ObsVec::OPTICAL] + 0.30 * intero.social_affiliation_drive - 0.20 * intero.hydration_deficit)
                .clamp(-1.0, 1.0),
            if senses.precision[ObsVec::THERMAL_K] > 0.0 { m[ObsVec::THERMAL_K] } else { 0.0 },
            if senses.precision[ObsVec::MAGNETIC] > 0.0 { m[ObsVec::MAGNETIC] } else { 0.0 },
            if senses.precision[ObsVec::ELECTRICAL] > 0.0 { m[ObsVec::ELECTRICAL] } else { 0.0 },
            if senses.precision[ObsVec::BANDGAP] > 0.0 { m[ObsVec::BANDGAP] } else { 0.0 },
        ]
    }

    /// Predict the next interoceptive error vector under motor primitive family `motor_idx`.
    pub fn predict_next_intero(&self, motor_idx: usize, z: &[f32; LATENT_DIM], cur: &Interoception) -> Interoception {
        let base = cur.as_array();
        let mut pred = [0.0f32; INTERO_DIM];
        let w = &self.w_intero[motor_idx.min(MOTOR_PRIMITIVE_COUNT - 1)];
        for i in 0..INTERO_DIM {
            let mut delta = 0.0f32;
            for k in 0..LATENT_DIM {
                delta += w[i][k] * z[k];
            }
            pred[i] = (base[i] + delta.clamp(-0.6, 0.6)).clamp(0.0, 1.0);
        }
        Interoception {
            energy_deficit: pred[0],
            hydration_deficit: pred[1],
            thermal_cold_error: pred[2],
            thermal_heat_error: pred[3],
            nociceptive_pain: pred[4],
            fatigue: pred[5],
            oxygen_stress: pred[6],
            social_affiliation_drive: pred[7],
            threat_arousal: cur.threat_arousal,
            surplus_margin: cur.surplus_margin,
        }
    }

    /// Epistemic uncertainty `[0..1]` for motor primitive family `motor_idx` (drives information gain).
    #[inline]
    pub fn epistemic_uncertainty(&self, motor_idx: usize) -> f32 {
        let m = motor_idx.min(MOTOR_PRIMITIVE_COUNT - 1);
        let nov = 1.0 / (1.0 + (self.visits[m] as f32) * 0.12);
        (0.55 * nov + 0.45 * self.pred_error_ema[m]).clamp(0.0, 1.0)
    }

    /// Update transition weights `W_intero[motor]` from observed interoceptive transition
    /// `(z_before, intero_before) -> intero_after`, strictly masking blind hidden channels (`INV-05`)!
    /// Returns prediction surprise magnitude `[0..1]`.
    pub fn update_from_transition(
        &mut self,
        motor_idx: usize,
        z_before: &[f32; LATENT_DIM],
        intero_before: &Interoception,
        intero_after: &Interoception,
        senses: &SenseProfile,
    ) -> f32 {
        let m = motor_idx.min(MOTOR_PRIMITIVE_COUNT - 1);
        let before = intero_before.as_array();
        let after = intero_after.as_array();
        let mut pred_err_sq = 0.0f32;
        let lr = 0.18f32;

        for (i, w_row) in self.w_intero[m].iter_mut().enumerate() {
            let actual_delta = after[i] - before[i];
            let pred_delta: f32 = w_row.iter().zip(z_before).map(|(w, zb)| w * zb).sum();
            let err = actual_delta - pred_delta;
            pred_err_sq += err * err;
            for (k, (w, &zb)) in w_row.iter_mut().zip(z_before).enumerate() {
                // INV-05 strict: NEVER update weights on a blind hidden channel!
                if k >= 4 && senses.precision[k + 2] == 0.0 {
                    *w = 0.0;
                    continue;
                }
                *w = (*w + lr * err * zb).clamp(-1.5, 1.5);
            }
        }
        let surprise = (pred_err_sq.sqrt() * 1.4).clamp(0.0, 1.0);
        self.visits[m] = self.visits[m].saturating_add(1);
        self.pred_error_ema[m] = (self.pred_error_ema[m] * 0.82 + surprise * 0.18).clamp(0.0, 1.0);
        self.total_updates = self.total_updates.saturating_add(1);
        surprise
    }

    /// Strict `INV-05` audit: verifies ZERO non-zero belief or weight exists on any blind hidden sense!
    pub fn audit_no_leak(&self, senses: &SenseProfile) -> bool {
        for hidden_slot in 0..4 {
            let sense_idx = hidden_slot + 6; // ObsVec 6..=9
            if senses.precision[sense_idx] == 0.0 {
                let z_idx = hidden_slot + 4;
                if self.belief_z[z_idx] != 0.0 {
                    return false;
                }
                for m in 0..MOTOR_PRIMITIVE_COUNT {
                    for i in 0..INTERO_DIM {
                        if self.w_intero[m][i][z_idx] != 0.0 {
                            return false;
                        }
                    }
                }
            }
        }
        true
    }

    pub fn active_learned_links(&self) -> usize {
        let mut count = 0usize;
        for m in 0..MOTOR_PRIMITIVE_COUNT {
            for i in 0..INTERO_DIM {
                let mag: f32 = self.w_intero[m][i].iter().map(|v| v.abs()).sum();
                if mag > 0.06 {
                    count += 1;
                }
            }
        }
        count
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        for &v in &self.belief_z {
            h.write_f32(v);
        }
        for m in &self.w_intero {
            for row in m {
                for &v in row {
                    h.write_f32(v);
                }
            }
        }
        for &v in &self.visits {
            h.write_u32(v);
        }
        for &v in &self.pred_error_ema {
            h.write_f32(v);
        }
        h.write_u32(self.total_updates);
    }
}

/// Complete Two-Timescale Homeostatic Active-Inference + Decentralized CPC cognitive state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentMind {
    pub senses: SenseProfile,
    pub fast_net: FastHabitNet,
    pub world_model: LatentWorldModel,
    pub cpc: CpcCodec,
    pub peers: PeerFamiliarity,
    pub affect: crate::affect::AffectMemory,
    pub last_think_s: f64,
    pub last_motor: MotorPrimitive,
    pub last_layer: PolicyLayer,
    /// Visual gaze heading (radians) updated by `Orient` and locomotion (rendered at Zoom Tier 3!).
    pub gaze_yaw_rad: f32,
    /// Most recent acoustic emission `[pitch_band, f0..f3]` and sim timestamp for Tier-3 speech rings.
    pub last_emitted_acoustic: Option<([f32; ACOUSTIC_DIM], f64)>,
    /// Most recent prediction error (surprise) `[0..1]`.
    pub last_surprise: f32,
    /// Rolling ring of the last 24 Active-Inference surprise samples (rendered in Person Inspector!).
    pub surprise_trace: [f32; SURPRISE_TRACE_LEN],
    pub surprise_cursor: u8,
    /// Recently woken hidden sensory channel (`6..=9`) for epistemic exploration.
    pub recently_woken_channel: Option<u8>,
    /// Short sliding buffer of recent motor primitives for habit compilation.
    pub recent_chain: [MotorPrimitive; 2],
    pub recent_chain_len: u8,
}

impl Default for AgentMind {
    fn default() -> Self {
        Self {
            senses: SenseProfile::default(),
            fast_net: FastHabitNet::default(),
            world_model: LatentWorldModel::default(),
            cpc: CpcCodec::default(),
            peers: PeerFamiliarity::default(),
            affect: Default::default(),
            last_think_s: -1.0,
            last_motor: MotorPrimitive::default(),
            last_layer: PolicyLayer::FastHabit,
            gaze_yaw_rad: 0.0,
            last_emitted_acoustic: None,
            last_surprise: 0.0,
            surprise_trace: [0.0; SURPRISE_TRACE_LEN],
            surprise_cursor: 0,
            recently_woken_channel: None,
            recent_chain: [MotorPrimitive::default(); 2],
            recent_chain_len: 0,
        }
    }
}

impl AgentMind {
    /// Construct a fresh mind with an independent random CPC codec (zero shared language at tick 0!).
    pub fn new_with_rng(rng: &mut SplitMix64) -> Self {
        Self {
            cpc: CpcCodec::new_random(rng),
            ..Self::default()
        }
    }

    /// Strict `INV-05` audit across belief state and transition weights.
    pub fn audit_no_leak(&self) -> bool {
        self.world_model.audit_no_leak(&self.senses)
    }

    /// Two-timescale motor decision:
    /// 1. Encodes masked perceptual belief `z` (`INV-05` strict).
    /// 2. Evaluates `int8 × int8 -> int32` `FastHabitNet` logits across all 10 primitive families.
    /// 3. Wakes the event-driven Active-Inference Expected Free Energy planner ONLY when surprise,
    ///    homeostatic urgency, curiosity surplus, or a salient acoustic/visual mark event crosses
    ///    threshold — otherwise executes directly from the fast habit layer!
    pub fn decide_motor(
        &mut self,
        field: &PerceptualField,
        constants: &SimulationConstants,
        rng: &mut SplitMix64,
    ) -> MotorAction {
        let z = self.world_model.encode_belief(&field.at_hand, &field.intero, &self.senses);
        self.world_model.belief_z = z;
        let cur_fe = field.intero.free_energy_cost();
        let urgency = field.intero.max_urgency();
        let surplus = field.intero.surplus_margin;

        // 1. Sub-microsecond `int8 × int8 -> int32` quantized fast policy logits.
        let x_i8 = FastHabitNet::quantize_inputs(field);
        let logits_i32 = self.fast_net.evaluate_logits_i32(&x_i8);

        // 2. Determine whether the event-driven Active-Inference layer wakes on this step.
        let wake_active_inference = self.last_surprise > 0.14
            || urgency > 0.20
            || field.heard_acoustic.is_some()
            || field.seen_mark_features.is_some()
            || self.recently_woken_channel.is_some()
            || (surplus > 0.35 && rng.next_f32() < 0.35 * constants.curiosity_w_max.clamp(0.2, 2.0));

        // 3. Construct concrete physically grounded candidate parameterization for each of the 10 primitives.
        let candidates = self.parameterize_primitives(field, &z, rng);

        // 4. Score all 10 primitives via FastHabitNet (and Active-Inference EFE when awake!).
        let epistemic_w = constants.curiosity_w_max * surplus * surplus * 0.95;
        let mut best_idx = 1usize; // Orient default
        let mut best_score = f32::NEG_INFINITY;
        let mut best_pred_fe_delta = 0.0f32;
        let mut layer = PolicyLayer::FastHabit;

        for (k, cand) in candidates.iter().enumerate() {
            if !cand.feasible {
                continue;
            }
            // Fast quantized score normalized to ~[-1.5, +1.5]
            let fast_score = (logits_i32[k] as f32) / 10_000.0;
            let score = if wake_active_inference {
                let pred_intero = self.world_model.predict_next_intero(k, &z, &field.intero);
                let learned_fe_gain = (cur_fe - pred_intero.free_energy_cost()).clamp(-1.0, 1.5);
                let pragmatic = cand.homeostatic_affordance + 0.55 * learned_fe_gain;
                let epistemic = epistemic_w * self.world_model.epistemic_uncertainty(k) * cand.epistemic_relevance;
                let jitter = (rng.next_f32() - 0.5) * 0.04;
                let total = pragmatic + 0.35 * fast_score + epistemic + jitter;
                if total > best_score {
                    best_pred_fe_delta = -learned_fe_gain;
                }
                total
            } else {
                fast_score + cand.homeostatic_affordance * 0.55
            };
            if score > best_score {
                best_score = score;
                best_idx = k;
            }
        }

        let primitive = candidates[best_idx].primitive;
        if matches!(primitive, MotorPrimitive::EmitAcoustic { .. } | MotorPrimitive::AlterSurface { .. }) {
            layer = PolicyLayer::CpcSocial;
        } else if wake_active_inference {
            layer = PolicyLayer::ActiveInference;
        }

        self.last_motor = primitive;
        self.last_layer = layer;
        if let MotorPrimitive::Orient { yaw_rad, .. } = primitive {
            self.gaze_yaw_rad = yaw_rad;
        } else if let MotorPrimitive::Locomote { dir_rad, .. } = primitive {
            self.gaze_yaw_rad = dir_rad;
        }
        let effort = (0.85 + 0.65 * urgency + 0.25 * surplus * rng.next_f32()).clamp(0.4, 1.8);
        MotorAction {
            primitive,
            effort,
            layer,
            predicted_fe_delta: best_pred_fe_delta,
        }
    }

    /// Online post-action update (Stage 5): updates both the Active-Inference latent transition
    /// weights (measuring prediction surprise!) and the fast `i8` Hebbian habit weights!
    pub fn update_after_motor(
        &mut self,
        field_before: &PerceptualField,
        action: &MotorAction,
        intero_after: &Interoception,
    ) {
        let z_before = self.world_model.belief_z;
        let kind = action.primitive.kind_index();
        let surprise = self.world_model.update_from_transition(
            kind,
            &z_before,
            &field_before.intero,
            intero_after,
            &self.senses,
        );
        self.last_surprise = surprise;
        let c = usize::from(self.surprise_cursor) % SURPRISE_TRACE_LEN;
        self.surprise_trace[c] = surprise;
        self.surprise_cursor = ((c + 1) % SURPRISE_TRACE_LEN) as u8;

        let fe_before = field_before.intero.free_energy_cost();
        let fe_after = intero_after.free_energy_cost();
        let fe_reduction = fe_before - fe_after;
        let x_i8 = FastHabitNet::quantize_inputs(field_before);
        self.fast_net.reinforce(kind, &x_i8, fe_reduction);

        // Compile 2-step motor habits whenever a chain consistently lowers homeostatic free energy!
        let rlen = usize::from(self.recent_chain_len);
        if rlen < 2 {
            self.recent_chain[rlen] = action.primitive;
            self.recent_chain_len += 1;
        } else {
            self.recent_chain[0] = self.recent_chain[1];
            self.recent_chain[1] = action.primitive;
        }
        if fe_reduction > 0.04 && self.recent_chain_len >= 2 {
            let ctx_tag = if field_before.intero.hydration_deficit > 0.2 {
                1
            } else if field_before.intero.energy_deficit > 0.2 {
                2
            } else if field_before.intero.thermal_cold_error > 0.2 {
                3
            } else {
                0
            };
            self.fast_net.record_habit(ctx_tag, &self.recent_chain, fe_reduction);
        }
        if surprise < 0.08 {
            self.recently_woken_channel = None;
        }
    }

    /// Ground each of the 10 irreducible [`MotorPrimitive`] families into concrete continuous
    /// sensory coordinates derived strictly from `PerceptualField` (zero entity IDs, zero domain goals!).
    fn parameterize_primitives(
        &self,
        f: &PerceptualField,
        z: &[f32; LATENT_DIM],
        rng: &mut SplitMix64,
    ) -> [CandidateMotor; MOTOR_PRIMITIVE_COUNT] {
        let i = &f.intero;
        let rand_dir = rng.range_f32(0.0, std::f32::consts::TAU);

        // 0. Locomote: orient toward highest physiological homeostatic gradient (away from threat,
        //    toward water/food/shelter/peer, or exploratory stride when surplus is high).
        let (loc_dir, loc_speed, loc_aff, loc_feasible) = if i.threat_arousal > 0.35
            && let Some(t) = f.nearest_threat
        {
            (t.dir_rad + std::f32::consts::PI, 1.0, 2.2 * i.threat_arousal, true)
        } else if i.oxygen_stress > 0.25 {
            (rand_dir, 0.9, 1.8 * i.oxygen_stress, true)
        } else if i.hydration_deficit > 0.12 && !f.surface_water_underfoot && !f.holding_liquid {
            if let Some(w) = f.nearest_water {
                (w.dir_rad, 0.95, 1.9 * i.hydration_deficit, true)
            } else {
                (rand_dir, 0.80, 1.1 * i.hydration_deficit, true)
            }
        } else if (i.energy_deficit > 0.04 || (!f.holding_edible && i.surplus_margin < 0.85)) && !f.holding_edible {
            if let Some(e) = f.nearest_edible {
                if e.dist_m > 2.2 {
                    (e.dir_rad, 0.92, 1.9 * i.energy_deficit + 0.55 * (1.0 - i.surplus_margin), true)
                } else {
                    (e.dir_rad, 0.20, 0.1, false)
                }
            } else {
                (rand_dir, 0.85, 1.1 * i.energy_deficit, true)
            }
        } else if (i.thermal_cold_error > 0.18 || i.thermal_heat_error > 0.25)
            && let Some(sh) = f.nearest_shelter
            && sh.dist_m > 2.0
        {
            (sh.dir_rad, 0.85, 1.4 * i.thermal_cold_error.max(i.thermal_heat_error), true)
        } else if i.social_affiliation_drive > 0.22
            && let Some(p) = f.nearest_peer
            && p.dist_m > 3.0
        {
            (p.dir_rad, 0.70, 0.75 * i.social_affiliation_drive, true)
        } else if f.held_count < 2
            && let Some(lo) = f.nearest_loose_solid
            && lo.dist_m > 2.2
        {
            (lo.dir_rad, 0.65, 0.25 * i.surplus_margin, true)
        } else {
            (rand_dir, 0.50, 0.08 * i.surplus_margin, i.fatigue < 0.7)
        };

        // 1. Orient: rest/recover when fatigued, or inspect nearby marked surface / peer / held item.
        let (ori_yaw, ori_dist, ori_aff) = if let Some(m) = f.nearest_marked
            && m.dist_m <= 4.5
        {
            (m.dir_rad, m.dist_m, 0.42 * i.surplus_margin + 0.15)
        } else if i.fatigue > 0.35 {
            (self.gaze_yaw_rad, 1.0, 1.15 * i.fatigue)
        } else if let Some(p) = f.nearest_peer {
            (p.dir_rad, p.dist_m.min(12.0), 0.12 + 0.20 * i.social_affiliation_drive)
        } else {
            (rand_dir, 2.5, 0.08)
        };

        // 2. GraspRelease: grasp reachable edible harvest, loose solid/tool, calm fauna, or drop seed.
        let (grasp_slot, grasp_force, grasp_aff, grasp_ok) = if f.nearest_edible.is_some_and(|e| e.dist_m <= 2.6)
            && (i.energy_deficit > 0.05 || !f.holding_edible)
        {
            // Target slot 0 = nearest reachable bearing plant or edible morsel
            (0u8, 0.85, 1.85 * i.energy_deficit + 0.45, true)
        } else if f.nearest_loose_solid.is_some_and(|l| l.dist_m <= 2.6) && f.held_count < 3 {
            // Target slot 1 = nearest reachable loose stone/wood/clay/hide
            (1u8, 0.80, 0.42 * i.surplus_margin + 0.18 * i.thermal_cold_error, true)
        } else if f.nearest_fauna.is_some_and(|a| a.dist_m <= 5.0) {
            // Target slot 2 = gentle tactile feeding/contact with reachable non-predator fauna
            (2u8, (0.40 + 0.65 * i.energy_deficit).min(1.0),
                0.32 * i.surplus_margin + 1.1 * i.energy_deficit, true)
        } else if f.holding_seed && i.surplus_margin > 0.35 && f.held_count >= 2 {
            // Release a held seed onto soil (grip_force_frac = 0.0 -> natural drop/germination!)
            (3u8, 0.0, 0.28 * i.surplus_margin, true)
        } else {
            (0u8, 0.5, 0.0, false)
        };

        // 3. ApplyImpulse: kinetic blow between held stone/part & target (flaking, cutting, forging).
        let imp_ok = f.held_count >= 1
            && (f.held_count >= 2 || f.nearest_loose_solid.is_some_and(|l| l.dist_m <= 3.0));
        let imp_aff = if imp_ok { 0.34 * i.surplus_margin } else { -1.0 };

        // 4. ApplySustainedForce: rubbing/grinding (friction heat!), cord-binding, spinning, clay shaping.
        let sust_ok = f.held_count >= 1;
        let sust_aff = if sust_ok {
            0.34 * i.surplus_margin + 0.55 * i.thermal_cold_error
        } else {
            -1.0
        };

        // 5. TransferMatter: scoop water into vessel, stack parts into shelter/hearth, plant seed, share food.
        let (tx_src, tx_dst, tx_aff, tx_ok) = if f.surface_water_underfoot && f.held_count >= 1 && !f.holding_liquid {
            (MatterEndpoint::SurfaceWater, MatterEndpoint::LeftHand, 0.45 * i.hydration_deficit + 0.25, true)
        } else if f.nearest_peer.is_some_and(|p| p.dist_m <= 3.5) && !f.holding_edible && i.energy_deficit > 0.4 {
            (MatterEndpoint::NearbyPeer, MatterEndpoint::LeftHand, 1.2 * i.energy_deficit, true)
        } else if f.holding_edible && f.nearest_peer.is_some_and(|p| p.dist_m <= 3.5) && i.energy_deficit < 0.10 {
            (MatterEndpoint::LeftHand, MatterEndpoint::NearbyPeer, 0.38 * i.social_affiliation_drive, true)
        } else if f.holding_liquid && f.dry_ground_with_plants && i.hydration_deficit < 0.10 && i.surplus_margin > 0.25 {
            (MatterEndpoint::LeftHand, MatterEndpoint::GroundPatch, 0.45 * i.surplus_margin, true)
        } else if f.held_count >= 1 && f.nearest_loose_solid.is_some_and(|l| l.dist_m <= 3.5) {
            (MatterEndpoint::LeftHand, MatterEndpoint::NearbyCavity, 0.34 * i.surplus_margin + 0.35 * i.thermal_cold_error, true)
        } else if f.holding_seed && i.surplus_margin > 0.25 {
            (MatterEndpoint::LeftHand, MatterEndpoint::GroundPatch, 0.30 * i.surplus_margin, true)
        } else {
            (MatterEndpoint::LeftHand, MatterEndpoint::GroundPatch, 0.0, false)
        };

        // 6. AttachDetachBody: wrap held insulating hide/cloth onto uncovered SkinZone when cold!
        let attach_ok = f.holding_insulating_wrap && f.has_uncovered_zone && i.thermal_cold_error > 0.08;
        let attach_aff = if attach_ok { 1.65 * i.thermal_cold_error + 0.35 } else { -1.0 };

        // 7. IngestExhale: sip liquid, bite/chew food at mouth, or blow forced airflow onto embers!
        let (ing_mode, ing_aff, ing_ok) = if (f.surface_water_underfoot || f.holding_liquid) && i.hydration_deficit > 0.05 {
            (IngestMode::SipLiquid, 2.35 * i.hydration_deficit + 0.30, true)
        } else if f.holding_edible && i.energy_deficit > 0.04 {
            (IngestMode::BiteChew, 2.15 * i.energy_deficit + 0.25, true)
        } else if f.near_fire_ember {
            (IngestMode::ExhaleAir, 0.42 * i.surplus_margin + 0.65 * i.thermal_cold_error, true)
        } else {
            (IngestMode::BiteChew, 0.0, false)
        };

        // 8. EmitAcoustic: encode current latent belief `z` into a physical acoustic formant wave!
        let u = self.cpc.encode_acoustic(z);
        let emit_ok = f.nearest_peer.is_some_and(|p| p.dist_m <= 28.0) || f.heard_acoustic.is_some();
        let emit_aff = if emit_ok {
            let reply_boost = if f.heard_acoustic.is_some() { 0.45 } else { 0.0 };
            0.28 * i.surplus_margin + 0.35 * i.social_affiliation_drive + reply_boost
        } else {
            -1.0
        };

        // 9. AlterSurface: drag hard/pigment stylus across solid surface to leave 16×16 physical glyphs!
        let stroke = self.cpc.encode_glyph_stroke(z);
        let alter_ok = f.holding_hard_stylus
            && (f.held_count >= 2 || f.nearest_loose_solid.is_some_and(|l| l.dist_m <= 2.6));
        let alter_aff = if alter_ok { 0.34 * i.surplus_margin } else { -1.0 };

        [
            CandidateMotor {
                primitive: MotorPrimitive::Locomote {
                    dir_rad: loc_dir,
                    speed_frac: loc_speed,
                },
                homeostatic_affordance: loc_aff,
                epistemic_relevance: 0.35,
                feasible: loc_feasible,
            },
            CandidateMotor {
                primitive: MotorPrimitive::Orient {
                    yaw_rad: ori_yaw,
                    pitch_rad: 0.0,
                    focus_dist_m: ori_dist,
                },
                homeostatic_affordance: ori_aff,
                epistemic_relevance: 0.45,
                feasible: true,
            },
            CandidateMotor {
                primitive: MotorPrimitive::GraspRelease {
                    hand: HandSide::Right,
                    target_slot: grasp_slot,
                    grip_force_frac: grasp_force,
                },
                homeostatic_affordance: grasp_aff,
                epistemic_relevance: 0.55,
                feasible: grasp_ok,
            },
            CandidateMotor {
                primitive: MotorPrimitive::ApplyImpulse {
                    hand: HandSide::Right,
                    dir_vec: [self.gaze_yaw_rad.cos(), self.gaze_yaw_rad.sin(), -0.6],
                    energy_frac: (0.65 + 0.30 * rng.next_f32()).clamp(0.3, 1.0),
                },
                homeostatic_affordance: imp_aff,
                epistemic_relevance: 0.95,
                feasible: imp_ok,
            },
            CandidateMotor {
                primitive: MotorPrimitive::ApplySustainedForce {
                    hands_mode: HandsMode::Both,
                    force_vec: [self.gaze_yaw_rad.cos(), self.gaze_yaw_rad.sin(), 0.0],
                    torque_nm: 6.0,
                    oscillatory_hz: 3.5,
                },
                homeostatic_affordance: sust_aff,
                epistemic_relevance: 1.0,
                feasible: sust_ok,
            },
            CandidateMotor {
                primitive: MotorPrimitive::TransferMatter {
                    source: tx_src,
                    dest: tx_dst,
                    rate_frac: 0.85,
                },
                homeostatic_affordance: tx_aff,
                epistemic_relevance: 0.85,
                feasible: tx_ok,
            },
            CandidateMotor {
                primitive: MotorPrimitive::AttachDetachBody {
                    zone: SkinZone::Torso,
                    assembly_slot: 0,
                    attach: true,
                },
                homeostatic_affordance: attach_aff,
                epistemic_relevance: 0.60,
                feasible: attach_ok,
            },
            CandidateMotor {
                primitive: MotorPrimitive::IngestExhale {
                    mode: ing_mode,
                    rate_frac: 0.90,
                },
                homeostatic_affordance: ing_aff,
                epistemic_relevance: if matches!(ing_mode, IngestMode::ExhaleAir) { 0.90 } else { 0.25 },
                feasible: ing_ok,
            },
            CandidateMotor {
                primitive: MotorPrimitive::EmitAcoustic {
                    pitch_band: u[0],
                    formant_vec: [u[1], u[2], u[3], u[4]],
                    amplitude_frac: 0.80,
                },
                homeostatic_affordance: emit_aff,
                epistemic_relevance: 0.80,
                feasible: emit_ok,
            },
            CandidateMotor {
                primitive: MotorPrimitive::AlterSurface {
                    hand: HandSide::Right,
                    stroke_vec: stroke,
                    pressure_frac: 0.85,
                },
                homeostatic_affordance: alter_aff,
                epistemic_relevance: 0.85,
                feasible: alter_ok,
            },
        ]
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        self.senses.hash_into(h);
        self.fast_net.hash_into(h);
        self.world_model.hash_into(h);
        self.cpc.hash_into(h);
        self.peers.hash_into(h);
        self.affect.hash_into(h);
        h.write_f64(self.last_think_s);
        self.last_motor.hash_into(h);
        h.write_u8(self.last_layer as u8);
        h.write_f32(self.gaze_yaw_rad);
        if let Some((f, t)) = self.last_emitted_acoustic {
            h.write_u8(1);
            for v in f {
                h.write_f32(v);
            }
            h.write_f64(t);
        } else {
            h.write_u8(0);
        }
        h.write_f32(self.last_surprise);
        for v in self.surprise_trace {
            h.write_f32(v);
        }
        h.write_u8(self.surprise_cursor);
        h.write_u8(self.recently_woken_channel.unwrap_or(255));
        h.write_u8(self.recent_chain_len);
        for i in 0..usize::from(self.recent_chain_len).min(2) {
            self.recent_chain[i].hash_into(h);
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct CandidateMotor {
    primitive: MotorPrimitive,
    homeostatic_affordance: f32,
    epistemic_relevance: f32,
    feasible: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpc::cpc_mutual_intelligibility;
    use crate::senses::Bearing;

    #[test]
    fn fast_habit_net_i8_dot_product_is_exact_and_reinforces_homeostatic_reduction() {
        let mut net = FastHabitNet::default();
        let field = PerceptualField {
            intero: Interoception {
                hydration_deficit: 0.85,
                ..Interoception::default()
            },
            surface_water_underfoot: true,
            ..PerceptualField::default()
        };
        let x = FastHabitNet::quantize_inputs(&field);
        let logits0 = net.evaluate_logits_i32(&x);
        // Primitive 7 (IngestExhale) should beat idle Orient when thirsty with water underfoot.
        assert!(logits0[7] > logits0[1], "expected IngestExhale logit {} > Orient {}", logits0[7], logits0[1]);

        let before = logits0[7];
        net.reinforce(7, &x, 0.8);
        let after = net.evaluate_logits_i32(&x)[7];
        assert!(after > before, "expected Hebbian reinforcement: {before} -> {after}");
    }

    #[test]
    fn active_inference_enforces_inv05_zero_leak_on_blind_hidden_channels() {
        let mut rng = SplitMix64::new(77);
        let mut mind = AgentMind::new_with_rng(&mut rng);
        assert!(mind.audit_no_leak());

        let mut obs = ObsVec::default();
        obs.channels[ObsVec::ELECTRICAL] = crate::senses::PerceivedChannel {
            value: 6.5,
            precision: 0.0, // strictly blind!
        };
        let field = PerceptualField {
            at_hand: obs,
            intero: Interoception {
                energy_deficit: 0.5,
                ..Interoception::default()
            },
            holding_edible: true,
            ..PerceptualField::default()
        };
        let act = mind.decide_motor(&field, &SimulationConstants::default(), &mut rng);
        assert!(matches!(act.primitive, MotorPrimitive::IngestExhale { mode: IngestMode::BiteChew, .. }));
        mind.update_after_motor(&field, &act, &Interoception::default());
        assert!(mind.audit_no_leak(), "INV-05 violated: hidden channel weight mutated while blind!");
    }

    #[test]
    fn decentralized_cpc_builds_mutual_intelligibility_without_copying_structs() {
        let mut rng_a = SplitMix64::new(101);
        let mut rng_b = SplitMix64::new(202);
        let mut rng_c = SplitMix64::new(303);
        let mut a = CpcCodec::new_random(&mut rng_a);
        let mut b = CpcCodec::new_random(&mut rng_b);
        let c = CpcCodec::new_random(&mut rng_c);

        assert_eq!(cpc_mutual_intelligibility(&a, &b), 0.0);

        // Co-attended physical latent events exchanged STRICTLY via 5-float acoustic formant waves!
        let probes: [[f32; LATENT_DIM]; 4] = [
            [0.8, 0.2, 0.0, 0.5, 0.0, 0.0, 0.0, 0.0],
            [0.0, 0.8, 0.6, 0.0, 0.3, 0.0, 0.0, 0.0],
            [0.1, 0.0, 0.2, 0.8, 0.6, 0.2, 0.0, 0.0],
            [0.4, -0.3, 0.5, 0.0, 0.0, 0.8, 0.0, 0.0],
        ];
        for step in 0..48 {
            let z = probes[step % probes.len()];
            if (step / probes.len()).is_multiple_of(2) {
                let wave = a.encode_acoustic(&z);
                b.observe_joint_acoustic(wave, z, 1.0);
            } else {
                let wave = b.encode_acoustic(&z);
                a.observe_joint_acoustic(wave, z, 1.0);
            }
        }
        let ab = cpc_mutual_intelligibility(&a, &b);
        let ac = cpc_mutual_intelligibility(&a, &c);
        assert!(ab > 0.70, "expected converged CPC intelligibility between A and B, got {ab}");
        assert!(ab > ac + 0.35, "expected interacting band (AB={ab}) >> isolated stranger (AC={ac})");
    }

    #[test]
    fn homeostatic_active_inference_chooses_wearable_wrap_when_cold() {
        let mut rng = SplitMix64::new(404);
        let mut mind = AgentMind::new_with_rng(&mut rng);
        let field = PerceptualField {
            intero: Interoception {
                thermal_cold_error: 0.75,
                ..Interoception::default()
            },
            holding_insulating_wrap: true,
            has_uncovered_zone: true,
            nearest_peer: Some(Bearing { dir_rad: 0.5, dist_m: 8.0 }),
            ..PerceptualField::default()
        };
        let act = mind.decide_motor(&field, &SimulationConstants::default(), &mut rng);
        assert!(matches!(act.primitive, MotorPrimitive::AttachDetachBody { attach: true, .. }), "got {:?}", act.primitive);
    }
}
