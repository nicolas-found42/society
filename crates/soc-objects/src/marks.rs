use serde::{Deserialize, Serialize};
use soc_core::{AgentId, CanonicalHasher};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MarkKind {
    /// Physical groove/impression (stylus on clay, notch on wood/bone).
    Incised,
    /// Surface pigment/ink deposit on sheet.
    Pigment,
    /// Magnetic or solid-state recorded pattern.
    MagneticOrSolidState,
}

/// A physical record carried on an object (PRD 5.4 / M4).
/// Stores raw rule/glyph payload without any English labels or material IDs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhysicalMark {
    pub kind: MarkKind,
    pub author_id: AgentId,
    pub created_tick: u64,
    pub durability: f32,
    /// Compact rule fingerprint & parameters (no material IDs, INV-05 compliant).
    pub payload: Vec<u8>,
}

impl PhysicalMark {
    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u8(self.kind as u8);
        hasher.write_u64(self.author_id.raw());
        hasher.write_u64(self.created_tick);
        hasher.write_f32(self.durability);
        hasher.write_bytes(&self.payload);
    }
}
