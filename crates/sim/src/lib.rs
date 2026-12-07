//! Pure simulation state machine. No IO, no network, no clock.
//!
//! Everything here is deterministic given (state, seed, inputs). The policy,
//! the speaker and the check are code in this crate; the server crate is the
//! shell around them: persistence, the control API, the window.

// The sim does bounded arithmetic on small counts and unit-range f32 scores;
// every cast below is value-checked by the surrounding clamps and tests.
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "bounded small-count and unit-range arithmetic"
)]

mod action;
mod agent_lists;
mod building;
mod catalog;
mod check;
mod event_history;
mod fact_history;
mod grammar;
mod grammar_first;
mod grammar_second;
mod history;
mod history_text;
mod memory;
pub mod observer;
mod policy;
mod profession;
mod rng;
pub mod save_delta;
mod speaker;
mod town;
pub mod turn;
mod world;

/// Two decimals, so a score that reaches JSON is a number a reader can hold in
/// their head rather than `0.8999999761581421`.
pub(crate) fn round2(x: f32) -> f32 {
    (x * 100.0).round() / 100.0
}

pub use action::{
    action_phrase, affordances, apply, apply_decision, shortlist, Intent, Outcome, SocialAct, Verb,
    NOVELTY_WINDOW,
};
pub use building::{Building, BuildingKind, Settlement};
pub use catalog::{meta_for, ActionMeta, Category, Need, ACTIONS, GO_META, SPEECH_MENU};
pub use check::{grounded, settle, Claim, Pred, Verdict, DISCREDITED, GROUNDED};
pub use event_history::EventHistory;
pub use fact_history::FactHistory;
pub use grammar::{count_rules, missing_cells, FIRST_FLOOR, REGISTER_KEYS, SECOND_FLOOR};
pub use history::{with_positional_checkpoint_history, History, HistoryIter};
pub use history_text::{
    intern_history_during, CheckpointTextEncoder, CheckpointTextTable, HistoryText,
};
pub use memory::{Belief, Fact, Memory, MemoryKind, MEMORY_CAP, REFLECTION_BUDGET};
pub use policy::{
    addressee_of, agent_rng, decide, derive_motive, is_survival, obligation_against, Candidate,
    Decision, Dilemma, Motive, DILEMMA_MARGIN, DILEMMA_RUNNERUP_MASS, GRUDGE_PULL,
    OBLIGATION_GRUDGE, POLICY_TEMPERATURE, PROMISE_OVERDUE_TURNS, SATIETY_MEASURES,
    SURVIVAL_HUNGER, SURVIVAL_THIRST, SURVIVAL_WARMTH,
};
pub use profession::{
    available_orders, maker_quality, profession_for, quality, stocked_order_places,
    yield_multiplier, Profession, WorkOrder, PROFESSIONS,
};
pub use rng::Rng;
pub use speaker::{
    speak, Line, LEDGER_WINDOW, LIE_BASE_RATE, LIE_GRUDGE_MULT, LIE_HOPE, LIE_HOPE_MULT,
    LIE_HUNGER_MULT, LIE_PROMISE_MULT, LIE_RATE_CAP, LIE_THREAT_MULT, WORD_BUDGET,
};
pub use town::{
    Census, Resident, ResidentRange, Town, Ward, WardBuilding, WardBuildingKind, WardSummary,
};
pub use turn::{
    derived_intensity, register_label_for_mood, step, AgentTurn, BirthRecord, TurnRecord,
    TurnSummary, REGISTERS as FEED_REGISTERS, RUMOR_THRESHOLD, THREAT_MORALE_THRESHOLD,
};
pub use world::{
    mix_personas, Agent, Ailment, Event, EventKind, Kinship, Mood, Place, PlaceState, Promise,
    RelationDetail, Role, Season, Skills, TimeOfDay, WeatherKind, World, ADJACENCY, BIRTH_COST,
    BIRTH_MIN_AGE, BIRTH_TRUST, CHILD_FOOD, NEUTRAL_CREDIBILITY, NEUTRAL_TRUST, PLACES,
    POPULATION_CAP,
};

#[cfg(test)]
mod tests;
