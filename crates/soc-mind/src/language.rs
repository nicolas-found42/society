use crate::memory::PropInterval;
use crate::senses::ObsVec;
use serde::{Deserialize, Serialize};
use soc_core::{CanonicalHasher, SplitMix64};

/// Exact LexiconEntry from objects_and_language_spec.md.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LexiconEntry {
    /// Invented sound sequence (non-English syllable bytes).
    pub token: [u8; 8],
    pub referent_obs: [PropInterval; 10],
    /// Perceived length, mass, sharpness, curve, hollowness.
    pub referent_geom: [PropInterval; 5],
    /// Seen outcomes: cuts, heats, holds liquid, conducts, hurts, feeds.
    pub referent_affordance: [f32; 6],
    pub usage_count: u32,
    /// Share of nearby people who resolve this token the same way (shared >= 0.5).
    pub shared_agreement: f32,
}

impl LexiconEntry {
    /// Human-readable phonetic rendering of the invented sound token for the observer UI.
    pub fn phonetic_str(&self) -> String {
        let mut s = String::with_capacity(8);
        for &b in &self.token {
            if b == 0 {
                break;
            }
            s.push(b as char);
        }
        s
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_bytes(&self.token);
        for p in &self.referent_obs {
            p.hash_into(hasher);
        }
        for g in &self.referent_geom {
            g.hash_into(hasher);
        }
        for a in self.referent_affordance {
            hasher.write_f32(a);
        }
        hasher.write_u32(self.usage_count);
        hasher.write_f32(self.shared_agreement);
    }
}

pub const MAX_LEXICON_ENTRIES: usize = 64;

/// Villager's emergent lexicon. Starts completely empty (PRD 5.4).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Lexicon {
    pub entries: Vec<LexiconEntry>,
}

impl Lexicon {
    /// Coin a novel non-English phonetic token tied to perceived properties & affordances.
    pub fn coin_word(
        &mut self,
        obs: &ObsVec,
        geom_est: [f32; 5],
        affordance: [f32; 6],
        rng: &mut SplitMix64,
    ) -> [u8; 8] {
        const CONSONANTS: &[u8] = b"kptmnlrsvzh";
        const VOWELS: &[u8] = b"aeiou";
        let mut token = [0u8; 8];
        let syllables = 2 + rng.next_usize(2); // 2 or 3 CV syllables
        for s in 0..syllables {
            token[s * 2] = CONSONANTS[rng.next_usize(CONSONANTS.len())];
            token[s * 2 + 1] = VOWELS[rng.next_usize(VOWELS.len())];
        }

        let mut referent_obs = [PropInterval::inactive(); 10];
        for (i, slot) in referent_obs.iter_mut().enumerate() {
            if obs.channels[i].precision > 0.0 {
                *slot = PropInterval::around(obs.channels[i].value, ObsVec::CHANNEL_SPANS[i] * 0.12);
            }
        }
        let mut referent_geom = [PropInterval::inactive(); 5];
        for i in 0..5 {
            referent_geom[i] = PropInterval::around(geom_est[i], geom_est[i].abs() * 0.25 + 0.05);
        }

        let entry = LexiconEntry {
            token,
            referent_obs,
            referent_geom,
            referent_affordance: affordance,
            usage_count: 1,
            shared_agreement: 0.15,
        };

        if self.entries.len() < MAX_LEXICON_ENTRIES {
            self.entries.push(entry);
        } else if let Some((idx, _)) = self
            .entries
            .iter()
            .enumerate()
            .min_by_key(|(_, e)| e.usage_count)
        {
            self.entries[idx] = entry;
        }
        token
    }

    /// Hear a neighbor's word while jointly attending to a referent; raises agreement on alignment.
    pub fn hear_word(&mut self, incoming: &LexiconEntry) -> bool {
        if let Some(existing) = self.entries.iter_mut().find(|e| e.token == incoming.token) {
            existing.usage_count = existing.usage_count.saturating_add(1);
            existing.shared_agreement = (existing.shared_agreement + 0.18).min(1.0);
            true
        } else {
            let mut adopted = *incoming;
            adopted.usage_count = 1;
            adopted.shared_agreement = (incoming.shared_agreement + 0.15).min(0.95);
            if self.entries.len() < MAX_LEXICON_ENTRIES {
                self.entries.push(adopted);
            } else if let Some((idx, _)) = self
                .entries
                .iter()
                .enumerate()
                .min_by_key(|(_, e)| e.usage_count)
            {
                self.entries[idx] = adopted;
            }
            false
        }
    }

    pub fn shared_word_count(&self) -> usize {
        self.entries.iter().filter(|e| e.shared_agreement >= 0.5).count()
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u32(self.entries.len() as u32);
        for e in &self.entries {
            e.hash_into(hasher);
        }
    }
}

/// Mutual intelligibility [0.0, 1.0] between two villagers' lexicons.
pub fn mutual_intelligibility(a: &Lexicon, b: &Lexicon) -> f32 {
    if a.entries.is_empty() || b.entries.is_empty() {
        return 0.0;
    }
    let mut matches = 0u32;
    for ea in &a.entries {
        if b.entries.iter().any(|eb| eb.token == ea.token) {
            matches += 1;
        }
    }
    let denom = a.entries.len().max(b.entries.len()) as f32;
    (matches as f32 / denom).clamp(0.0, 1.0)
}
