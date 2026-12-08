//! Decentralized Collective Predictive Coding (CPC) for Emergent Vocal & Surface-Mark Grounding
//! (Issue #52 Phase 4, US #29 & #30, Decision §6).
//!
//! **ZERO struct copying, ZERO English vocabulary, ZERO hardcoded affordance arrays!**
//! - Each agent owns private linear-tanh encoder/decoder weights mapping an 8-D latent world-model
//!   state `z` to/from:
//!   1. A 5-D continuous acoustic formant vector `[pitch_band, f0, f1, f2, f3]` transmitted strictly
//!      as a physical [`soc_world::AcousticPacket`] through air.
//!   2. An 8-D visual spatial feature vector extracted directly from a `16×16` [`soc_objects::SurfaceMarkGrid`].
//! - During co-attended physical events, listeners run local predictive-coding gradient updates on
//!   their OWN weights to predict their own perceived latent state `z` from heard acoustic waves /
//!   seen glyph bitmaps and to align their own vocal/stroke encoder with heard signals.
//! - Mutual intelligibility emerges organically within interacting bands and diverges across
//!   isolated bands without ever inspecting another agent's internal data!

use serde::{Deserialize, Serialize};
use smallvec::SmallVec;
use soc_core::{AgentId, CanonicalHasher, SplitMix64};

pub const LATENT_DIM: usize = 8;
pub const ACOUSTIC_DIM: usize = 5;
pub const GLYPH_DIM: usize = 8;
pub const MAX_CPC_PROTOTYPES: usize = 24;
pub const MAX_PEER_TRACES: usize = 16;

/// One emergent acoustic/glyph cluster tracked inside an agent's private CPC codebook.
/// Renders as an observer-only IPA-like phonetic syllable string derived strictly from continuous
/// `[pitch_band, formant_vec]` coordinates (never stored as English!).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CpcPrototype {
    pub formant: [f32; ACOUSTIC_DIM],
    pub latent_z: [f32; LATENT_DIM],
    pub glyph_stroke: [f32; 2],
    pub usage: u32,
    /// Running predictive-coding accuracy `[0..1]` when hearing/decoding this cluster.
    pub alignment_0_1: f32,
}

impl CpcPrototype {
    /// Deterministic observer-only IPA-like phonetic spelling derived purely from continuous
    /// `[pitch_band, f0, f1, f2, f3]` acoustic coordinates (for Tier-3 speech rings & Person UI).
    pub fn phonetic_label(&self) -> String {
        const ONSETS: [&str; 12] = ["k", "t", "p", "m", "n", "l", "r", "s", "ʃ", "v", "h", "ŋ"];
        const VOWELS: [&str; 8] = ["a", "e", "i", "o", "u", "ə", "ɑ", "ɔ"];
        let idx = |v: f32, n: usize| -> usize {
            (((v.clamp(-1.0, 1.0) * 0.5 + 0.5) * (n as f32 - 0.001)).floor().max(0.0) as usize).min(n - 1)
        };
        let c1 = ONSETS[idx(self.formant[1], ONSETS.len())];
        let v1 = VOWELS[idx(self.formant[2], VOWELS.len())];
        let c2 = ONSETS[idx(self.formant[3], ONSETS.len())];
        let v2 = VOWELS[idx(self.formant[4], VOWELS.len())];
        let tone = if self.formant[0] > 0.35 {
            "́"
        } else if self.formant[0] < -0.35 {
            "̀"
        } else {
            ""
        };
        format!("{c1}{v1}{tone}-{c2}{v2}")
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        for v in self.formant {
            h.write_f32(v);
        }
        for v in self.latent_z {
            h.write_f32(v);
        }
        h.write_f32(self.glyph_stroke[0]);
        h.write_f32(self.glyph_stroke[1]);
        h.write_u32(self.usage);
        h.write_f32(self.alignment_0_1);
    }
}

/// Deterministic IPA-like phonetic rendering for any transient physical acoustic formant vector.
pub fn formant_phonetic_label(pitch_band: f32, formant_vec: [f32; 4]) -> String {
    CpcPrototype {
        formant: [pitch_band, formant_vec[0], formant_vec[1], formant_vec[2], formant_vec[3]],
        latent_z: [0.0; LATENT_DIM],
        glyph_stroke: [0.0; 2],
        usage: 0,
        alignment_0_1: 0.0,
    }
    .phonetic_label()
}

/// Private per-agent Decentralized Collective Predictive Coding encoder-decoder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CpcCodec {
    /// Maps latent state `z ∈ R^8` -> continuous acoustic `[pitch, f0..f3] ∈ [-1, 1]^5`.
    pub acoustic_encoder: [[f32; LATENT_DIM]; ACOUSTIC_DIM],
    /// Maps heard continuous acoustic `[pitch, f0..f3]` -> predicted latent `z_hat ∈ R^8`.
    pub acoustic_decoder: [[f32; ACOUSTIC_DIM]; LATENT_DIM],
    /// Maps latent state `z ∈ R^8` -> 2D surface stroke vector `[dx, dy]`.
    pub glyph_stroke_encoder: [[f32; LATENT_DIM]; 2],
    /// Maps raw 8-D `SurfaceMarkGrid` visual features -> predicted latent `z_hat ∈ R^8`.
    pub glyph_decoder: [[f32; GLYPH_DIM]; LATENT_DIM],
    /// Emergent acoustic/glyph clusters encountered during joint physical attention.
    pub prototypes: SmallVec<[CpcPrototype; MAX_CPC_PROTOTYPES]>,
    pub joint_acoustic_updates: u32,
    pub joint_glyph_updates: u32,
}

impl Default for CpcCodec {
    fn default() -> Self {
        let mut rng = SplitMix64::new(0x50C1_E771_C9C0_0001);
        Self::new_random(&mut rng)
    }
}

impl CpcCodec {
    /// Initialize a fresh infant/founder private codec with small random orthogonal-ish weights
    /// (strangers start with near-zero mutual intelligibility until they interact physically!).
    pub fn new_random(rng: &mut SplitMix64) -> Self {
        let mut acoustic_encoder = [[0.0f32; LATENT_DIM]; ACOUSTIC_DIM];
        let mut acoustic_decoder = [[0.0f32; ACOUSTIC_DIM]; LATENT_DIM];
        let mut glyph_stroke_encoder = [[0.0f32; LATENT_DIM]; 2];
        let mut glyph_decoder = [[0.0f32; GLYPH_DIM]; LATENT_DIM];

        for row in &mut acoustic_encoder {
            for w in row.iter_mut() {
                *w = rng.next_normal_f32() * 0.45;
            }
        }
        for row in &mut acoustic_decoder {
            for w in row.iter_mut() {
                *w = rng.next_normal_f32() * 0.45;
            }
        }
        for row in &mut glyph_stroke_encoder {
            for w in row.iter_mut() {
                *w = rng.next_normal_f32() * 0.45;
            }
        }
        for row in &mut glyph_decoder {
            for w in row.iter_mut() {
                *w = rng.next_normal_f32() * 0.45;
            }
        }

        Self {
            acoustic_encoder,
            acoustic_decoder,
            glyph_stroke_encoder,
            glyph_decoder,
            prototypes: SmallVec::new(),
            joint_acoustic_updates: 0,
            joint_glyph_updates: 0,
        }
    }

    /// Encode private latent state `z` into a continuous acoustic `[pitch_band, f0..f3]`.
    pub fn encode_acoustic(&self, z: &[f32; LATENT_DIM]) -> [f32; ACOUSTIC_DIM] {
        let mut out = [0.0f32; ACOUSTIC_DIM];
        for (j, slot) in out.iter_mut().enumerate() {
            let mut acc = 0.0f32;
            for (i, &zi) in z.iter().enumerate() {
                acc += self.acoustic_encoder[j][i] * zi;
            }
            *slot = acc.tanh();
        }
        out
    }

    /// Decode a received physical acoustic formant vector `[pitch, f0..f3]` into predicted latent `z_hat`.
    pub fn decode_acoustic(&self, u: &[f32; ACOUSTIC_DIM]) -> [f32; LATENT_DIM] {
        let mut out = [0.0f32; LATENT_DIM];
        for (i, slot) in out.iter_mut().enumerate() {
            let mut acc = 0.0f32;
            for (j, &uj) in u.iter().enumerate() {
                acc += self.acoustic_decoder[i][j] * uj;
            }
            *slot = acc.tanh();
        }
        out
    }

    /// Encode private latent state `z` into a 2D surface stroke vector `[dx, dy]` for `AlterSurface`.
    pub fn encode_glyph_stroke(&self, z: &[f32; LATENT_DIM]) -> [f32; 2] {
        let mut out = [0.0f32; 2];
        for (j, slot) in out.iter_mut().enumerate() {
            let mut acc = 0.0f32;
            for (i, &zi) in z.iter().enumerate() {
                acc += self.glyph_stroke_encoder[j][i] * zi;
            }
            *slot = acc.tanh();
        }
        if out[0].abs() + out[1].abs() < 0.2 {
            out[0] = 0.65;
            out[1] = 0.35;
        }
        out
    }

    /// Decode raw 8-D visual features from a `16×16` `SurfaceMarkGrid` into predicted latent `z_hat`.
    pub fn decode_glyph(&self, features: &[f32; GLYPH_DIM]) -> [f32; LATENT_DIM] {
        let mut out = [0.0f32; LATENT_DIM];
        for (i, slot) in out.iter_mut().enumerate() {
            let mut acc = 0.0f32;
            for (j, &fj) in features.iter().enumerate() {
                acc += self.glyph_decoder[i][j] * fj;
            }
            *slot = acc.tanh();
        }
        out
    }

    /// Decentralized CPC local contrastive update when hearing physical `u_heard` while co-attending
    /// to perceived latent state `z_joint`. Returns `(decoded_z, alignment_0_1)`.
    /// ZERO reading or copying of the speaker's weights or structs!
    pub fn observe_joint_acoustic(
        &mut self,
        u_heard: [f32; ACOUSTIC_DIM],
        z_joint: [f32; LATENT_DIM],
        lr_scale: f32,
    ) -> ([f32; LATENT_DIM], f32) {
        let z_hat = self.decode_acoustic(&u_heard);
        let sim = cosine_sim_8(&z_hat, &z_joint).clamp(0.0, 1.0);
        // 1. Normalized-LMS Decoder predictive-coding step: minimize ||z_joint - decode(u_heard)||^2
        let u_norm2 = u_heard.iter().map(|v| v * v).sum::<f32>().max(0.15);
        let z_norm2 = z_joint.iter().map(|v| v * v).sum::<f32>().max(0.15);
        let step_dec = (0.55 * lr_scale).clamp(0.05, 0.75) / u_norm2;
        let step_enc = (0.30 * lr_scale).clamp(0.04, 0.45) / z_norm2;

        for (i, dec_row) in self.acoustic_decoder.iter_mut().enumerate() {
            let err = z_joint[i] - z_hat[i];
            let dtanh = (1.0 - z_hat[i] * z_hat[i]).max(0.25);
            for (w, &uh) in dec_row.iter_mut().zip(&u_heard) {
                *w = (*w + step_dec * err * dtanh * uh).clamp(-4.0, 4.0);
            }
        }
        // 2. Contrastive Predictive Coding (CPC) positive + negative encoder alignment:
        //    pull encode(z_joint) toward heard signal u_heard, while pushing distinct stored
        //    prototypes' latent states AWAY from u_heard to prevent formant collapse!
        let u_self = self.encode_acoustic(&z_joint);
        for (j, enc_row) in self.acoustic_encoder.iter_mut().enumerate() {
            let err_u = u_heard[j] - u_self[j];
            let dtanh = (1.0 - u_self[j] * u_self[j]).max(0.25);
            for (w, &zj) in enc_row.iter_mut().zip(&z_joint) {
                *w = (*w + step_enc * err_u * dtanh * zj).clamp(-3.5, 3.5);
            }
        }
        // Negative contrastive push against any distinct referent prototype that collides acoustically.
        let mut neg_z: Option<[f32; LATENT_DIM]> = None;
        let mut worst_sim = 0.25f32;
        for p in &self.prototypes {
            if cosine_sim_8(&p.latent_z, &z_joint) < 0.35 {
                let u_dot: f32 = p.formant.iter().zip(&u_heard).map(|(a, b)| a * b).sum();
                if u_dot > worst_sim {
                    worst_sim = u_dot;
                    neg_z = Some(p.latent_z);
                }
            }
        }
        if let Some(zn) = neg_z {
            let zn_norm2 = zn.iter().map(|v| v * v).sum::<f32>().max(0.15);
            let neg_step = (0.18 * lr_scale).clamp(0.02, 0.30) / zn_norm2;
            for (enc_row, &uh) in self.acoustic_encoder.iter_mut().zip(&u_heard) {
                for (w, &zni) in enc_row.iter_mut().zip(&zn) {
                    *w = (*w - neg_step * uh * zni).clamp(-3.5, 3.5);
                }
            }
        }
        // Preserve vocal formant contrast (prevent zero-collapse across symmetric exchanges).
        for row in &mut self.acoustic_encoder {
            let n = row.iter().map(|v| v * v).sum::<f32>().sqrt();
            if n > 1e-4 && n < 1.15 {
                let s = 1.15 / n;
                for w in row.iter_mut() {
                    *w = (*w * s).clamp(-3.5, 3.5);
                }
            }
        }
        self.joint_acoustic_updates = self.joint_acoustic_updates.saturating_add(1);
        self.record_prototype(u_heard, z_joint, sim);
        (z_hat, sim)
    }

    /// Decentralized CPC local visual-glyph update when observing a `16×16` `SurfaceMarkGrid`'s raw
    /// 8-D visual features alongside co-attended latent state `z_joint`. Returns `(decoded_z, confidence)`.
    pub fn observe_surface_glyph(
        &mut self,
        features: [f32; GLYPH_DIM],
        z_joint: [f32; LATENT_DIM],
        lr_scale: f32,
    ) -> ([f32; LATENT_DIM], f32) {
        let z_hat = self.decode_glyph(&features);
        let sim = cosine_sim_8(&z_hat, &z_joint).clamp(0.0, 1.0);
        let lr = (0.20 * lr_scale).clamp(0.02, 0.40);
        for (i, g_row) in self.glyph_decoder.iter_mut().enumerate() {
            let err = z_joint[i] - z_hat[i];
            let dtanh = (1.0 - z_hat[i] * z_hat[i]).max(0.15);
            for (w, &feat) in g_row.iter_mut().zip(&features) {
                *w = (*w + lr * err * dtanh * feat).clamp(-3.5, 3.5);
            }
        }
        self.joint_glyph_updates = self.joint_glyph_updates.saturating_add(1);
        (z_hat, sim)
    }

    /// Record or merge an emergent acoustic/glyph prototype into the agent's bounded private table.
    pub fn record_prototype(&mut self, formant: [f32; ACOUSTIC_DIM], latent_z: [f32; LATENT_DIM], alignment: f32) {
        let stroke = self.encode_glyph_stroke(&latent_z);
        // Merge with nearest existing prototype within acoustic Euclidean distance < 0.55.
        let mut nearest: Option<(usize, f32)> = None;
        for (i, p) in self.prototypes.iter().enumerate() {
            let d2: f32 = p.formant.iter().zip(&formant).map(|(a, b)| (a - b) * (a - b)).sum();
            if d2 < 0.30 && nearest.is_none_or(|(_, bd2)| d2 < bd2) {
                nearest = Some((i, d2));
            }
        }
        if let Some((i, _)) = nearest {
            let p = &mut self.prototypes[i];
            p.usage = p.usage.saturating_add(1);
            for (dst, &src) in p.formant.iter_mut().zip(&formant) {
                *dst = *dst * 0.85 + src * 0.15;
            }
            for (dst, &src) in p.latent_z.iter_mut().zip(&latent_z) {
                *dst = *dst * 0.85 + src * 0.15;
            }
            p.alignment_0_1 = (p.alignment_0_1 * 0.8 + alignment.max(0.25) * 0.2).clamp(0.0, 1.0);
            return;
        }
        let proto = CpcPrototype {
            formant,
            latent_z,
            glyph_stroke: stroke,
            usage: 1,
            alignment_0_1: alignment.clamp(0.15, 1.0),
        };
        if self.prototypes.len() < MAX_CPC_PROTOTYPES {
            self.prototypes.push(proto);
        } else if let Some((min_i, _)) = self.prototypes.iter().enumerate().min_by_key(|(_, p)| p.usage) {
            self.prototypes[min_i] = proto;
        }
    }

    pub fn shared_prototype_count(&self) -> usize {
        self.prototypes.iter().filter(|p| p.alignment_0_1 >= 0.45 && p.usage >= 2).count()
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        for row in &self.acoustic_encoder {
            for &v in row {
                h.write_f32(v);
            }
        }
        for row in &self.acoustic_decoder {
            for &v in row {
                h.write_f32(v);
            }
        }
        for row in &self.glyph_stroke_encoder {
            for &v in row {
                h.write_f32(v);
            }
        }
        for row in &self.glyph_decoder {
            for &v in row {
                h.write_f32(v);
            }
        }
        h.write_u32(self.prototypes.len() as u32);
        for p in &self.prototypes {
            p.hash_into(h);
        }
        h.write_u32(self.joint_acoustic_updates);
        h.write_u32(self.joint_glyph_updates);
    }
}

#[inline]
pub fn cosine_sim_8(a: &[f32; LATENT_DIM], b: &[f32; LATENT_DIM]) -> f32 {
    let mut dot = 0.0f32;
    let mut na = 0.0f32;
    let mut nb = 0.0f32;
    for i in 0..LATENT_DIM {
        dot += a[i] * b[i];
        na += a[i] * a[i];
        nb += b[i] * b[i];
    }
    let denom = (na * nb).sqrt();
    if denom <= 1e-6 { 0.0 } else { (dot / denom).clamp(-1.0, 1.0) }
}

/// Measure genuine Decentralized CPC mutual intelligibility `[0..1]` between two agents:
/// tests whether `listener.decode_acoustic(speaker.encode_acoustic(z))` recovers canonical
/// latent physical probes `z` (and symmetrically `speaker` decoding `listener`)!
pub fn cpc_mutual_intelligibility(a: &CpcCodec, b: &CpcCodec) -> f32 {
    if a.joint_acoustic_updates == 0 && b.joint_acoustic_updates == 0 {
        return 0.0;
    }
    // 4 canonical physical probes spanning sensory/homeostatic axes
    const PROBES: [[f32; LATENT_DIM]; 4] = [
        [0.8, 0.2, 0.0, 0.5, 0.0, 0.0, 0.0, 0.0],
        [0.0, 0.8, 0.6, 0.0, 0.3, 0.0, 0.0, 0.0],
        [0.1, 0.0, 0.2, 0.8, 0.6, 0.2, 0.0, 0.0],
        [0.4, -0.3, 0.5, 0.0, 0.0, 0.8, 0.0, 0.0],
    ];
    let mut sum = 0.0f32;
    for z in &PROBES {
        let u_ab = a.encode_acoustic(z);
        let z_b = b.decode_acoustic(&u_ab);
        let u_ba = b.encode_acoustic(z);
        let z_a = a.decode_acoustic(&u_ba);
        sum += 0.5 * (cosine_sim_8(&z_b, z).max(0.0) + cosine_sim_8(&z_a, z).max(0.0));
    }
    (sum / (PROBES.len() as f32)).clamp(0.0, 1.0)
}

/// Compact per-peer familiarity & biological kinship trace (ZERO hardcoded trust/favor/trade tables!).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PeerTrace {
    pub peer_id: AgentId,
    pub kinship_0_1: f32,
    pub familiarity_0_1: f32,
}

impl PeerTrace {
    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        h.write_u64(self.peer_id.raw());
        h.write_f32(self.kinship_0_1);
        h.write_f32(self.familiarity_0_1);
    }
}

/// Bounded inline peer proximity & kinship memory (replaces hardcoded `SocialMemory` trust/favor!).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PeerFamiliarity {
    pub traces: SmallVec<[PeerTrace; MAX_PEER_TRACES]>,
}

impl PeerFamiliarity {
    pub fn get(&self, peer: AgentId) -> Option<&PeerTrace> {
        self.traces.iter().find(|t| t.peer_id == peer)
    }

    pub fn record_kinship(&mut self, peer: AgentId, kinship: f32) {
        self.touch(peer, kinship, 0.35);
    }

    pub fn touch(&mut self, peer: AgentId, kinship_floor: f32, familiarity_delta: f32) {
        if let Some(t) = self.traces.iter_mut().find(|t| t.peer_id == peer) {
            t.kinship_0_1 = t.kinship_0_1.max(kinship_floor.clamp(0.0, 1.0));
            t.familiarity_0_1 = (t.familiarity_0_1 + familiarity_delta).clamp(0.0, 1.0);
            return;
        }
        let entry = PeerTrace {
            peer_id: peer,
            kinship_0_1: kinship_floor.clamp(0.0, 1.0),
            familiarity_0_1: familiarity_delta.clamp(0.0, 1.0),
        };
        if self.traces.len() < MAX_PEER_TRACES {
            self.traces.push(entry);
        } else if let Some((min_i, _)) = self
            .traces
            .iter()
            .enumerate()
            .filter(|(_, t)| t.kinship_0_1 < 0.25)
            .min_by(|a, b| a.1.familiarity_0_1.total_cmp(&b.1.familiarity_0_1))
        {
            self.traces[min_i] = entry;
        }
    }

    pub fn hash_into(&self, h: &mut CanonicalHasher) {
        h.write_u32(self.traces.len() as u32);
        for t in &self.traces {
            t.hash_into(h);
        }
    }
}
