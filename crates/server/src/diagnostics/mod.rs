//! Diagnostics: the shell's durable record of what the engine committed and
//! what the observers did. The engine stays pure (no clock, no IO); this
//! module owns every timestamp and every file write.
//!
//! Two append-only JSONL files sit next to the save:
//!
//! * `<save>.journal.jsonl`, one [`JournalEntry`] per committed turn: the
//!   full [`TurnRecord`] plus an envelope of
//!   `{save_version, seed, turn, wall_time}`. Rotation is by byte size, never
//!   by memory pressure: the in-memory `/log` cap still drops old turns, the
//!   journal has its own bounded disk retention.
//! * `<save>.diagnostics.jsonl`, one [`AuditEntry`] per observer action and
//!   shell failure: boot, turns committed, resets, injects, halts, save
//!   errors. Inject payloads are summaries (kind, target, and the submitted
//!   word when the kind was rejected), never raw text.
//!
//! Both are served back through `/log` (durable records) and `/diagnostics`.

use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead as _, Read as _};
use std::path::{Path, PathBuf};

use crate::telemetry::Context;

mod growth;
mod storage;

use storage::{append_jsonl, append_jsonl_rows, rotated_segments};

pub(crate) use growth::journal_growth_with_bytes;
pub use growth::{journal_growth, JournalGrowth};

// Share serialization storage with the writer lock. Readers hold this lock
// while capturing the retained file handles and the committed byte lengths.
static FILE_LOCK: std::sync::Mutex<Vec<u8>> = std::sync::Mutex::new(Vec::new());
static READ_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
const RETAINED_APPEND_CAPACITY: usize = 64 * 1024;
/// Head plus four rotated segments; no age guarantee.
///
/// Rotation renames the oldest slot aside, shifts the rest up by renaming, and
/// only deletes the renamed-aside slot once the head has moved. A chain that
/// fails partway undoes the renames it already made and puts the oldest segment
/// back, so the failure itself destroys no retained row; appends report the
/// error instead of silently appending past the budget, and the next rotation
/// retries. An undo that cannot run (an entry blocking the restored slot) is
/// best effort: the parked segment is then retired by the next successful
/// rotation, which can leave the window one segment short of the count.
pub const RETAINED_SEGMENTS: u32 = 4;
pub const MAX_QUERY_ENTRIES: usize = 1000;
const MAX_LINE_BYTES: u64 = 1024 * 1024;
const MAX_RESULT_BYTES: usize = 8 * 1024 * 1024;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use society_sim::turn::TurnRecord;

/// Schema version of the envelope written around each journal entry. Bumped
/// when the envelope fields change incompatibly; the entry body is the
/// engine's [`TurnRecord`] verbatim.
pub const JOURNAL_VERSION: u32 = 1;

/// Rotation threshold: 32 MiB per journal segment.
///
/// At current turn sizes this is tens of thousands of turns; rotation renames
/// the full segment aside (`journal.1.jsonl`, `journal.2.jsonl`, …) and
/// starts a fresh head.
pub const JOURNAL_ROTATE_BYTES: u64 = 32 * 1024 * 1024;

/// Rotation threshold for the audit log.
///
/// Includes per-turn and request outcomes; head plus four rotations.
pub const AUDIT_ROTATE_BYTES: u64 = 8 * 1024 * 1024;

/// One durable turn: the envelope answers "which build, which village, when",
/// the record answers "what happened".
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JournalEntry {
    #[serde(default)]
    pub context: Context,
    /// Envelope schema version ([`JOURNAL_VERSION`]).
    pub journal_version: u32,
    /// Crate version of the shell that committed the turn.
    pub build: String,
    /// Save format the running shell understands.
    pub save_version: u32,
    pub seed: u64,
    pub turn: u64,
    pub day: u64,
    /// Seconds since the Unix epoch, shell clock, informational only: never
    /// fed back into the engine, which stays on turn/day.
    pub wall_time: u64,
    pub record: TurnRecord,
}

/// The same journal envelope used while writing a borrowed turn.
#[derive(Serialize)]
struct JournalWrite<'a> {
    context: Context,
    journal_version: u32,
    build: &'a str,
    save_version: u32,
    seed: u64,
    turn: u64,
    day: u64,
    wall_time: u64,
    record: &'a TurnRecord,
}

/// One durable observer/shell event. `detail` is a small JSON object whose
/// shape depends on `action`; free-form observer text is never stored.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEntry {
    #[serde(default)]
    pub context: Context,
    pub wall_time: u64,
    pub action: String,
    #[serde(default = "default_audit_build")]
    pub build: String,
    pub turn: u64,
    #[serde(default)]
    pub detail: Value,
}

#[allow(
    clippy::missing_const_for_fn,
    reason = "String::new in const context needs newer toolchain"
)]
fn default_audit_build() -> String {
    String::new()
}

/// The shell's crate version, stamped on every envelope.
///
/// A journal written by an older binary still reads: the envelope records the
/// build that wrote it.
#[must_use]
pub fn build_version() -> String {
    env!("CARGO_PKG_VERSION").to_owned()
}

/// Seconds since the Unix epoch on the shell clock.
///
/// Zero when the clock is unavailable; diagnostics timestamps are
/// informational, never engine input.
#[must_use]
#[allow(clippy::missing_const_for_fn, reason = "calls SystemTime::now")]
pub fn wall_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Journal path for a save: `<save>.journal.jsonl` (`data/society.json` →
/// `data/society.json.journal.jsonl`).
/// Bytes retained across the journal head and every rotated segment.
#[must_use]
pub fn journal_bytes(save_path: &Path) -> u64 {
    let head = journal_path(save_path);
    let mut total = fs::metadata(&head).map_or(0, |m| m.len());
    for segment in rotated_segments(&head) {
        total += fs::metadata(segment).map_or(0, |m| m.len());
    }
    total
}

#[must_use]
pub fn journal_path(save_path: &Path) -> PathBuf {
    sibling_suffixed(save_path, "journal.jsonl")
}

/// Audit path for a save: `<save>.diagnostics.jsonl`.
#[must_use]
pub fn audit_path(save_path: &Path) -> PathBuf {
    sibling_suffixed(save_path, "diagnostics.jsonl")
}

fn sibling_suffixed(save_path: &Path, suffix: &str) -> PathBuf {
    let mut name = save_path.file_name().unwrap_or_default().to_os_string();
    name.push(".");
    name.push(suffix);
    save_path.with_file_name(name)
}

/// Append one committed turn to the journal, fsynced before return.
///
/// A process crash can therefore lose at most the turns after the last
/// completed write. Rotation keeps the head segment under
/// [`JOURNAL_ROTATE_BYTES`]; the directory entries the renames create are not
/// fsynced, so power loss can still void a freshly rotated segment.
///
/// # Errors
///
/// Returns an IO error string when the journal cannot be written.
pub fn append_turn(
    save_path: &Path,
    seed: u64,
    record: &TurnRecord,
    build: &str,
    save_version: u32,
) -> Result<(), String> {
    append_turn_context(
        save_path,
        seed,
        record,
        build,
        save_version,
        Context::default(),
    )
}

/// Append a turn with process, village and operation correlation.
///
/// # Errors
/// Returns a storage error if evidence cannot be retained.
pub fn append_turn_context(
    save_path: &Path,
    seed: u64,
    record: &TurnRecord,
    build: &str,
    save_version: u32,
    context: Context,
) -> Result<(), String> {
    let entry = JournalWrite {
        context,
        journal_version: JOURNAL_VERSION,
        build,
        save_version,
        seed,
        turn: record.turn,
        day: record.day,
        wall_time: wall_now(),
        record,
    };
    append_jsonl(
        &journal_path(save_path),
        &entry,
        JOURNAL_ROTATE_BYTES,
        "journal",
    )
}

/// Append one observer/shell event to the audit log.
///
/// # Errors
///
/// Returns an IO error string when the audit log cannot be written.
pub fn append_audit(
    save_path: &Path,
    action: &str,
    turn: u64,
    detail: Value,
) -> Result<(), String> {
    append_audit_context(
        save_path,
        action,
        turn,
        detail,
        Context {
            session_id: crate::telemetry::session_id(),
            source_id: env!("SOCIETY_SOURCE_ID").into(),
            operation_id: Some(
                crate::telemetry::OPERATION
                    .try_with(Clone::clone)
                    .unwrap_or_else(|_| crate::telemetry::operation_id()),
            ),
            ..Default::default()
        },
    )
}

/// Append a shell event with correlation.
///
/// # Errors
/// Returns a storage error if evidence cannot be retained.
pub fn append_audit_context(
    save_path: &Path,
    action: &str,
    turn: u64,
    detail: Value,
    context: Context,
) -> Result<(), String> {
    let entry = AuditEntry {
        context,
        wall_time: wall_now(),
        action: action.into(),
        build: build_version(),
        turn,
        detail,
    };
    append_jsonl(
        &audit_path(save_path),
        &entry,
        AUDIT_ROTATE_BYTES,
        "diagnostics",
    )
}

/// Retain adjacent audit rows with a single durability barrier.
pub(crate) fn append_audit_batch<const N: usize>(
    save_path: &Path,
    rows: [(&str, u64, Value); N],
    context: &Context,
) -> Result<(), String> {
    let entries = rows.map(|(action, turn, detail)| AuditEntry {
        context: context.clone(),
        wall_time: wall_now(),
        action: action.into(),
        build: build_version(),
        turn,
        detail,
    });
    append_jsonl_rows(
        &audit_path(save_path),
        &entries,
        AUDIT_ROTATE_BYTES,
        "diagnostics",
    )
}

/// Read journal entries back, oldest first.
///
/// Applies `since_turn` and `limit` exactly like `/log` does. The head
/// segment and every rotated segment are merged by turn order; corrupt lines
/// are counted and skipped, never fatal.
///
/// Returns `(entries, corrupt_lines)`.
#[must_use]
pub fn read_journal(save_path: &Path, since_turn: u64, limit: usize) -> (Vec<JournalEntry>, usize) {
    let evidence = scan_journal(save_path, since_turn, limit);
    (
        evidence.entries,
        evidence.corrupt_lines + evidence.read_errors,
    )
}

/// Filters apply before the retained result limit. Epoch seconds are inclusive.
#[derive(Debug, Default)]
pub struct Filter {
    pub since_time: Option<u64>,
    pub until_time: Option<u64>,
    pub world_id: Option<String>,
    pub operation_id: Option<String>,
    pub session_id: Option<String>,
}

/// Query-string filters arrive as text, and `#[serde(flatten)]` buffers every
/// value as a string before this type sees it, so a derived `Option<u64>`
/// field can never parse. Accept both the buffered text and a real JSON number
/// (the offline reader and tests pass numbers), and ignore keys that belong to
/// the surrounding query struct.
impl<'de> Deserialize<'de> for Filter {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct FilterVisitor;

        impl<'de> serde::de::Visitor<'de> for FilterVisitor {
            type Value = Filter;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("evidence filters")
            }

            fn visit_map<A>(self, mut map: A) -> Result<Filter, A::Error>
            where
                A: serde::de::MapAccess<'de>,
            {
                let mut filter = Filter::default();
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "since_time" => {
                            filter.since_time = epoch(&key, map.next_value::<Value>()?)?;
                        },
                        "until_time" => {
                            filter.until_time = epoch(&key, map.next_value::<Value>()?)?;
                        },
                        "world_id" => filter.world_id = text(map.next_value()?),
                        "operation_id" => filter.operation_id = text(map.next_value()?),
                        "session_id" => filter.session_id = text(map.next_value()?),
                        _ => {
                            map.next_value::<serde::de::IgnoredAny>()?;
                        },
                    }
                }
                Ok(filter)
            }
        }

        deserializer.deserialize_map(FilterVisitor)
    }
}

fn epoch<E: serde::de::Error>(key: &str, value: Value) -> Result<Option<u64>, E> {
    let invalid = || E::custom(format!("{key} must be epoch seconds as an integer"));
    match value {
        Value::Null => Ok(None),
        Value::Number(n) => n.as_u64().map(Some).ok_or_else(invalid),
        Value::String(s) if s.trim().is_empty() => Ok(None),
        Value::String(s) => s.trim().parse().map(Some).map_err(|error| {
            let _ = error;
            invalid()
        }),
        _ => Err(invalid()),
    }
}

/// An empty identity query is the absence of a filter, not a request for
/// contextless legacy rows: a script that defaults a variable to `""` must not
/// silently invert the selection.
fn text(value: Option<String>) -> Option<String> {
    value.filter(|v| !v.trim().is_empty())
}

impl Filter {
    /// Whether this filter selects every retained row. Time and identity
    /// filters cannot be applied to in-memory turns, so callers that merge such
    /// turns must treat a non-empty filter as opt-out.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.since_time.is_none()
            && self.until_time.is_none()
            && self.world_id.is_none()
            && self.operation_id.is_none()
            && self.session_id.is_none()
    }

    fn matches(&self, time: u64, c: &Context) -> bool {
        self.since_time.is_none_or(|t| time >= t)
            && self.until_time.is_none_or(|t| time <= t)
            && self
                .world_id
                .as_deref()
                .filter(|id| !id.is_empty())
                .is_none_or(|id| id == c.world_id)
            && self
                .operation_id
                .as_deref()
                .filter(|id| !id.is_empty())
                .is_none_or(|id| c.operation_id.as_deref() == Some(id))
            && self
                .session_id
                .as_deref()
                .filter(|id| !id.is_empty())
                .is_none_or(|id| id == c.session_id)
    }
}

#[must_use]
pub fn query_journal(
    save: &Path,
    since: u64,
    limit: usize,
    filter: &Filter,
) -> Evidence<JournalEntry> {
    scan(&journal_path(save), limit, |e: &JournalEntry| {
        e.turn >= since && filter.matches(e.wall_time, &e.context)
    })
}

#[must_use]
pub fn query_audit(save: &Path, limit: usize, filter: &Filter) -> Evidence<AuditEntry> {
    scan(&audit_path(save), limit, |e: &AuditEntry| {
        filter.matches(e.wall_time, &e.context)
    })
}

/// Evidence quality is separate from absence of matching rows.
#[derive(Debug, Serialize)]
pub struct Evidence<T> {
    pub entries: Vec<T>,
    pub corrupt_lines: usize,
    pub read_errors: usize,
    pub head_missing: bool,
    pub truncated: bool,
    pub files_read: usize,
}

#[must_use]
pub fn scan_journal(save: &Path, since: u64, limit: usize) -> Evidence<JournalEntry> {
    scan(&journal_path(save), limit, |e: &JournalEntry| {
        e.turn >= since
    })
}

#[must_use]
pub fn scan_audit(save: &Path, limit: usize) -> Evidence<AuditEntry> {
    scan(&audit_path(save), limit, |_| true)
}

#[must_use]
pub fn read_audit(save: &Path, limit: usize) -> (Vec<AuditEntry>, usize) {
    let evidence = scan_audit(save, limit);
    (
        evidence.entries,
        evidence.corrupt_lines + evidence.read_errors,
    )
}

fn scan<T: serde::de::DeserializeOwned>(
    head: &Path,
    limit: usize,
    include: impl Fn(&T) -> bool,
) -> Evidence<T> {
    let Retained { tail, reads } = scan_retained(head, limit, include);
    Evidence {
        entries: tail.entries.into_iter().map(|(entry, _)| entry).collect(),
        corrupt_lines: reads.corrupt_lines,
        read_errors: reads.read_errors,
        head_missing: reads.head_missing,
        truncated: tail.truncated,
        files_read: reads.files_read,
    }
}

struct Retained<T> {
    tail: Tail<T>,
    reads: ReadStats,
}

/// A suffix bounded by both the number of entries and their original bytes.
struct Tail<T> {
    entries: VecDeque<(T, usize)>,
    bytes: usize,
    truncated: bool,
}

impl<T> Tail<T> {
    const fn new() -> Self {
        Self {
            entries: VecDeque::new(),
            bytes: 0,
            truncated: false,
        }
    }

    fn push(&mut self, entry: T, size: usize, limit: usize) {
        self.bytes += size;
        self.entries.push_back((entry, size));
        while self.entries.len() > limit || self.bytes > MAX_RESULT_BYTES {
            if let Some((_, size)) = self.entries.pop_front() {
                self.bytes -= size;
            }
            self.truncated = true;
        }
    }
}

fn scan_retained<T: serde::de::DeserializeOwned>(
    head: &Path,
    limit: usize,
    include: impl Fn(&T) -> bool,
) -> Retained<T> {
    let limit = limit.min(MAX_QUERY_ENTRIES);
    let mut tail = Tail::new();
    let reads = read_segments(head, |file, length, line| {
        read_lines(file, length, line, |bytes| {
            match serde_json::from_slice::<T>(bytes) {
                Ok(entry) if include(&entry) => tail.push(entry, bytes.len(), limit),
                Ok(_) => {},
                Err(_) => return Line::Corrupt,
            }
            Line::Parsed
        })
    });
    Retained { tail, reads }
}

/// What [`read_segments`] saw of the store itself, separate from any rows it
/// parsed: absence and damage that a caller must not read as an empty answer.
#[derive(Debug, Default, Clone, Copy)]
struct ReadStats {
    corrupt_lines: usize,
    read_errors: usize,
    head_missing: bool,
    files_read: usize,
    bytes: u64,
}

impl ReadStats {
    fn open(&mut self, path: &Path, head: &Path) -> Option<fs::File> {
        match fs::File::open(path) {
            Ok(file) => {
                self.files_read += 1;
                Some(file)
            },
            Err(error) => {
                if path == head && error.kind() == std::io::ErrorKind::NotFound {
                    self.head_missing = true;
                } else {
                    self.read_errors += 1;
                }
                None
            },
        }
    }

    const fn merge(&mut self, file: Self) {
        self.read_errors += file.read_errors;
        self.corrupt_lines += file.corrupt_lines;
    }
}

/// What a caller wants done with one line.
enum Line {
    /// A row of the stream, or a line the caller chose to ignore.
    Parsed,
    /// Not a row of this stream; counted against the store's quality.
    Corrupt,
}

/// Open the head and its rotated segments in retained order, oldest first.
fn read_segments(
    head: &Path,
    mut read: impl FnMut(&fs::File, Option<u64>, &mut Vec<u8>) -> ReadStats,
) -> ReadStats {
    // Keep the previous single-scan bound on allocations and open handles.
    let _reader = READ_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let writer = FILE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut stats = ReadStats::default();
    let parent = head
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if let Err(e) = fs::read_dir(parent) {
        if e.kind() != std::io::ErrorKind::NotFound {
            stats.read_errors += 1;
        }
    }
    let mut paths = rotated_segments(head);
    paths.push(head.to_path_buf());
    let mut line = Vec::new();
    #[cfg(unix)]
    if let Some((segments, mut snapshot)) = pin_segments(&paths, head, stats) {
        // Append cannot alter the captured prefix and renames/unlinks leave
        // Unix file handles valid. No writer needs to wait for JSON parsing.
        drop(writer);
        for (file, length) in segments {
            snapshot.merge(read(&file, Some(length), &mut line));
        }
        return snapshot;
    }

    // Preserve streaming for nonregular files, legacy windows with many
    // segments, and systems where open files may prevent retention rotation.
    for path in paths {
        stats.bytes += fs::metadata(&path).map_or(0, |meta| meta.len());
        if let Some(file) = stats.open(&path, head) {
            stats.merge(read(&file, None, &mut line));
        }
    }
    drop(writer);
    stats
}

#[cfg(unix)]
fn pin_segments(
    paths: &[PathBuf],
    head: &Path,
    mut stats: ReadStats,
) -> Option<(Vec<(fs::File, u64)>, ReadStats)> {
    if paths.len() > RETAINED_SEGMENTS as usize + 1 {
        return None;
    }
    let mut segments = Vec::with_capacity(paths.len());
    for path in paths {
        let length = match fs::metadata(path) {
            Ok(meta) if meta.is_file() && meta.len() > 0 => meta.len(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
            // Some zero-length virtual files can still return data.
            _ => return None,
        };
        if let Some(file) = stats.open(path, head) {
            let meta = file.metadata().ok()?;
            if !meta.is_file() || meta.len() == 0 {
                return None;
            }
            segments.push((file, meta.len()));
            stats.bytes += meta.len();
        } else {
            stats.bytes += length;
        }
    }
    Some((segments, stats))
}

/// One line buffer serves every segment. Oversized lines count as corrupt
/// without retaining the rest of the line.
fn read_lines(
    file: &fs::File,
    length: Option<u64>,
    line: &mut Vec<u8>,
    mut on_line: impl FnMut(&[u8]) -> Line,
) -> ReadStats {
    let mut stats = ReadStats::default();
    let mut reader = std::io::BufReader::new(file.take(length.unwrap_or(u64::MAX)));
    loop {
        line.clear();
        match reader
            .by_ref()
            .take(MAX_LINE_BYTES + 1)
            .read_until(b'\n', line)
        {
            Ok(0) => break,
            Err(_) => {
                stats.read_errors += 1;
                break;
            },
            Ok(_) => {},
        }
        if line.len() as u64 > MAX_LINE_BYTES {
            stats.corrupt_lines += 1;
            if line.last() != Some(&b'\n') && discard_line(&mut reader).is_err() {
                stats.read_errors += 1;
                break;
            }
            continue;
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        match on_line(line) {
            Line::Parsed => {},
            Line::Corrupt => stats.corrupt_lines += 1,
        }
    }
    stats
}

fn discard_line(reader: &mut impl std::io::BufRead) -> std::io::Result<()> {
    loop {
        let bytes = reader.fill_buf()?;
        if bytes.is_empty() {
            return Ok(());
        }
        let newline = bytes.iter().position(|b| *b == b'\n');
        let n = newline.map_or(bytes.len(), |n| n + 1);
        reader.consume(n);
        if newline.is_some() {
            return Ok(());
        }
    }
}

/// Summarise an inject request for the audit log: kind, target and the
/// submitted word when the kind was rejected, never
/// observer prose.
#[must_use]
pub fn inject_summary(
    kind: &str,
    target: Option<&str>,
    to: Option<&str>,
    place: Option<&str>,
) -> Value {
    let (kind, submitted) = match kind {
        "whisper" | "gift" | "weather" | "rumor" | "feast" | "oath" | "goal" => (kind, None),
        // A rejected typo is still something an observer did; keep the word
        // they sent, bounded, so the audit can answer what was attempted.
        other => ("unknown", Some(bounded_word(other))),
    };
    let mut summary = json!({
        "kind": kind,
        "target": target,
        "to": to,
        "place": place,
    });
    if let Some(submitted) = submitted.filter(|word| !word.is_empty()) {
        summary["submitted_kind"] = Value::from(submitted);
    }
    summary
}

/// The observable word an observer sent, capped to a short printable run.
fn bounded_word(raw: &str) -> String {
    raw.chars()
        .filter(char::is_ascii_graphic)
        .take(24)
        .collect()
}

/// Compare selected journal records against the current pure founding engine.
///
/// Does not replay observer inputs, desktop civic systems or historical builds.
/// A match covers only `compare_records` fields, not historical world equality.
/// Mixed village identities and excessive replay work are rejected explicitly.
#[must_use]
pub fn verify_journal(entries: &[JournalEntry]) -> Option<VerifyDivergence> {
    if entries.is_empty() {
        return None;
    }
    if entries
        .iter()
        .any(|e| e.seed != entries[0].seed || e.context.world_id != entries[0].context.world_id)
    {
        return Some(VerifyDivergence {
            turn: entries[0].turn,
            reason: "mixed villages: select one world_id".into(),
        });
    }
    if entries.windows(2).any(|pair| pair[0].turn >= pair[1].turn) {
        return Some(VerifyDivergence {
            turn: entries[0].turn,
            reason: "journal entries are not in ascending turn order".into(),
        });
    }
    if entries
        .iter()
        .map(|e| e.turn)
        .max()
        .is_some_and(|t| t > 10_000)
    {
        return Some(VerifyDivergence {
            turn: entries[0].turn,
            reason: "replay budget exceeded (10000 turns)".into(),
        });
    }
    let seed = entries[0].seed;
    let mut w = society_sim::World::founding(seed);
    // Fast-forward: the slice may start past turn 0 only if the world it was
    // read from had already run there. Replaying from founding still reaches
    // the same states deterministically, so step until the slice's first turn.
    let first = entries[0].turn;
    for _ in 0..first {
        if society_sim::turn::step(&mut w).is_err() {
            return Some(VerifyDivergence {
                turn: w.turn,
                reason: "replay halted before the slice".into(),
            });
        }
    }
    for e in entries {
        if w.turn != e.turn {
            return Some(VerifyDivergence {
                turn: e.turn,
                reason: format!("replay at turn {} but journal at {}", w.turn, e.turn),
            });
        }
        let rec = match society_sim::turn::step(&mut w) {
            Ok(r) => r,
            Err(reason) => {
                return Some(VerifyDivergence {
                    turn: e.turn,
                    reason: format!("replay halted: {reason}"),
                });
            },
        };
        if let Some(reason) = compare_records(&rec, &e.record) {
            return Some(VerifyDivergence {
                turn: e.turn,
                reason,
            });
        }
    }
    None
}

/// Where a replay stopped matching its journal.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VerifyDivergence {
    pub turn: u64,
    pub reason: String,
}

/// Field-by-field comparison of two committed turn records.
///
/// The compared fields are the engine's observable contract: the turn and day
/// counters, roster, actions, lines, verdicts, motives, births and the summary
/// counts. Informational and not compared: `decision_id`, `event_range`,
/// `factors`, and the derived/decision-side fields (`note`, `register`,
/// `dilemma`, `intensity`, `confidence`, `rejected`, `job`) whose floats and
/// candidate lists are not part of the committed outcome contract.
#[must_use]
pub fn compare_records(a: &TurnRecord, b: &TurnRecord) -> Option<String> {
    if a.turn != b.turn {
        return Some(format!("turn {} vs {}", a.turn, b.turn));
    }
    if a.day != b.day {
        return Some(format!("turn {}: day {} vs {}", a.turn, a.day, b.day));
    }
    if a.agents.len() != b.agents.len() {
        return Some(format!(
            "turn {}: {} agents vs {}",
            a.turn,
            a.agents.len(),
            b.agents.len()
        ));
    }
    for (x, y) in a.agents.iter().zip(b.agents.iter()) {
        if x.name != y.name {
            return Some(format!("turn {}: {} vs {}", a.turn, x.name, y.name));
        }
        for (field, xv, yv) in [
            ("action", x.action.as_str(), y.action.as_str()),
            ("say", x.say.as_str(), y.say.as_str()),
            ("why", x.why.as_str(), y.why.as_str()),
            ("social", x.social.as_str(), y.social.as_str()),
        ] {
            if xv != yv {
                return Some(format!(
                    "turn {} {}: {field} {xv:?} vs {yv:?}",
                    a.turn, x.name
                ));
            }
        }
        if x.accepted != y.accepted
            || x.addressee != y.addressee
            || x.grounded != y.grounded
            || x.lie != y.lie
        {
            return Some(format!("turn {} {}: outcome differs", a.turn, x.name));
        }
    }
    if a.births.len() != b.births.len() {
        return Some(format!(
            "turn {}: {} births vs {}",
            a.turn,
            a.births.len(),
            b.births.len()
        ));
    }
    for (x, y) in a.births.iter().zip(b.births.iter()) {
        if x.child != y.child
            || x.parents != y.parents
            || x.generation != y.generation
            || x.place != y.place
        {
            return Some(format!("turn {}: birth of {} differs", a.turn, x.child));
        }
    }
    if a.summary != b.summary {
        return Some(format!("turn {}: summary differs", a.turn));
    }
    None
}

#[cfg(test)]
mod tests;
