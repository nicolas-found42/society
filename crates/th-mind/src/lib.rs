pub mod language;
pub mod memory;
pub mod mind;
pub mod senses;
pub mod social;

pub use language::{Lexicon, LexiconEntry, mutual_intelligibility};
pub use memory::{ActionOp, BundledSkill, CausalRule, OutcomeVec, PropInterval, RuleBank, TrialRecord};
pub use mind::{AgentMind, BodyDrives, ExperimentStrategy, IntendedAction};
pub use senses::{ObsVec, PerceivedChannel, SenseProfile};
pub use social::{SocialMemory, SocialRelation};
