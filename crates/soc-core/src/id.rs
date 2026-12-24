use serde::{Deserialize, Serialize};

macro_rules! define_id {
    ($name:ident) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
        pub struct $name(pub u64);

        impl $name {
            #[inline]
            pub const fn new(raw: u64) -> Self {
                Self(raw)
            }

            #[inline]
            pub const fn raw(self) -> u64 {
                self.0
            }
        }
    };
}

define_id!(AgentId);
define_id!(PartId);
define_id!(AssemblyId);
define_id!(PatchId);
define_id!(SettlementId);

/// The 5 physical body surface zones capable of carrying attached wearable assemblies
/// (`AttachDetachBody`, US #26). Held items never contribute to `SkinZone` insulation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
#[repr(u8)]
pub enum SkinZone {
    Head = 0,
    #[default]
    Torso = 1,
    Arms = 2,
    Legs = 3,
    Feet = 4,
}

impl SkinZone {
    pub const ALL: [Self; 5] = [Self::Head, Self::Torso, Self::Arms, Self::Legs, Self::Feet];

    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    #[inline]
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Head),
            1 => Some(Self::Torso),
            2 => Some(Self::Arms),
            3 => Some(Self::Legs),
            4 => Some(Self::Feet),
            _ => None,
        }
    }

    /// Approximate Lund-Browder / rule-of-nines fraction of adult body surface area (sums to 1.0).
    #[inline]
    pub const fn area_fraction(self) -> f32 {
        match self {
            Self::Head => 0.09,
            Self::Torso => 0.36,
            Self::Arms => 0.18,
            Self::Legs => 0.30,
            Self::Feet => 0.07,
        }
    }

    #[inline]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Head => "Head",
            Self::Torso => "Torso",
            Self::Arms => "Arms",
            Self::Legs => "Legs",
            Self::Feet => "Feet",
        }
    }
}
