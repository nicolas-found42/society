use serde::{Deserialize, Serialize};

/// Deterministic SplitMix64 PRNG (PRD section 6.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    #[inline]
    pub const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    #[inline]
    pub const fn state(self) -> u64 {
        self.state
    }

    #[inline]
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform f64 in [0.0, 1.0).
    #[inline]
    pub fn next_f64(&mut self) -> f64 {
        let bits = self.next_u64() >> 11;
        (bits as f64) * (1.0 / ((1u64 << 53) as f64))
    }

    /// Uniform f32 in [0.0, 1.0).
    #[inline]
    pub fn next_f32(&mut self) -> f32 {
        let bits = (self.next_u64() >> 40) as u32;
        (bits as f32) * (1.0 / ((1u32 << 24) as f32))
    }

    /// Uniform f32 in [min, max).
    #[inline]
    pub fn range_f32(&mut self, min: f32, max: f32) -> f32 {
        min + (max - min) * self.next_f32()
    }

    /// Uniform f64 in [min, max).
    #[inline]
    pub fn range_f64(&mut self, min: f64, max: f64) -> f64 {
        min + (max - min) * self.next_f64()
    }

    /// Uniform usize in [0, upper).
    #[inline]
    pub fn next_usize(&mut self, upper: usize) -> usize {
        if upper <= 1 {
            return 0;
        }
        (self.next_u64() as usize) % upper
    }

    /// Approximate standard normal sample via Irwin-Hall (sum of 12 uniforms - 6).
    /// Completely deterministic with no transcendentals.
    #[inline]
    pub fn next_normal_f32(&mut self) -> f32 {
        let mut sum = 0.0f32;
        for _ in 0..12 {
            sum += self.next_f32();
        }
        sum - 6.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u64)]
pub enum StreamDomain {
    WorldGen = 0x01,
    Weather = 0x02,
    Wildlife = 0x03,
    Plants = 0x04,
    Germs = 0x05,
    Agent = 0x06,
    Reactions = 0x07,
    Fuzzer = 0x08,
}

/// Isolated stream generator derived from one 64-bit master world seed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeedStreams {
    master_seed: u64,
}

impl SeedStreams {
    pub const fn new(master_seed: u64) -> Self {
        Self { master_seed }
    }

    pub const fn master_seed(self) -> u64 {
        self.master_seed
    }

    /// Derive a completely independent SplitMix64 stream for a domain + sub-key (e.g. agent ID).
    pub fn stream(&self, domain: StreamDomain, sub_key: u64) -> SplitMix64 {
        let mut mixer = SplitMix64::new(
            self.master_seed
                ^ ((domain as u64).wrapping_mul(0xD6E8_FEB8_6659_FD93))
                ^ sub_key.wrapping_mul(0xA076_1D64_78BD_642F),
        );
        let derived = mixer.next_u64();
        SplitMix64::new(derived)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streams_are_isolated_and_deterministic() {
        let streams = SeedStreams::new(42);
        let mut weather_a = streams.stream(StreamDomain::Weather, 0);
        let mut weather_b = streams.stream(StreamDomain::Weather, 0);
        let mut agent_1 = streams.stream(StreamDomain::Agent, 1);
        let mut agent_2 = streams.stream(StreamDomain::Agent, 2);

        for _ in 0..100 {
            let wa = weather_a.next_u64();
            let wb = weather_b.next_u64();
            assert_eq!(wa, wb);
            let a1 = agent_1.next_u64();
            let a2 = agent_2.next_u64();
            assert_ne!(a1, a2);
            assert_ne!(wa, a1);
        }
    }

    #[test]
    fn uniforms_stay_in_unit_interval() {
        let mut rng = SplitMix64::new(999);
        for _ in 0..10_000 {
            let v32 = rng.next_f32();
            let v64 = rng.next_f64();
            assert!((0.0..1.0).contains(&v32));
            assert!((0.0..1.0).contains(&v64));
        }
    }
}
