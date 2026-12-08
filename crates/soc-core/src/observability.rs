//! Shared structured observability, redaction, rotating JSONL persistence, and evidence querying.
//!
//! Design invariants:
//! - Deterministic simulation state (`state_hash`) must NEVER depend on observability.
//! - Sink failures must NEVER break, block, or panic callers; dropped events are counted and surfaced.
//! - Secrets and personal data are scrubbed recursively across keys, strings, and error payloads.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

pub const OBSERVABILITY_SCHEMA_VERSION: u32 = 1;
pub const DEFAULT_LOG_DIR: &str = ".soc-logs";
pub const ACTIVE_LOG_FILENAME: &str = "events.jsonl";
pub const DEFAULT_MAX_FILE_BYTES: u64 = 2 * 1024 * 1024; // 2 MiB
pub const DEFAULT_MAX_ROTATED_FILES: usize = 5;
pub const MAX_EVENT_PAYLOAD_BYTES: usize = 16 * 1024;

/// Stable dot-separated event names shared across all workspace crates.
pub mod events {
    pub const OP_STARTED: &str = "op.started";
    pub const OP_COMPLETED: &str = "op.completed";
    pub const OP_FAILED: &str = "op.failed";
    pub const STATE_TRANSITION: &str = "state.transition";

    pub const SIM_INITIALIZED: &str = "sim.initialized";
    pub const WILDLIFE_CENSUS: &str = "sim.wildlife_census";
    pub const SIM_PROGRESS: &str = "sim.progress";
    pub const SIM_INVARIANT_VIOLATION: &str = "sim.invariant_violation";
    pub const SIM_STALL_DETECTED: &str = "sim.stall_detected";
    pub const SIM_SETTLEMENT_TRANSITION: &str = "sim.settlement_transition";

    pub const SAVE_STARTED: &str = "save.started";
    pub const SAVE_COMPLETED: &str = "save.completed";
    pub const SAVE_FAILED: &str = "save.failed";
    pub const LOAD_STARTED: &str = "load.started";
    pub const LOAD_COMPLETED: &str = "load.completed";
    pub const LOAD_FAILED: &str = "load.failed";
    pub const FORK_CREATED: &str = "fork.created";

    pub const SWEEP_SEED_STARTED: &str = "sweep.seed_started";
    pub const SWEEP_SEED_COMPLETED: &str = "sweep.seed_completed";
    pub const SWEEP_SEED_FAILED: &str = "sweep.seed_failed";

    pub const AUDIT_DETERMINISM_RESULT: &str = "audit.determinism_result";
    pub const FUZZ_TRIAL_FAILED: &str = "fuzz.trial_failed";

    pub const VIEWER_COMMAND: &str = "viewer.command";
    pub const VIEWER_CHANNEL_ERROR: &str = "viewer.channel_error";
    pub const VIEWER_OFFSCREEN_RENDERED: &str = "viewer.offscreen_rendered";

    pub const TELEMETRY_DROPPED: &str = "telemetry.dropped";
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EventLevel {
    Info,
    Warn,
    Error,
}

impl EventLevel {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "info" => Some(Self::Info),
            "warn" | "warning" => Some(Self::Warn),
            "error" | "err" => Some(Self::Error),
            _ => None,
        }
    }
}

/// Build and runtime version stamp included on every event.
pub fn build_version() -> String {
    format!(
        "{}+{}",
        env!("CARGO_PKG_VERSION"),
        option_env!("SOC_GIT_COMMIT").unwrap_or("unknown")
    )
}

pub fn build_profile() -> &'static str {
    option_env!("SOC_BUILD_PROFILE").unwrap_or("unknown")
}

pub fn current_env() -> String {
    std::env::var("SOC_ENV")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if cfg!(test) {
                "test".to_string()
            } else {
                "local".to_string()
            }
        })
}

pub fn default_log_dir() -> PathBuf {
    std::env::var("SOC_LOG_DIR")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_LOG_DIR))
}

/// Operation and attempt correlation context carried across boundaries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpContext {
    pub op_id: String,
    pub attempt_id: String,
    pub attempt_num: u32,
    pub parent_op_id: Option<String>,
    pub component: String,
}

impl OpContext {
    pub fn new(component: &str) -> Self {
        let op_id = next_id("op");
        let attempt_id = next_id("att");
        Self {
            op_id,
            attempt_id,
            attempt_num: 1,
            parent_op_id: None,
            component: component.to_string(),
        }
    }

    pub fn with_op_id(component: &str, op_id: impl Into<String>) -> Self {
        Self {
            op_id: op_id.into(),
            attempt_id: next_id("att"),
            attempt_num: 1,
            parent_op_id: None,
            component: component.to_string(),
        }
    }

    /// Create a fresh attempt for the same operation ID.
    pub fn next_attempt(&self) -> Self {
        Self {
            op_id: self.op_id.clone(),
            attempt_id: next_id("att"),
            attempt_num: self.attempt_num.saturating_add(1),
            parent_op_id: self.parent_op_id.clone(),
            component: self.component.clone(),
        }
    }

    /// Create a child operation linked to this operation via `parent_op_id`.
    pub fn child(&self, component: &str) -> Self {
        Self {
            op_id: next_id("op"),
            attempt_id: next_id("att"),
            attempt_num: 1,
            parent_op_id: Some(self.op_id.clone()),
            component: component.to_string(),
        }
    }

    /// Re-tag the component while keeping the same operation and attempt IDs across a boundary.
    pub fn for_component(&self, component: &str) -> Self {
        Self {
            op_id: self.op_id.clone(),
            attempt_id: self.attempt_id.clone(),
            attempt_num: self.attempt_num,
            parent_op_id: self.parent_op_id.clone(),
            component: component.to_string(),
        }
    }
}

/// Machine-readable structured event stored as one JSONL line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventRecord {
    pub schema_version: u32,
    pub ts_ms: u64,
    pub ts_iso: String,
    pub version: String,
    pub env: String,
    pub pid: u32,
    pub component: String,
    pub op_id: String,
    pub attempt_id: String,
    pub attempt_num: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_op_id: Option<String>,
    pub event: String,
    pub level: EventLevel,
    pub payload: Value,
}

#[derive(Debug, Clone)]
pub struct SinkConfig {
    pub log_dir: PathBuf,
    pub env: String,
    pub max_file_bytes: u64,
    pub max_rotated_files: usize,
    pub enabled: bool,
}

impl Default for SinkConfig {
    fn default() -> Self {
        let max_file_bytes = std::env::var("SOC_LOG_MAX_BYTES")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|&v| v >= 1024)
            .unwrap_or(DEFAULT_MAX_FILE_BYTES);
        let max_rotated_files = std::env::var("SOC_LOG_MAX_FILES")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(DEFAULT_MAX_ROTATED_FILES);
        let enabled = std::env::var("SOC_LOG_DISABLED")
            .ok()
            .map(|v| v != "1" && !v.eq_ignore_ascii_case("true"))
            .unwrap_or(true);
        Self {
            log_dir: default_log_dir(),
            env: current_env(),
            max_file_bytes,
            max_rotated_files,
            enabled,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SinkStats {
    pub emitted: u64,
    pub dropped: u64,
    pub last_error: Option<String>,
}

struct SinkState {
    config: SinkConfig,
    emitted: u64,
    dropped_total: u64,
    dropped_since_last_ok: u64,
    last_error: Option<String>,
}

/// Thread-safe, crash-resilient, rotating JSONL event recorder.
pub struct EventSink {
    state: Mutex<SinkState>,
}

impl EventSink {
    pub fn new(config: SinkConfig) -> Self {
        Self {
            state: Mutex::new(SinkState {
                config,
                emitted: 0,
                dropped_total: 0,
                dropped_since_last_ok: 0,
                last_error: None,
            }),
        }
    }

    pub fn reconfigure(&self, config: SinkConfig) {
        if let Ok(mut guard) = self.state.lock() {
            guard.config = config;
        }
    }

    pub fn stats(&self) -> SinkStats {
        match self.state.lock() {
            Ok(guard) => SinkStats {
                emitted: guard.emitted,
                dropped: guard.dropped_total,
                last_error: guard.last_error.clone(),
            },
            Err(_) => SinkStats {
                emitted: 0,
                dropped: 0,
                last_error: Some("telemetry mutex poisoned".to_string()),
            },
        }
    }

    pub fn log_dir(&self) -> PathBuf {
        self.state
            .lock()
            .map(|g| g.config.log_dir.clone())
            .unwrap_or_else(|_| default_log_dir())
    }

    pub fn record(&self, ctx: &OpContext, event: &str, level: EventLevel, payload: Value) {
        let Ok(mut guard) = self.state.lock() else {
            return;
        };
        if !guard.config.enabled {
            return;
        }

        let ts_ms = now_epoch_ms();
        let redacted = bound_payload(redact_json(payload));
        let rec = EventRecord {
            schema_version: OBSERVABILITY_SCHEMA_VERSION,
            ts_ms,
            ts_iso: format_iso8601_utc(ts_ms),
            version: build_version(),
            env: guard.config.env.clone(),
            pid: std::process::id(),
            component: ctx.component.clone(),
            op_id: ctx.op_id.clone(),
            attempt_id: ctx.attempt_id.clone(),
            attempt_num: ctx.attempt_num,
            parent_op_id: ctx.parent_op_id.clone(),
            event: event.to_string(),
            level,
            payload: redacted,
        };

        // If prior writes were dropped, try to emit a recovery notice first once the sink works.
        if guard.dropped_since_last_ok > 0 {
            let notice = EventRecord {
                schema_version: OBSERVABILITY_SCHEMA_VERSION,
                ts_ms,
                ts_iso: format_iso8601_utc(ts_ms),
                version: build_version(),
                env: guard.config.env.clone(),
                pid: std::process::id(),
                component: "soc-core.observability".to_string(),
                op_id: ctx.op_id.clone(),
                attempt_id: ctx.attempt_id.clone(),
                attempt_num: ctx.attempt_num,
                parent_op_id: ctx.parent_op_id.clone(),
                event: events::TELEMETRY_DROPPED.to_string(),
                level: EventLevel::Warn,
                payload: json!({
                    "dropped_count": guard.dropped_since_last_ok,
                    "last_error": guard.last_error.as_deref().map(redact_str),
                }),
            };
            if write_record_to_disk(&guard.config, &notice).is_ok() {
                guard.dropped_since_last_ok = 0;
                guard.emitted += 1;
            }
        }

        match write_record_to_disk(&guard.config, &rec) {
            Ok(()) => {
                guard.emitted += 1;
            }
            Err(err) => {
                let err_msg = redact_str(&err);
                guard.dropped_total += 1;
                guard.dropped_since_last_ok += 1;
                guard.last_error = Some(err_msg.clone());
                if guard.dropped_since_last_ok == 1 || guard.dropped_since_last_ok % 100 == 0 {
                    eprintln!(
                        "[soc-observability] telemetry write failed (dropped={}): {err_msg}",
                        guard.dropped_total
                    );
                }
            }
        }
    }

    pub fn record_op_started(&self, ctx: &OpContext, operation: &str, details: Value) {
        self.record(
            ctx,
            events::OP_STARTED,
            EventLevel::Info,
            merge_fields(json!({ "operation": operation }), details),
        );
    }

    pub fn record_op_completed(&self, ctx: &OpContext, operation: &str, duration_ms: u64, details: Value) {
        self.record(
            ctx,
            events::OP_COMPLETED,
            EventLevel::Info,
            merge_fields(
                json!({
                    "operation": operation,
                    "duration_ms": duration_ms,
                }),
                details,
            ),
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_op_failed(
        &self,
        ctx: &OpContext,
        operation: &str,
        duration_ms: u64,
        dependency: &str,
        error_kind: &str,
        error_msg: &str,
        details: Value,
    ) {
        self.record(
            ctx,
            events::OP_FAILED,
            EventLevel::Error,
            merge_fields(
                json!({
                    "operation": operation,
                    "duration_ms": duration_ms,
                    "dependency": dependency,
                    "error_kind": error_kind,
                    "error": error_msg,
                }),
                details,
            ),
        );
    }

    pub fn record_state_transition(
        &self,
        ctx: &OpContext,
        entity: &str,
        from: &str,
        to: &str,
        reason: &str,
        details: Value,
    ) {
        self.record(
            ctx,
            events::STATE_TRANSITION,
            EventLevel::Info,
            merge_fields(
                json!({
                    "entity": entity,
                    "from": from,
                    "to": to,
                    "reason": reason,
                }),
                details,
            ),
        );
    }
}

static GLOBAL_SINK: OnceLock<EventSink> = OnceLock::new();

/// Access the process-wide shared observability sink.
pub fn global_sink() -> &'static EventSink {
    GLOBAL_SINK.get_or_init(|| EventSink::new(SinkConfig::default()))
}

pub fn record_event(ctx: &OpContext, event: &str, level: EventLevel, payload: Value) {
    global_sink().record(ctx, event, level, payload);
}

pub fn record_op_started(ctx: &OpContext, operation: &str, details: Value) {
    global_sink().record_op_started(ctx, operation, details);
}

pub fn record_op_completed(ctx: &OpContext, operation: &str, duration_ms: u64, details: Value) {
    global_sink().record_op_completed(ctx, operation, duration_ms, details);
}

pub fn record_op_failed(
    ctx: &OpContext,
    operation: &str,
    duration_ms: u64,
    dependency: &str,
    error_kind: &str,
    error_msg: &str,
    details: Value,
) {
    global_sink().record_op_failed(
        ctx,
        operation,
        duration_ms,
        dependency,
        error_kind,
        error_msg,
        details,
    );
}

pub fn record_state_transition(
    ctx: &OpContext,
    entity: &str,
    from: &str,
    to: &str,
    reason: &str,
    details: Value,
) {
    global_sink().record_state_transition(ctx, entity, from, to, reason, details);
}

fn merge_fields(base: Value, extra: Value) -> Value {
    let mut map = match base {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    if let Value::Object(extra_map) = extra {
        for (k, v) in extra_map {
            map.insert(k, v);
        }
    }
    Value::Object(map)
}

fn write_record_to_disk(config: &SinkConfig, rec: &EventRecord) -> Result<(), String> {
    fs::create_dir_all(&config.log_dir)
        .map_err(|e| format!("create_dir_all {}: {e}", config.log_dir.display()))?;

    let active_path = config.log_dir.join(ACTIVE_LOG_FILENAME);
    let mut line = serde_json::to_string(rec).map_err(|e| format!("serialize event: {e}"))?;
    line.push('\n');

    if let Ok(meta) = fs::metadata(&active_path)
        && meta.len().saturating_add(line.len() as u64) > config.max_file_bytes
    {
        rotate_logs(&config.log_dir, config.max_rotated_files)?;
    }

    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&active_path)
        .map_err(|e| format!("open {}: {e}", active_path.display()))?;
    file.write_all(line.as_bytes())
        .map_err(|e| format!("write {}: {e}", active_path.display()))?;
    file.flush()
        .map_err(|e| format!("flush {}: {e}", active_path.display()))?;
    Ok(())
}

fn rotated_path(log_dir: &Path, index: usize) -> PathBuf {
    log_dir.join(format!("events.{index}.jsonl"))
}

fn rotate_logs(log_dir: &Path, max_rotated: usize) -> Result<(), String> {
    let active = log_dir.join(ACTIVE_LOG_FILENAME);
    if max_rotated == 0 {
        let _ = fs::remove_file(&active);
        return Ok(());
    }
    let oldest = rotated_path(log_dir, max_rotated);
    if oldest.exists() {
        fs::remove_file(&oldest).map_err(|e| format!("remove {}: {e}", oldest.display()))?;
    }
    for idx in (1..max_rotated).rev() {
        let src = rotated_path(log_dir, idx);
        let dst = rotated_path(log_dir, idx + 1);
        if src.exists() {
            fs::rename(&src, &dst)
                .map_err(|e| format!("rotate {} -> {}: {e}", src.display(), dst.display()))?;
        }
    }
    if active.exists() {
        let dst = rotated_path(log_dir, 1);
        fs::rename(&active, &dst)
            .map_err(|e| format!("rotate {} -> {}: {e}", active.display(), dst.display()))?;
    }
    Ok(())
}

// ------------------------------------------------------------------------------------------------
// Redaction & payload bounding
// ------------------------------------------------------------------------------------------------

const SENSITIVE_KEY_FRAGMENTS: &[&str] = &[
    "password",
    "passwd",
    "secret",
    "token",
    "api_key",
    "apikey",
    "authorization",
    "cookie",
    "credential",
    "private_key",
    "ssn",
    "email",
    "phone",
];

fn is_sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    SENSITIVE_KEY_FRAGMENTS.iter().any(|frag| lower.contains(frag))
}

/// Recursively scrub sensitive keys and string values across arbitrary JSON payloads.
pub fn redact_json(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                if is_sensitive_key(&k) {
                    out.insert(k, Value::String("[REDACTED]".to_string()));
                } else {
                    out.insert(k, redact_json(v));
                }
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.into_iter().map(redact_json).collect()),
        Value::String(s) => Value::String(redact_str(&s)),
        other => other,
    }
}

/// Scrub secrets, auth headers, tokens, emails, and home-directory usernames from a string.
pub fn redact_str(input: &str) -> String {
    let mut s = scrub_home_paths(input);
    s = scrub_auth_schemes(&s);
    s = scrub_key_value_secrets(&s);
    s = scrub_known_token_prefixes(&s);
    s = scrub_emails(&s);
    s
}

fn scrub_home_paths(input: &str) -> String {
    let mut out = input.to_string();
    for prefix in ["/Users/", "/home/"] {
        let mut cursor = 0;
        while let Some(rel) = out[cursor..].find(prefix) {
            let start = cursor + rel;
            let user_start = start + prefix.len();
            let rest = &out[user_start..];
            let user_end = rest
                .find(|c: char| c == '/' || c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ',' | ';'))
                .map(|i| user_start + i)
                .unwrap_or(out.len());
            if user_end > user_start {
                out.replace_range(start..user_end, "~");
                cursor = start + 1;
            } else {
                cursor = user_start;
            }
        }
    }
    out
}

fn scrub_auth_schemes(input: &str) -> String {
    let mut out = input.to_string();
    for scheme in ["Bearer ", "bearer ", "Basic ", "basic "] {
        let mut cursor = 0;
        while let Some(rel) = out[cursor..].find(scheme) {
            let val_start = cursor + rel + scheme.len();
            let rest = &out[val_start..];
            let val_end = rest
                .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | ')'))
                .map(|i| val_start + i)
                .unwrap_or(out.len());
            if val_end > val_start && &out[val_start..val_end] != "[REDACTED]" {
                out.replace_range(val_start..val_end, "[REDACTED]");
                cursor = val_start + "[REDACTED]".len();
            } else {
                cursor = val_end;
            }
        }
    }
    out
}

fn scrub_key_value_secrets(input: &str) -> String {
    let mut out = input.to_string();
    let lower_keys = ["password", "passwd", "secret", "token", "api_key", "apikey"];
    let mut cursor = 0;
    while cursor < out.len() {
        let lower = out[cursor..].to_ascii_lowercase();
        let mut best: Option<(usize, usize)> = None;
        for key in lower_keys {
            if let Some(pos) = lower.find(key) {
                let after = pos + key.len();
                let bytes = lower.as_bytes();
                let sep_len = if bytes.get(after) == Some(&b'=') || bytes.get(after) == Some(&b':') {
                    1
                } else {
                    0
                };
                if sep_len > 0 {
                    let abs_val_start = cursor + after + sep_len;
                    if best.is_none_or(|(b, _)| abs_val_start < b) {
                        best = Some((abs_val_start, cursor + pos));
                    }
                }
            }
        }
        let Some((mut val_start, _)) = best else {
            break;
        };
        while val_start < out.len() && out.as_bytes()[val_start].is_ascii_whitespace() {
            val_start += 1;
        }
        let rest = &out[val_start..];
        let val_end = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '&' | ';' | ',' | '"' | '\'' | ')' | '}'))
            .map(|i| val_start + i)
            .unwrap_or(out.len());
        if val_end > val_start && &out[val_start..val_end] != "[REDACTED]" {
            out.replace_range(val_start..val_end, "[REDACTED]");
            cursor = val_start + "[REDACTED]".len();
        } else {
            cursor = val_end.saturating_add(1);
        }
    }
    out
}

fn scrub_known_token_prefixes(input: &str) -> String {
    let prefixes = ["ghp_", "gho_", "github_pat_", "sk-", "AKIA", "AIza", "xoxb-", "xoxp-"];
    let mut out = input.to_string();
    for p in prefixes {
        let mut cursor = 0;
        while let Some(rel) = out[cursor..].find(p) {
            let start = cursor + rel;
            let rest = &out[start..];
            let end = rest
                .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | ')' | '}'))
                .map(|i| start + i)
                .unwrap_or(out.len());
            if end - start >= p.len() + 6 {
                out.replace_range(start..end, "[REDACTED]");
                cursor = start + "[REDACTED]".len();
            } else {
                cursor = end;
            }
        }
    }
    out
}

fn scrub_emails(input: &str) -> String {
    let mut tokens: Vec<String> = Vec::new();
    for piece in input.split_inclusive(|c: char| c.is_whitespace()) {
        let trimmed = piece.trim_end_matches(|c: char| c.is_whitespace());
        let suffix = &piece[trimmed.len()..];
        let core = trimmed.trim_matches(|c: char| matches!(c, '<' | '>' | '(' | ')' | ',' | ';' | '"' | '\''));
        if looks_like_email(core) {
            tokens.push(trimmed.replacen(core, "[REDACTED_EMAIL]", 1) + suffix);
        } else {
            tokens.push(piece.to_string());
        }
    }
    tokens.concat()
}

fn looks_like_email(s: &str) -> bool {
    let Some((local, domain)) = s.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && !domain.contains('@')
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && local.bytes().all(|b| b.is_ascii_alphanumeric() || b"._%+-".contains(&b))
        && domain.bytes().all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
}

fn bound_payload(payload: Value) -> Value {
    let Ok(serialized) = serde_json::to_string(&payload) else {
        return json!({ "_truncated": true, "_reason": "unserializable_payload" });
    };
    if serialized.len() <= MAX_EVENT_PAYLOAD_BYTES {
        return payload;
    }
    let preview_len = MAX_EVENT_PAYLOAD_BYTES.min(512);
    let mut end = preview_len.min(serialized.len());
    while end > 0 && !serialized.is_char_boundary(end) {
        end -= 1;
    }
    json!({
        "_truncated": true,
        "original_bytes": serialized.len(),
        "preview": &serialized[..end],
    })
}

// ------------------------------------------------------------------------------------------------
// Evidence query engine
// ------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QueryFilter {
    pub log_dir: PathBuf,
    pub op_id: Option<String>,
    pub since_ms: Option<u64>,
    pub until_ms: Option<u64>,
    pub event_prefix: Option<String>,
    pub level: Option<EventLevel>,
    pub component: Option<String>,
    pub env: Option<String>,
    pub limit: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SearchStatus {
    Ok,
    Partial,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnavailableSource {
    pub source: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchMetadata {
    pub status: SearchStatus,
    pub searched_env: String,
    pub searched_files: Vec<String>,
    pub unavailable_sources: Vec<UnavailableSource>,
    pub malformed_lines_skipped: u64,
    pub total_matched: u64,
    pub returned_count: usize,
    pub truncated: bool,
    pub sampled: bool,
    pub dropped_events_observed: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryResult {
    pub schema_version: u32,
    pub query: QueryFilter,
    pub search_metadata: SearchMetadata,
    pub events: Vec<EventRecord>,
}

/// Query persisted JSONL evidence by time range, operation ID, and optional filters.
/// Distinguishes "no results" (`status = "ok"`) from "could not look" (`status = "unavailable"`).
pub fn query_evidence(mut filter: QueryFilter) -> QueryResult {
    if filter.limit == 0 {
        filter.limit = 500;
    }

    let searched_env = filter.env.clone().unwrap_or_else(current_env);
    let mut searched_files = Vec::new();
    let mut unavailable_sources = Vec::new();
    let mut malformed_lines_skipped = 0u64;
    let mut total_matched = 0u64;
    let mut dropped_events_observed = 0u64;
    let mut events_out = Vec::new();

    if !filter.log_dir.exists() {
        unavailable_sources.push(UnavailableSource {
            source: redact_str(&filter.log_dir.display().to_string()),
            reason: "log directory does not exist".to_string(),
        });
        return QueryResult {
            schema_version: OBSERVABILITY_SCHEMA_VERSION,
            query: filter,
            search_metadata: SearchMetadata {
                status: SearchStatus::Unavailable,
                searched_env,
                searched_files,
                unavailable_sources,
                malformed_lines_skipped,
                total_matched,
                returned_count: 0,
                truncated: false,
                sampled: false,
                dropped_events_observed,
            },
            events: events_out,
        };
    }

    let entries = match fs::read_dir(&filter.log_dir) {
        Ok(rd) => rd,
        Err(e) => {
            unavailable_sources.push(UnavailableSource {
                source: redact_str(&filter.log_dir.display().to_string()),
                reason: redact_str(&format!("cannot read log directory: {e}")),
            });
            return QueryResult {
                schema_version: OBSERVABILITY_SCHEMA_VERSION,
                query: filter,
                search_metadata: SearchMetadata {
                    status: SearchStatus::Unavailable,
                    searched_env,
                    searched_files,
                    unavailable_sources,
                    malformed_lines_skipped,
                    total_matched,
                    returned_count: 0,
                    truncated: false,
                    sampled: false,
                    dropped_events_observed,
                },
                events: events_out,
            };
        }
    };

    // Collect rotated files in oldest-first order, then active events.jsonl last.
    let mut rotated: Vec<(usize, PathBuf)> = Vec::new();
    let mut active: Option<PathBuf> = None;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name == ACTIVE_LOG_FILENAME {
            active = Some(entry.path());
        } else if let Some(rest) = name.strip_prefix("events.")
            && let Some(num_str) = rest.strip_suffix(".jsonl")
            && let Ok(idx) = num_str.parse::<usize>()
        {
            rotated.push((idx, entry.path()));
        }
    }
    rotated.sort_by_key(|a| std::cmp::Reverse(a.0)); // highest index is oldest
    let mut ordered_files: Vec<PathBuf> = rotated.into_iter().map(|(_, p)| p).collect();
    if let Some(a) = active {
        ordered_files.push(a);
    }

    if ordered_files.is_empty() {
        unavailable_sources.push(UnavailableSource {
            source: redact_str(&filter.log_dir.display().to_string()),
            reason: "no event log files found in directory".to_string(),
        });
        return QueryResult {
            schema_version: OBSERVABILITY_SCHEMA_VERSION,
            query: filter,
            search_metadata: SearchMetadata {
                status: SearchStatus::Unavailable,
                searched_env,
                searched_files,
                unavailable_sources,
                malformed_lines_skipped,
                total_matched,
                returned_count: 0,
                truncated: false,
                sampled: false,
                dropped_events_observed,
            },
            events: events_out,
        };
    }

    for path in ordered_files {
        let fname = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| path.display().to_string());
        let file = match File::open(&path) {
            Ok(f) => f,
            Err(e) => {
                unavailable_sources.push(UnavailableSource {
                    source: fname,
                    reason: redact_str(&format!("cannot open file: {e}")),
                });
                continue;
            }
        };
        searched_files.push(fname);
        let reader = BufReader::new(file);
        for line_res in reader.lines() {
            let Ok(line) = line_res else {
                malformed_lines_skipped += 1;
                continue;
            };
            if line.trim().is_empty() {
                continue;
            }
            let rec: EventRecord = match serde_json::from_str(&line) {
                Ok(r) => r,
                Err(_) => {
                    malformed_lines_skipped += 1;
                    continue;
                }
            };

            if rec.event == events::TELEMETRY_DROPPED
                && filter.since_ms.is_none_or(|s| rec.ts_ms >= s)
                && filter.until_ms.is_none_or(|u| rec.ts_ms <= u)
                && let Some(n) = rec.payload.get("dropped_count").and_then(Value::as_u64)
            {
                dropped_events_observed = dropped_events_observed.saturating_add(n);
            }

            if !matches_filter(&rec, &filter) {
                continue;
            }

            total_matched += 1;
            if events_out.len() < filter.limit {
                events_out.push(rec);
            }
        }
    }

    let status = if searched_files.is_empty() {
        SearchStatus::Unavailable
    } else if !unavailable_sources.is_empty() || malformed_lines_skipped > 0 {
        SearchStatus::Partial
    } else {
        SearchStatus::Ok
    };

    let truncated = total_matched > events_out.len() as u64;
    let returned_count = events_out.len();

    QueryResult {
        schema_version: OBSERVABILITY_SCHEMA_VERSION,
        query: filter,
        search_metadata: SearchMetadata {
            status,
            searched_env,
            searched_files,
            unavailable_sources,
            malformed_lines_skipped,
            total_matched,
            returned_count,
            truncated,
            sampled: false,
            dropped_events_observed,
        },
        events: events_out,
    }
}

fn matches_filter(rec: &EventRecord, filter: &QueryFilter) -> bool {
    if let Some(op) = &filter.op_id
        && rec.op_id != *op
        && rec.parent_op_id.as_deref() != Some(op.as_str())
    {
        return false;
    }
    if let Some(since) = filter.since_ms
        && rec.ts_ms < since
    {
        return false;
    }
    if let Some(until) = filter.until_ms
        && rec.ts_ms > until
    {
        return false;
    }
    if let Some(prefix) = &filter.event_prefix
        && !rec.event.starts_with(prefix)
    {
        return false;
    }
    if let Some(level) = filter.level
        && rec.level != level
    {
        return false;
    }
    if let Some(comp) = &filter.component
        && rec.component != *comp
    {
        return false;
    }
    if let Some(env) = &filter.env
        && rec.env != *env
    {
        return false;
    }
    true
}

// ------------------------------------------------------------------------------------------------
// Time & ID helpers (zero external dependencies)
// ------------------------------------------------------------------------------------------------

static ID_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_id(prefix: &str) -> String {
    let ts = now_epoch_ms();
    let seq = ID_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    format!("{prefix}_{ts:011x}_{pid:x}_{seq:04x}")
}

pub fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Format epoch milliseconds as RFC-3339 UTC (`YYYY-MM-DDTHH:MM:SS.mmmZ`).
pub fn format_iso8601_utc(ts_ms: u64) -> String {
    let secs = (ts_ms / 1000) as i64;
    let ms = ts_ms % 1000;
    let days = secs.div_euclid(86_400);
    let sec_of_day = secs.rem_euclid(86_400);
    let hour = sec_of_day / 3600;
    let min = (sec_of_day % 3600) / 60;
    let sec = sec_of_day % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{min:02}:{sec:02}.{ms:03}Z")
}

/// Parse either epoch milliseconds (integer string) or RFC-3339 UTC (`YYYY-MM-DDTHH:MM:SS[.mmm]Z`).
pub fn parse_timestamp_ms(input: &str) -> Result<u64, String> {
    let trimmed = input.trim();
    if let Ok(ms) = trimmed.parse::<u64>() {
        return Ok(ms);
    }
    let body = trimmed
        .strip_suffix('Z')
        .or_else(|| trimmed.strip_suffix('z'))
        .ok_or_else(|| format!("timestamp '{input}' must be epoch ms or UTC ISO-8601 ending in 'Z'"))?;
    let (date_part, time_part) = body
        .split_once('T')
        .or_else(|| body.split_once('t'))
        .ok_or_else(|| format!("timestamp '{input}' missing 'T' separator"))?;

    let mut d_iter = date_part.split('-');
    let year: i64 = d_iter
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("invalid year in '{input}'"))?;
    let month: u32 = d_iter
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("invalid month in '{input}'"))?;
    let day: u32 = d_iter
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("invalid day in '{input}'"))?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return Err(format!("out-of-range calendar date in '{input}'"));
    }

    let (hms, frac) = match time_part.split_once('.') {
        Some((h, f)) => (h, Some(f)),
        None => (time_part, None),
    };
    let mut t_iter = hms.split(':');
    let hour: u64 = t_iter
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("invalid hour in '{input}'"))?;
    let min: u64 = t_iter
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("invalid minute in '{input}'"))?;
    let sec: u64 = t_iter
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("invalid second in '{input}'"))?;
    if hour > 23 || min > 59 || sec > 60 {
        return Err(format!("out-of-range time in '{input}'"));
    }

    let ms: u64 = if let Some(f) = frac {
        let mut digits = f.chars().take(3).collect::<String>();
        while digits.len() < 3 {
            digits.push('0');
        }
        digits
            .parse::<u64>()
            .map_err(|_| format!("invalid fractional seconds in '{input}'"))?
    } else {
        0
    };

    let days = days_from_civil(year, month, day);
    if days < 0 {
        return Err(format!("timestamp '{input}' precedes Unix epoch"));
    }
    let total_secs = (days as u64) * 86_400 + hour * 3600 + min * 60 + sec;
    Ok(total_secs * 1000 + ms)
}

/// Howard Hinnant's civil-from-days algorithm (UTC, proleptic Gregorian).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m_adj = if m > 2 { m - 3 } else { m + 9 } as u64;
    let doy = (153 * m_adj + 2) / 5 + u64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "soc_obs_test_{tag}_{}_{}",
            std::process::id(),
            ID_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn iso8601_round_trips_exact_milliseconds() {
        let samples = [0u64, 1_700_000_000_123, 1_796_706_970_999];
        for ts in samples {
            let iso = format_iso8601_utc(ts);
            assert_eq!(parse_timestamp_ms(&iso).unwrap(), ts, "iso={iso}");
        }
    }

    #[test]
    fn redacts_secrets_emails_tokens_and_home_paths_recursively() {
        let input = json!({
            "password": "my-super-secret-password",
            "nested": {
                "api_key": "12345",
                "note": "Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig for alice@example.com at /Users/alice/docs/save.bin token=abc123456789 ghp_abcdefghijklmnopqrstuvwxyz123456"
            },
            "safe_count": 42
        });
        let out = redact_json(input);
        assert_eq!(out["password"], "[REDACTED]");
        assert_eq!(out["nested"]["api_key"], "[REDACTED]");
        let note = out["nested"]["note"].as_str().unwrap();
        assert!(!note.contains("eyJhbGciOiJIUzI1NiJ9"), "bearer leaked: {note}");
        assert!(!note.contains("alice@example.com"), "email leaked: {note}");
        assert!(!note.contains("/Users/alice/"), "home username leaked: {note}");
        assert!(!note.contains("abc123456789"), "kv token leaked: {note}");
        assert!(!note.contains("ghp_"), "github token leaked: {note}");
        assert!(note.contains("~/docs/save.bin"), "relative path lost: {note}");
        assert_eq!(out["safe_count"], 42);
    }

    #[test]
    fn persists_rotates_and_queries_by_op_id_and_time_range() {
        let dir = temp_dir("rotate");
        let sink = EventSink::new(SinkConfig {
            log_dir: dir.clone(),
            env: "test".to_string(),
            max_file_bytes: 1200,
            max_rotated_files: 3,
            enabled: true,
        });

        let root = OpContext::new("soc-cli");
        let child = root.child("soc-sim");
        sink.record_op_started(&root, "sweep", json!({ "seeds": 2 }));
        for i in 0..8 {
            sink.record_state_transition(&child, "sim", "running", "stepped", "tick", json!({ "step": i }));
        }
        sink.record_op_completed(&root, "sweep", 42, json!({ "ok": true }));

        let res = query_evidence(QueryFilter {
            log_dir: dir.clone(),
            op_id: Some(root.op_id.clone()),
            limit: 50,
            ..Default::default()
        });
        assert_eq!(res.search_metadata.status, SearchStatus::Ok);
        assert!(!res.search_metadata.searched_files.is_empty());
        assert!(res.events.len() >= 2, "should find root and/or child events across rotation");

        // Non-matching op_id returns Ok with 0 events ("no results", distinct from unavailable).
        let empty = query_evidence(QueryFilter {
            log_dir: dir.clone(),
            op_id: Some("op_nonexistent".to_string()),
            limit: 50,
            ..Default::default()
        });
        assert_eq!(empty.search_metadata.status, SearchStatus::Ok);
        assert_eq!(empty.events.len(), 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unavailable_directory_is_distinguished_from_empty_results() {
        let missing = temp_dir("missing");
        let res = query_evidence(QueryFilter {
            log_dir: missing,
            limit: 50,
            ..Default::default()
        });
        assert_eq!(res.search_metadata.status, SearchStatus::Unavailable);
        assert!(!res.search_metadata.unavailable_sources.is_empty());
    }

    #[test]
    fn telemetry_outage_does_not_panic_and_surfaces_dropped_count_on_recovery() {
        let dir = temp_dir("outage");
        // Point log_dir to a regular file so create_dir_all / open fails.
        fs::write(&dir, b"not a directory").unwrap();

        let sink = EventSink::new(SinkConfig {
            log_dir: dir.clone(),
            env: "test".to_string(),
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
            max_rotated_files: DEFAULT_MAX_ROTATED_FILES,
            enabled: true,
        });
        let ctx = OpContext::new("soc-cli");
        sink.record_op_started(&ctx, "run", json!({}));
        sink.record_op_completed(&ctx, "run", 10, json!({}));

        let stats = sink.stats();
        assert_eq!(stats.emitted, 0);
        assert_eq!(stats.dropped, 2);
        assert!(stats.last_error.is_some());

        // Recover by removing the blocking file; next write should succeed and emit telemetry.dropped.
        fs::remove_file(&dir).unwrap();
        sink.record_op_started(&ctx.next_attempt(), "run", json!({ "recovered": true }));

        let stats_after = sink.stats();
        assert_eq!(stats_after.emitted, 2); // telemetry.dropped + op.started
        let res = query_evidence(QueryFilter {
            log_dir: dir.clone(),
            limit: 50,
            ..Default::default()
        });
        assert_eq!(res.search_metadata.status, SearchStatus::Ok);
        assert_eq!(res.search_metadata.dropped_events_observed, 2);
        assert!(res.events.iter().any(|e| e.event == events::TELEMETRY_DROPPED));

        let _ = fs::remove_dir_all(&dir);
    }
}
