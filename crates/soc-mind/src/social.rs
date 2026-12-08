use serde::{Deserialize, Serialize};
use soc_core::{AgentId, CanonicalHasher};

pub const MAX_SOCIAL_RELATIONS: usize = 64;

/// One remembered individual in a villager's social memory (PRD 5.4 / OQ-11).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct SocialRelation {
    pub occupied: bool,
    pub target_id: AgentId,
    /// Genetic relatedness [0.0..1.0]: 0.5 parent/child/sibling, 0.25 grandparent, 0.0 unrelated.
    pub kinship: f32,
    pub familiarity: f32,
    pub trust: f32,
    /// Positive = they owe me; negative = I owe them.
    pub favors_owed: f32,
    pub grievance: f32,
    pub last_seen_tick: u64,
}

impl SocialRelation {
    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u8(u8::from(self.occupied));
        if !self.occupied {
            return;
        }
        hasher.write_u64(self.target_id.raw());
        hasher.write_f32(self.kinship);
        hasher.write_f32(self.familiarity);
        hasher.write_f32(self.trust);
        hasher.write_f32(self.favors_owed);
        hasher.write_f32(self.grievance);
        hasher.write_u64(self.last_seen_tick);
    }
}

/// Compact social memory (grows on demand up to 64 slots, zero wasted empty slots).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SocialMemory {
    pub relations: Vec<SocialRelation>,
}

impl SocialMemory {
    pub fn get(&self, target_id: AgentId) -> Option<&SocialRelation> {
        self.relations
            .iter()
            .find(|r| r.occupied && r.target_id == target_id)
    }

    pub fn upsert(
        &mut self,
        target_id: AgentId,
        kinship_delta: f32,
        trust_delta: f32,
        favor_delta: f32,
        grievance_delta: f32,
        tick: u64,
    ) {
        if let Some(rel) = self
            .relations
            .iter_mut()
            .find(|r| r.occupied && r.target_id == target_id)
        {
            rel.kinship = (rel.kinship + kinship_delta).clamp(0.0, 1.0);
            rel.familiarity = (rel.familiarity + 0.05).clamp(0.0, 1.0);
            rel.trust = (rel.trust + trust_delta).clamp(-1.0, 1.0);
            rel.favors_owed = (rel.favors_owed + favor_delta).clamp(-10.0, 10.0);
            rel.grievance = (rel.grievance + grievance_delta).clamp(0.0, 10.0);
            rel.last_seen_tick = tick;
            return;
        }
        let new_rel = SocialRelation {
            occupied: true,
            target_id,
            kinship: kinship_delta.clamp(0.0, 1.0),
            familiarity: 0.1,
            trust: trust_delta.clamp(-1.0, 1.0),
            favors_owed: favor_delta.clamp(-10.0, 10.0),
            grievance: grievance_delta.clamp(0.0, 10.0),
            last_seen_tick: tick,
        };
        if let Some(empty) = self.relations.iter().position(|r| !r.occupied) {
            self.relations[empty] = new_rel;
            return;
        }
        if self.relations.len() < MAX_SOCIAL_RELATIONS {
            self.relations.push(new_rel);
            return;
        }
        // Evict lowest-kinship, lowest-salience oldest relation.
        let mut worst_idx = 0;
        let mut worst_score = f32::INFINITY;
        for (i, r) in self.relations.iter().enumerate() {
            let score = r.kinship * 10.0 + r.familiarity + r.grievance + (r.last_seen_tick as f32) * 1e-7;
            if score < worst_score {
                worst_score = score;
                worst_idx = i;
            }
        }
        self.relations[worst_idx] = new_rel;
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        let count = self.relations.iter().filter(|r| r.occupied).count() as u16;
        hasher.write_u16(count);
        for (slot, r) in self.relations.iter().enumerate() {
            if r.occupied {
                hasher.write_u16(slot as u16);
                r.hash_into(hasher);
            }
        }
    }
}
