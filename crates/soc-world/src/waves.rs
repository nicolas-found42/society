//! Physical acoustic and electromagnetic wave propagation fields (Issue #52 Phase 2 & 4).
//!
//! - [`AcousticPacket`]: emitted by vocalization (`EmitAcoustic`) or sharp mechanical impacts;
//!   attenuated physically by inverse-square distance `1/(4πr²)`, wind advection, and solid enclosure
//!   wall shielding.
//! - [`EmWavePacket`]: radiated by oscillating conductive dipoles in the passive MNA solver;
//!   propagated via Friis free-space + terrain/shield attenuation against Johnson-Nyquist thermal noise.

use serde::{Deserialize, Serialize};
use soc_core::{AgentId, AssemblyId, CanonicalHasher, WorldPos};

/// One physical acoustic wave packet propagating in local air.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AcousticPacket {
    pub origin: WorldPos,
    /// Dominant fundamental pitch band `[0..1]`.
    pub pitch_band: f32,
    /// 4-band formant acoustic feature vector `[0..1]^4` (no English words or leaked structs!).
    pub formant: [f32; 4],
    /// Acoustic source power (W; human speech ≈ 1e-5..1e-2 W, loud shout ≈ 0.05 W).
    pub power_w: f32,
    /// Simulated timestamp (s) when emitted.
    pub emitted_s: f64,
    /// Optional emitting agent (used solely by the observer UI / self-suppression, never leaked to minds).
    pub source_agent: Option<AgentId>,
}

impl AcousticPacket {
    /// Acoustic intensity (`W/m^2`) received at `listener` given local wind `(wx, wy)` and intervening
    /// solid-enclosure attenuation `wall_shield_0_1` in `[0, 1]`.
    pub fn received_intensity_w_m2(
        &self,
        listener: WorldPos,
        wind_x_m_s: f32,
        wind_y_m_s: f32,
        wall_shield_0_1: f32,
    ) -> f32 {
        let dx = (listener.x_m - self.origin.x_m) as f32;
        let dy = (listener.y_m - self.origin.y_m) as f32;
        let r = (dx * dx + dy * dy).sqrt().max(0.5);
        // Inverse-square spreading + atmospheric absorption (~0.015 Np/m).
        let spread = 1.0 / (4.0 * std::f32::consts::PI * r * r);
        let air_atten = (-0.012 * r).exp();
        // Downwind sound carries further; upwind refracts upward.
        let wind_proj = (dx * wind_x_m_s + dy * wind_y_m_s) / r;
        let wind_factor = (1.0 + 0.04 * wind_proj).clamp(0.45, 1.55);
        // Solid walls attenuate sound transmission sharply (~-20 dB at full enclosure).
        let wall_factor = (1.0 - 0.90 * wall_shield_0_1.clamp(0.0, 1.0)).max(0.05);
        (self.power_w * spread * air_atten * wind_factor * wall_factor).max(0.0)
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        h.write_f64(self.origin.x_m);
        h.write_f64(self.origin.y_m);
        h.write_i8(self.origin.layer);
        h.write_f32(self.pitch_band);
        for v in self.formant {
            h.write_f32(v);
        }
        h.write_f32(self.power_w);
        h.write_f64(self.emitted_s);
        h.write_u64(self.source_agent.map_or(0, AgentId::raw));
    }
}

/// One physical electromagnetic wave packet radiated by a resonant conductive dipole.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EmWavePacket {
    pub origin: WorldPos,
    pub freq_hz: f64,
    pub tx_power_w: f32,
    pub dipole_length_m: f32,
    pub modulation_bits: u32,
    pub emitted_s: f64,
    pub source_assembly: AssemblyId,
}

impl EmWavePacket {
    /// Friis free-space received power (W) and linear SNR against Johnson-Nyquist thermal noise
    /// at a receiving conductive dipole of length `rx_dipole_m`.
    pub fn received_power_and_snr(
        &self,
        rx_pos: WorldPos,
        rx_dipole_m: f32,
        ambient_temp_k: f64,
        terrain_shield_db: f64,
    ) -> (f64, f64) {
        if rx_dipole_m < 0.02 || self.tx_power_w <= 0.0 || self.freq_hz <= 0.0 {
            return (0.0, 0.0);
        }
        let r = self.origin.distance_2d_m(rx_pos).max(1.0);
        let lambda = 299_792_458.0 / self.freq_hz;
        let l_opt = 0.5 * lambda;
        let ratio = (f64::from(rx_dipole_m) / l_opt).clamp(0.01, 100.0);
        let tuning = 1.0 / (1.0 + 4.0 * (ratio - 1.0 / ratio).powi(2));
        let path = (lambda / (4.0 * std::f64::consts::PI * r)).powi(2);
        let atten = 10.0f64.powf(-terrain_shield_db.max(0.0) / 10.0);
        let p_rx = f64::from(self.tx_power_w) * 1.64 * 1.64 * tuning * path * atten;
        let noise_w = (1.380_649e-23 * ambient_temp_k.max(200.0) * 10_000.0).max(1e-20);
        (p_rx, p_rx / noise_w)
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        h.write_f64(self.origin.x_m);
        h.write_f64(self.origin.y_m);
        h.write_i8(self.origin.layer);
        h.write_f64(self.freq_hz);
        h.write_f32(self.tx_power_w);
        h.write_f32(self.dipole_length_m);
        h.write_u32(self.modulation_bits);
        h.write_f64(self.emitted_s);
        h.write_u64(self.source_assembly.raw());
    }
}

/// Active wave packets propagating across a [`crate::FineRegion`].
/// Zero-cost when empty; pruned deterministically by age each step.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct WaveField {
    pub acoustic: Vec<AcousticPacket>,
    pub em: Vec<EmWavePacket>,
}

impl WaveField {
    pub const MAX_PACKETS: usize = 256;

    pub fn emit_acoustic(&mut self, pkt: AcousticPacket) {
        if self.acoustic.len() >= Self::MAX_PACKETS {
            self.acoustic.remove(0);
        }
        self.acoustic.push(pkt);
    }

    pub fn emit_em(&mut self, pkt: EmWavePacket) {
        if self.em.len() >= Self::MAX_PACKETS {
            self.em.remove(0);
        }
        self.em.push(pkt);
    }

    /// Expire wave packets older than `max_age_s` relative to `now_s`.
    pub fn prune(&mut self, now_s: f64, max_age_s: f64) {
        let cutoff = now_s - max_age_s.max(1.0);
        self.acoustic.retain(|p| p.emitted_s >= cutoff);
        self.em.retain(|p| p.emitted_s >= cutoff);
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        h.write_u32(self.acoustic.len() as u32);
        for a in &self.acoustic {
            a.hash_into(h);
        }
        h.write_u32(self.em.len() as u32);
        for e in &self.em {
            e.hash_into(h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acoustic_and_em_waves_attenuate_with_distance_and_shielding() {
        let voice = AcousticPacket {
            origin: WorldPos::new(0.0, 0.0, 0),
            pitch_band: 0.45,
            formant: [0.3, 0.7, 0.2, 0.5],
            power_w: 0.005,
            emitted_s: 10.0,
            source_agent: None,
        };
        let near = voice.received_intensity_w_m2(WorldPos::new(5.0, 0.0, 0), 0.0, 0.0, 0.0);
        let far = voice.received_intensity_w_m2(WorldPos::new(30.0, 0.0, 0), 0.0, 0.0, 0.0);
        let walled = voice.received_intensity_w_m2(WorldPos::new(5.0, 0.0, 0), 0.0, 0.0, 0.9);
        assert!(near > far * 10.0);
        assert!(near > walled * 4.0);

        let radio = EmWavePacket {
            origin: WorldPos::new(0.0, 0.0, 0),
            freq_hz: 100.0e6, // lambda = 3.0 m -> half-wave = 1.5 m
            tx_power_w: 0.25,
            dipole_length_m: 1.5,
            modulation_bits: 0xA5,
            emitted_s: 10.0,
            source_assembly: AssemblyId(1),
        };
        let (p_tuned, snr_tuned) = radio.received_power_and_snr(WorldPos::new(200.0, 0.0, 0), 1.5, 293.0, 0.0);
        let (p_detuned, _) = radio.received_power_and_snr(WorldPos::new(200.0, 0.0, 0), 0.2, 293.0, 0.0);
        assert!(p_tuned > p_detuned * 10.0);
        assert!(snr_tuned > 1000.0);
    }
}
