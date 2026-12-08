//! A bounded trace of felt and observed distress. No agent receives a cause-of-death label.
use crate::Interoception;
use serde::{Deserialize, Serialize};
use soc_core::CanonicalHasher;

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct AffectMemory {
    /// Lasting sensitization to bodily deficits after witnessing distress.
    pub caution: f32,
    /// Recently observed agitation or calm in nearby people.
    pub arousal: f32,
    episode: f32,
}

impl AffectMemory {
    pub fn witness_conflict(&mut self, intensity: f32) {
        self.arousal = (self.arousal + intensity.clamp(0.0, 1.0)).min(1.0);
    }

    pub fn witness_loss(&mut self, familiarity: f32) {
        self.episode = (self.episode + 0.25 + 0.5 * familiarity.clamp(0.0, 1.0)).min(1.0);
        self.caution = (self.caution + self.episode * 0.25).min(1.0);
    }

    pub fn update(&mut self, days: f32, local_distress: f32, resting: bool) {
        let approach = -(-days.max(0.0) * 2.0).exp_m1();
        self.arousal += (local_distress.clamp(0.0, 1.0) - self.arousal) * approach;
        if resting {
            // Replay consolidates the remaining episode once. Splitting a night does not add extra memories.
            let replay = self.episode * approach;
            self.caution += (1.0 - self.caution) * replay * 0.3;
            self.episode -= replay;
        }
        self.episode *= (-days / 8.0).exp();
        self.caution *= (-days / 365.0).exp();
    }

    pub fn anticipate(&self, baseline: Interoception, sensitivity: f32) -> Interoception {
        let gain = 1.0 + 0.5 * self.caution * sensitivity;
        Interoception {
            energy_deficit: (baseline.energy_deficit * gain).min(1.0),
            hydration_deficit: (baseline.hydration_deficit * gain).min(1.0),
            threat_arousal: (baseline.threat_arousal + self.arousal * 0.3 * sensitivity).min(1.0),
            ..baseline
        }
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        h.write_f32(self.caution);
        h.write_f32(self.arousal);
        h.write_f32(self.episode);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn loss_is_consolidated_during_rest_and_fades_without_new_evidence() {
        let mut awake = AffectMemory::default();
        awake.witness_loss(0.8);
        let mut sleeping = awake;
        sleeping.update(0.5, 0.8, true);
        awake.update(0.5, 0.8, false);
        assert!(sleeping.caution > awake.caution && sleeping.episode < awake.episode);
        let baseline = Interoception {
            energy_deficit: 0.2,
            ..Default::default()
        };
        let anticipated = sleeping.anticipate(baseline, 1.0);
        assert!(
            anticipated.energy_deficit > baseline.energy_deficit
                && anticipated.threat_arousal > 0.0
        );
        sleeping.update(730.0, 0.0, false);
        assert!(sleeping.caution < 0.1 && sleeping.arousal < 0.01);
    }
}
