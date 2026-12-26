use serde::{Deserialize, Serialize};
use soc_core::{AgentId, AssemblyId, CanonicalHasher};

/// Layout version of telemetry files (PRD 10: telemetry carries a schema version).
pub const TELEMETRY_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, thiserror::Error)]
pub enum TelemetryError {
    #[error("unsupported telemetry schema version {found} (expected {TELEMETRY_SCHEMA_VERSION})")]
    UnsupportedSchema { found: u32 },
    #[error("telemetry encoding error: {0}")]
    Encode(String),
    #[error("telemetry decoding error: {0}")]
    Decode(String),
}

/// JSONL telemetry: a header line with the schema version, then one sample per line.
pub fn telemetry_to_jsonl(samples: &[WorldEnvelopeSample]) -> String {
    try_telemetry_to_jsonl(samples).unwrap_or_else(|_| {
        format!("{{\"telemetry_schema_version\":{TELEMETRY_SCHEMA_VERSION}}}\n")
    })
}

/// Fallible JSONL serializer that surfaces encoding errors instead of silently dropping samples.
pub fn try_telemetry_to_jsonl(samples: &[WorldEnvelopeSample]) -> Result<String, TelemetryError> {
    let mut out = format!("{{\"telemetry_schema_version\":{TELEMETRY_SCHEMA_VERSION}}}\n");
    for s in samples {
        let line = serde_json::to_string(s).map_err(|e| TelemetryError::Encode(e.to_string()))?;
        out.push_str(&line);
        out.push('\n');
    }
    Ok(out)
}

/// Read JSONL telemetry written by [`telemetry_to_jsonl`].
pub fn telemetry_from_jsonl(text: &str) -> Result<Vec<WorldEnvelopeSample>, TelemetryError> {
    #[derive(Deserialize)]
    struct Header {
        telemetry_schema_version: u32,
    }
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let header: Header = serde_json::from_str(lines.next().unwrap_or("{}")).map_err(|e| TelemetryError::Decode(e.to_string()))?;
    if header.telemetry_schema_version != TELEMETRY_SCHEMA_VERSION {
        return Err(TelemetryError::UnsupportedSchema { found: header.telemetry_schema_version });
    }
    lines.map(|l| serde_json::from_str(l).map_err(|e| TelemetryError::Decode(e.to_string()))).collect()
}

/// Binary column file: the schema version, then the samples.
pub fn telemetry_to_bin(samples: &[WorldEnvelopeSample]) -> Vec<u8> {
    try_telemetry_to_bin(samples).unwrap_or_default()
}

/// Fallible binary column serializer that surfaces encoding errors instead of returning empty bytes.
pub fn try_telemetry_to_bin(samples: &[WorldEnvelopeSample]) -> Result<Vec<u8>, TelemetryError> {
    bincode::serialize(&(TELEMETRY_SCHEMA_VERSION, samples))
        .map_err(|e| TelemetryError::Encode(e.to_string()))
}

/// Read a binary file written by [`telemetry_to_bin`]; the version is checked first.
pub fn telemetry_from_bin(bytes: &[u8]) -> Result<Vec<WorldEnvelopeSample>, TelemetryError> {
    let version: u32 = bincode::deserialize(bytes).map_err(|e| TelemetryError::Decode(e.to_string()))?;
    if version != TELEMETRY_SCHEMA_VERSION {
        return Err(TelemetryError::UnsupportedSchema { found: version });
    }
    let (_, samples): (u32, Vec<WorldEnvelopeSample>) = bincode::deserialize(bytes).map_err(|e| TelemetryError::Decode(e.to_string()))?;
    Ok(samples)
}

/// Exact telemetry sample from test_spec.md (all 6 capability axes).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorldEnvelopeSample {
    pub tick: u64,
    pub elapsed_days: f64,
    pub state_hash: [u8; 32],
    pub living_agents: u32,
    pub births_cum: u32,
    /// [starve, dehydrate, thermal, illness, wildlife, homicide, accident]
    pub deaths_by_cause: [u32; 7],

    // Survival and free time
    pub mean_surplus_margin: f32,
    pub caloric_buffer_days: f32,
    pub clean_water_buffer_days: f32,

    // Heat and chemistry
    pub max_controlled_temp_k: f32,
    pub min_controlled_temp_k: f32,
    pub max_quench_rate_k_s: f32,
    pub min_controlled_cool_k_s: f32,
    pub unique_mix_hashes_created: u32,
    pub max_solid_purity: f32,
    pub max_delta_rx_harnessed: f32,

    // Mechanics and precision
    pub min_edge_radius_um: f32,
    pub min_feature_tolerance_um: f32,
    pub max_assembly_part_count: u32,
    pub max_mechanical_power_w: f32,

    // Electricity and light
    pub max_controlled_voltage_v: f32,
    pub max_controlled_current_a: f32,
    pub max_switching_freq_hz: f64,
    pub max_signal_range_m: f32,
    pub max_channel_bitrate_bps: f64,
    pub max_controlled_photon_ev: f32,

    // Knowledge and language
    pub total_unique_causal_rules: u32,
    pub rules_lost_to_death_window: u32,
    pub external_recorded_rules: u32,
    pub emergent_lexicon_size: u32,
    pub mean_lexicon_agreement: f32,
    pub mean_sensory_precision: [f32; 10],
}

/// Six named stall diagnoses from PRD 9.2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StallSignature {
    SurvivalTrap,
    KnowledgeErosion,
    BlindSpot,
    StuckControlAxis,
    ClumsyTools,
    SplitLanguage,
}

impl StallSignature {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SurvivalTrap => "Survival trap (free-time share < 0.15)",
            Self::KnowledgeErosion => "Knowledge erosion (rules lost >= new rules, unrecorded)",
            Self::BlindSpot => "Blind spot (magnetic/electric matter handled, sense still 0)",
            Self::StuckControlAxis => "Stuck control axis (>90% sweeps fail on same axis)",
            Self::ClumsyTools => "Clumsy tools (heavy/blunt tools cost more than they return)",
            Self::SplitLanguage => "Split language (large vocabulary, agreement < 0.20)",
        }
    }
}

/// Log-scale frontier velocity stall detector (test_spec.md & PRD 9.2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StallDetector {
    pub history_axes: Vec<[f64; 10]>,
    pub last_velocity: f32,
    pub stalled: bool,
    pub diagnosis: Option<StallSignature>,
    /// Derived: the best value of each axis over the first `settled_len` entries of `history_axes`,
    /// so a daily sample does not rescan the whole run.
    #[serde(skip)]
    settled_best: [f64; 10],
    #[serde(skip)]
    settled_len: usize,
}

impl Default for StallDetector {
    fn default() -> Self {
        Self {
            history_axes: Vec::new(),
            last_velocity: 1.0,
            stalled: false,
            diagnosis: None,
            settled_best: [0.0; 10],
            settled_len: 0,
        }
    }
}

impl StallDetector {
    fn log_axes(s: &WorldEnvelopeSample) -> [f64; 10] {
        let inv_edge = 5000.0 / f64::from(s.min_edge_radius_um.max(0.05));
        [
            (1.0 + f64::from(s.max_controlled_temp_k) / 300.0).ln(),
            (1.0 + inv_edge / 10.0).ln(),
            (1.0 + f64::from(s.max_assembly_part_count) / 2.0).ln(),
            (1.0 + f64::from(s.max_mechanical_power_w) / 10.0).ln(),
            (1.0 + f64::from(s.max_controlled_voltage_v) / 1.0).ln(),
            (1.0 + s.max_switching_freq_hz / 10.0).ln(),
            (1.0 + f64::from(s.max_signal_range_m) / 50.0).ln(),
            (1.0 + s.max_channel_bitrate_bps / 10.0).ln(),
            (1.0 + f64::from(s.total_unique_causal_rules) / 10.0).ln(),
            (1.0 + f64::from(s.emergent_lexicon_size) / 5.0).ln(),
        ]
    }

    pub fn push_sample(
        &mut self,
        sample: &WorldEnvelopeSample,
        window_samples: usize,
        threshold: f32,
        handled_em_matter: bool,
    ) -> Option<StallSignature> {
        let cur = Self::log_axes(sample);
        self.history_axes.push(cur);
        if self.history_axes.len() <= window_samples || sample.living_agents == 0 {
            self.stalled = false;
            self.diagnosis = None;
            return None;
        }
        let cutoff = self.history_axes.len() - window_samples;
        if cutoff < self.settled_len {
            // The window grew (a fork can change it), so the settled part shrank: start over.
            self.settled_len = 0;
            self.settled_best = [0.0; 10];
        }
        for h in &self.history_axes[self.settled_len..cutoff] {
            for i in 0..10 {
                if h[i] > self.settled_best[i] {
                    self.settled_best[i] = h[i];
                }
            }
        }
        self.settled_len = cutoff;
        let prev_best = &self.settled_best;
        let mut gain = 0.0f64;
        for i in 0..10 {
            gain += (cur[i] - prev_best[i]).max(0.0);
        }
        let vel = (gain / (window_samples as f64)) as f32;
        self.last_velocity = vel;

        if vel < threshold {
            self.stalled = true;
            let diag = if sample.mean_surplus_margin < 0.15 {
                StallSignature::SurvivalTrap
            } else if sample.rules_lost_to_death_window > 0 && sample.external_recorded_rules == 0 {
                StallSignature::KnowledgeErosion
            } else if handled_em_matter
                && sample.mean_sensory_precision[7] == 0.0
                && sample.mean_sensory_precision[8] == 0.0
            {
                StallSignature::BlindSpot
            } else if sample.emergent_lexicon_size > 12 && sample.mean_lexicon_agreement < 0.20 {
                StallSignature::SplitLanguage
            } else if sample.min_edge_radius_um > 100.0 {
                StallSignature::ClumsyTools
            } else {
                StallSignature::StuckControlAxis
            };
            self.diagnosis = Some(diag);
            Some(diag)
        } else {
            self.stalled = false;
            self.diagnosis = None;
            None
        }
    }

    pub fn hash_into(&self, hasher: &mut CanonicalHasher) {
        hasher.write_u32(self.history_axes.len() as u32);
        hasher.write_f32(self.last_velocity);
        hasher.write_u8(u8::from(self.stalled));
    }
}

/// Fixed 4,096-event forensic flight recorder (PRD 9.2 & test_spec.md).
pub const FLIGHT_RECORDER_CAP: usize = 4096;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum FlightEvent {
    PhysicalFirst {
        tick: u64,
        elapsed_days: f64,
        description: String,
        agent_id: Option<AgentId>,
    },
    Death {
        tick: u64,
        agent_id: AgentId,
        cause: String,
    },
    Birth {
        tick: u64,
        child_id: AgentId,
        parent_a: AgentId,
        parent_b: AgentId,
    },
    WordCoinage {
        tick: u64,
        agent_id: AgentId,
        token: String,
    },
    AssemblyFailure {
        tick: u64,
        assembly_id: AssemblyId,
        reason: String,
    },
    InvariantWarning {
        tick: u64,
        detail: String,
    },
    StallDetected {
        tick: u64,
        signature: StallSignature,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlightRecorder {
    pub events: Vec<FlightEvent>,
    pub head: usize,
    pub total_recorded: u64,
}

impl Default for FlightRecorder {
    fn default() -> Self {
        Self {
            events: Vec::with_capacity(FLIGHT_RECORDER_CAP),
            head: 0,
            total_recorded: 0,
        }
    }
}

impl FlightRecorder {
    pub fn push(&mut self, ev: FlightEvent) {
        if self.events.len() < FLIGHT_RECORDER_CAP {
            self.events.push(ev);
        } else {
            self.events[self.head] = ev;
            self.head = (self.head + 1) % FLIGHT_RECORDER_CAP;
        }
        self.total_recorded += 1;
    }

    pub fn recent(&self, limit: usize) -> Vec<&FlightEvent> {
        let len = self.events.len();
        let take = limit.min(len);
        let mut out = Vec::with_capacity(take);
        for i in 0..take {
            let idx = (len + self.head - 1 - i) % len;
            out.push(&self.events[idx]);
        }
        out
    }
}

/// Cause-chain node for the observer's Cause Tracer (PRD 8.3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CausalEvent {
    pub event_id: u64,
    pub tick: u64,
    pub parent_event_id: Option<u64>,
    pub subject_agent: Option<AgentId>,
    pub subject_assembly: Option<AssemblyId>,
    pub summary: String,
}

#[cfg(test)]
mod schema_tests {
    use super::*;
    use crate::Simulation;
    use soc_core::{ScenarioConfig, SeedSpec};

    #[test]
    fn telemetry_files_round_trip_and_reject_other_versions() {
        let mut sim = Simulation::new(ScenarioConfig { seed: SeedSpec::Fixed(3), fine_grid_size: 16, ..Default::default() }).unwrap();
        for _ in 0..30 {
            sim.step();
        }
        let samples = vec![sim.build_telemetry_sample(), sim.build_telemetry_sample()];
        assert_eq!(telemetry_from_jsonl(&telemetry_to_jsonl(&samples)).unwrap(), samples);
        assert_eq!(telemetry_from_bin(&telemetry_to_bin(&samples)).unwrap(), samples);

        let old_jsonl = "{\"telemetry_schema_version\":0}\n";
        assert!(matches!(telemetry_from_jsonl(old_jsonl), Err(TelemetryError::UnsupportedSchema { found: 0 })));
        let old_bin = bincode::serialize(&(0u32, Vec::<u8>::new())).unwrap();
        let err = telemetry_from_bin(&old_bin).unwrap_err();
        assert!(err.to_string().contains("unsupported telemetry schema version 0"));
    }
}
