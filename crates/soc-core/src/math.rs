use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

/// Canonical planetary/world position in SI meters (f64) plus discrete vertical layer.
/// Layers: -2 deep rock/ore, -1 subsoil/water table, 0 ground surface, +1 interior/air, +2 canopy/roof.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WorldPos {
    pub x_m: f64,
    pub y_m: f64,
    pub layer: i8,
}

impl WorldPos {
    #[inline]
    pub const fn new(x_m: f64, y_m: f64, layer: i8) -> Self {
        Self { x_m, y_m, layer }
    }

    #[inline]
    pub fn distance_2d_m(self, other: Self) -> f64 {
        let dx = self.x_m - other.x_m;
        let dy = self.y_m - other.y_m;
        (dx * dx + dy * dy).sqrt()
    }

    #[inline]
    pub fn is_valid(self) -> bool {
        self.x_m.is_finite() && self.y_m.is_finite() && (-2..=2).contains(&self.layer)
    }
}

impl Default for WorldPos {
    fn default() -> Self {
        Self::new(0.0, 0.0, 0)
    }
}

/// Canonical total ordering for f32 (INV-04 / test_spec.md).
#[inline]
pub fn cmp_f32(a: f32, b: f32) -> Ordering {
    a.total_cmp(&b)
}

/// Canonical total ordering for f64 (INV-04 / test_spec.md).
#[inline]
pub fn cmp_f64(a: f64, b: f64) -> Ordering {
    a.total_cmp(&b)
}

#[inline]
pub fn is_valid_f32(v: f32) -> bool {
    v.is_finite()
}

#[inline]
pub fn is_valid_f64(v: f64) -> bool {
    v.is_finite()
}

/// Canonical little-endian BLAKE3 state hasher for bit-identical checkpoints (INV-04).
/// Buffers small scalar writes into 1024-byte blocks before feeding `blake3::Hasher`, producing
/// bit-for-bit identical digests while eliminating per-field `ChunkState::update` call overhead.
pub struct CanonicalHasher {
    inner: blake3::Hasher,
    buf: [u8; 1024],
    pos: usize,
}

impl CanonicalHasher {
    pub fn new() -> Self {
        Self {
            inner: blake3::Hasher::new(),
            buf: [0u8; 1024],
            pos: 0,
        }
    }

    #[inline(always)]
    fn push_slice(&mut self, bytes: &[u8]) {
        let len = bytes.len();
        if self.pos + len <= self.buf.len() {
            self.buf[self.pos..self.pos + len].copy_from_slice(bytes);
            self.pos += len;
        } else {
            self.flush();
            if len <= self.buf.len() {
                self.buf[..len].copy_from_slice(bytes);
                self.pos = len;
            } else {
                self.inner.update(bytes);
            }
        }
    }

    #[inline(never)]
    fn flush(&mut self) {
        if self.pos > 0 {
            self.inner.update(&self.buf[..self.pos]);
            self.pos = 0;
        }
    }

    #[inline]
    pub fn write_u8(&mut self, v: u8) {
        if self.pos >= self.buf.len() {
            self.flush();
        }
        self.buf[self.pos] = v;
        self.pos += 1;
    }

    #[inline]
    pub fn write_i8(&mut self, v: i8) {
        self.write_u8(v as u8);
    }

    #[inline]
    pub fn write_u16(&mut self, v: u16) {
        self.push_slice(&v.to_le_bytes());
    }

    #[inline]
    pub fn write_u32(&mut self, v: u32) {
        self.push_slice(&v.to_le_bytes());
    }

    #[inline]
    pub fn write_u64(&mut self, v: u64) {
        self.push_slice(&v.to_le_bytes());
    }

    #[inline]
    pub fn write_f32(&mut self, v: f32) {
        // Canonicalize -0.0 to +0.0 so signed zero never causes spurious hash divergence.
        let bits = if v == 0.0 { 0u32 } else { v.to_bits() };
        self.push_slice(&bits.to_le_bytes());
    }

    #[inline]
    pub fn write_f64(&mut self, v: f64) {
        let bits = if v == 0.0 { 0u64 } else { v.to_bits() };
        self.push_slice(&bits.to_le_bytes());
    }

    #[inline]
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        self.write_u64(bytes.len() as u64);
        self.push_slice(bytes);
    }

    pub fn finalize(mut self) -> [u8; 32] {
        self.flush();
        *self.inner.finalize().as_bytes()
    }
}

impl Default for CanonicalHasher {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_hasher_normalizes_negative_zero() {
        let mut h1 = CanonicalHasher::new();
        h1.write_f32(-0.0);
        h1.write_f64(-0.0);
        let mut h2 = CanonicalHasher::new();
        h2.write_f32(0.0);
        h2.write_f64(0.0);
        assert_eq!(h1.finalize(), h2.finalize());
    }

    #[test]
    fn total_ordering_handles_special_values() {
        let mut vals = [3.0f32, -1.0, 0.0, 1.5];
        vals.sort_by(|a, b| cmp_f32(*a, *b));
        assert_eq!(vals, [-1.0, 0.0, 1.5, 3.0]);
    }
}
