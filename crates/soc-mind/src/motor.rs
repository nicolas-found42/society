//! The 10 Irreducible Embodied `MotorPrimitive`s (Issue #52 Phase 4, US #27 & Decision §6).
//!
//! Replaces ALL 34+ legacy macro verbs (`ActionOp::Forage..TeachNearby`, `BundledSkill`, `Goal`,
//! `OutcomeVec`). Every physical, biological, craft, construction, hydraulic, electrical, acoustic,
//! and inscription phenomenon in Society is driven strictly through these 10 embodied outputs.

use serde::{Deserialize, Serialize};
use soc_core::{CanonicalHasher, SkinZone};

/// Left or right manipulator hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum HandSide {
    Left = 0,
    Right = 1,
}

/// One-hand or bimanual continuous force application mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum HandsMode {
    Left = 0,
    Right = 1,
    Both = 2,
}

/// Physical endpoint for `TransferMatter` (pouring, placing, gathering, dropping, handing).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum MatterEndpoint {
    GroundPatch = 0,
    LeftHand = 1,
    RightHand = 2,
    NearbyCavity = 3,
    PlantHarvest = 4,
    SurfaceWater = 5,
    NearbyPeer = 6,
}

/// Oral/respiratory embodied action for `IngestExhale`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum IngestMode {
    /// Bite and chew soft matter at mouth into `Gut`.
    BiteChew = 0,
    /// Sip liquid from surface water or held vessel into `Gut`.
    SipLiquid = 1,
    /// Spit noxious/bitter bolus and release.
    SpitBolus = 2,
    /// Blow forced airflow onto attended focal point (fanning embers or cooling).
    ExhaleAir = 3,
}

/// Which timescale layer emitted the motor command (observer telemetry only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[repr(u8)]
pub enum PolicyLayer {
    /// Sub-microsecond quantized `int8 × int8 -> int32` reflex & compiled habit layer.
    #[default]
    FastHabit = 0,
    /// Event-driven Active-Inference latent world-model EFE planner.
    ActiveInference = 1,
    /// Co-attended acoustic / visual CPC social signaling turn.
    CpcSocial = 2,
}

/// Total number of irreducible motor primitive families (fixed = 10).
pub const MOTOR_PRIMITIVE_COUNT: usize = 10;

/// The 10 irreducible embodied motor primitives (Issue #52 §6).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum MotorPrimitive {
    /// 1. Bipedal/crawl locomotion paying metabolic work into ground/air heat.
    Locomote { dir_rad: f32, speed_frac: f32 },
    /// 2. Direct visual/auditory/tactile attention cone, raising focal precision & observing marks.
    Orient { yaw_rad: f32, pitch_rad: f32, focus_dist_m: f32 },
    /// 3. Close (`grip_force_frac > 0.1`) or open (`<= 0.1`) manipulator on reachable part/plant/fauna.
    GraspRelease { hand: HandSide, target_slot: u8, grip_force_frac: f32 },
    /// 4. Deliver fast kinetic blow, throw, or shove via held assembly or bare limb.
    ApplyImpulse { hand: HandSide, dir_vec: [f32; 3], energy_frac: f32 },
    /// 5. Continuous push, bend, press, rub/abrade, drill/spin, or cord-tension binding.
    ApplySustainedForce {
        hands_mode: HandsMode,
        force_vec: [f32; 3],
        torque_nm: f32,
        oscillatory_hz: f32,
    },
    /// 6. Scoop, pour, drop, stack, mix, or hand loose matter/fluid between physical endpoints.
    TransferMatter {
        source: MatterEndpoint,
        dest: MatterEndpoint,
        rate_frac: f32,
    },
    /// 7. Wrap, drape, strap, or remove an assembly onto a [`SkinZone`].
    AttachDetachBody {
        zone: SkinZone,
        assembly_slot: u8,
        attach: bool,
    },
    /// 8. Bite/chew, sip liquid, spit bitter bolus, or blow forced airflow onto focal embers.
    IngestExhale { mode: IngestMode, rate_frac: f32 },
    /// 9. Excite a physical [`soc_world::AcousticPacket`] in local air (formant-coded speech/calls).
    EmitAcoustic {
        pitch_band: f32,
        formant_vec: [f32; 4],
        amplitude_frac: f32,
    },
    /// 10. Drag a held stylus across a solid surface to incise grooves or deposit mineral pigment.
    AlterSurface {
        hand: HandSide,
        stroke_vec: [f32; 2],
        pressure_frac: f32,
    },
}

impl Default for MotorPrimitive {
    fn default() -> Self {
        Self::Orient {
            yaw_rad: 0.0,
            pitch_rad: 0.0,
            focus_dist_m: 2.0,
        }
    }
}

impl MotorPrimitive {
    /// Stable family index `0..10` for quantized policy & latent transition indexing.
    #[inline]
    pub fn kind_index(&self) -> usize {
        match self {
            Self::Locomote { .. } => 0,
            Self::Orient { .. } => 1,
            Self::GraspRelease { .. } => 2,
            Self::ApplyImpulse { .. } => 3,
            Self::ApplySustainedForce { .. } => 4,
            Self::TransferMatter { .. } => 5,
            Self::AttachDetachBody { .. } => 6,
            Self::IngestExhale { .. } => 7,
            Self::EmitAcoustic { .. } => 8,
            Self::AlterSurface { .. } => 9,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Locomote { .. } => "Locomote",
            Self::Orient { .. } => "Orient",
            Self::GraspRelease { .. } => "GraspRelease",
            Self::ApplyImpulse { .. } => "ApplyImpulse",
            Self::ApplySustainedForce { .. } => "ApplySustainedForce",
            Self::TransferMatter { .. } => "TransferMatter",
            Self::AttachDetachBody { .. } => "AttachDetachBody",
            Self::IngestExhale { .. } => "IngestExhale",
            Self::EmitAcoustic { .. } => "EmitAcoustic",
            Self::AlterSurface { .. } => "AlterSurface",
        }
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        h.write_u8(self.kind_index() as u8);
        match *self {
            Self::Locomote { dir_rad, speed_frac } => {
                h.write_f32(dir_rad);
                h.write_f32(speed_frac);
            }
            Self::Orient {
                yaw_rad,
                pitch_rad,
                focus_dist_m,
            } => {
                h.write_f32(yaw_rad);
                h.write_f32(pitch_rad);
                h.write_f32(focus_dist_m);
            }
            Self::GraspRelease {
                hand,
                target_slot,
                grip_force_frac,
            } => {
                h.write_u8(hand as u8);
                h.write_u8(target_slot);
                h.write_f32(grip_force_frac);
            }
            Self::ApplyImpulse {
                hand,
                dir_vec,
                energy_frac,
            } => {
                h.write_u8(hand as u8);
                for v in dir_vec {
                    h.write_f32(v);
                }
                h.write_f32(energy_frac);
            }
            Self::ApplySustainedForce {
                hands_mode,
                force_vec,
                torque_nm,
                oscillatory_hz,
            } => {
                h.write_u8(hands_mode as u8);
                for v in force_vec {
                    h.write_f32(v);
                }
                h.write_f32(torque_nm);
                h.write_f32(oscillatory_hz);
            }
            Self::TransferMatter {
                source,
                dest,
                rate_frac,
            } => {
                h.write_u8(source as u8);
                h.write_u8(dest as u8);
                h.write_f32(rate_frac);
            }
            Self::AttachDetachBody {
                zone,
                assembly_slot,
                attach,
            } => {
                h.write_u8(zone as u8);
                h.write_u8(assembly_slot);
                h.write_u8(u8::from(attach));
            }
            Self::IngestExhale { mode, rate_frac } => {
                h.write_u8(mode as u8);
                h.write_f32(rate_frac);
            }
            Self::EmitAcoustic {
                pitch_band,
                formant_vec,
                amplitude_frac,
            } => {
                h.write_f32(pitch_band);
                for f in formant_vec {
                    h.write_f32(f);
                }
                h.write_f32(amplitude_frac);
            }
            Self::AlterSurface {
                hand,
                stroke_vec,
                pressure_frac,
            } => {
                h.write_u8(hand as u8);
                h.write_f32(stroke_vec[0]);
                h.write_f32(stroke_vec[1]);
                h.write_f32(pressure_frac);
            }
        }
    }
}

/// Complete resolved motor intention emitted by Stage 4 (`AgentMind`) for Stage 5 execution.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MotorAction {
    pub primitive: MotorPrimitive,
    /// Metabolic effort scaling `[0.25..2.0]`.
    pub effort: f32,
    pub layer: PolicyLayer,
    /// Predicted interoceptive free-energy delta (for Stage 5 surprise measurement).
    pub predicted_fe_delta: f32,
}

impl Default for MotorAction {
    fn default() -> Self {
        Self {
            primitive: MotorPrimitive::default(),
            effort: 1.0,
            layer: PolicyLayer::FastHabit,
            predicted_fe_delta: 0.0,
        }
    }
}

/// Compiled multi-step sensorimotor habit formed when a 2..4-step motor chain repeatedly reduces
/// homeostatic free energy (executes directly inside the fast habit layer!).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MotorHabit {
    pub trigger_context: u8,
    pub steps: [MotorPrimitive; 4],
    pub step_len: u8,
    pub reinforcements: u16,
    pub mean_fe_reduction: f32,
}

impl Default for MotorHabit {
    fn default() -> Self {
        Self {
            trigger_context: 0,
            steps: [MotorPrimitive::default(); 4],
            step_len: 0,
            reinforcements: 0,
            mean_fe_reduction: 0.0,
        }
    }
}

impl MotorHabit {
    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        h.write_u8(self.trigger_context);
        h.write_u8(self.step_len);
        for step in self.steps.iter().take(usize::from(self.step_len)) {
            step.hash_into(h);
        }
        h.write_u16(self.reinforcements);
        h.write_f32(self.mean_fe_reduction);
    }
}
