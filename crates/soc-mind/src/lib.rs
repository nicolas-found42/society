pub mod affect;
pub mod cpc;
pub mod interoception;
pub mod mind;
pub mod motor;
pub mod senses;

pub use cpc::{
    ACOUSTIC_DIM, CpcCodec, CpcPrototype, GLYPH_DIM, LATENT_DIM, MAX_CPC_PROTOTYPES,
    PeerFamiliarity, PeerTrace, cpc_mutual_intelligibility, formant_phonetic_label,
};
pub use interoception::{INTERO_DIM, Interoception};
pub use mind::{AgentMind, FastHabitNet, HABIT_INPUT_DIM, LatentWorldModel, SURPRISE_TRACE_LEN};
pub use motor::{
    HandSide, HandsMode, IngestMode, MOTOR_PRIMITIVE_COUNT, MatterEndpoint, MotorAction,
    MotorHabit, MotorPrimitive, PolicyLayer,
};
pub use senses::{Bearing, ObsVec, PerceivedChannel, PerceptualField, SenseProfile};
