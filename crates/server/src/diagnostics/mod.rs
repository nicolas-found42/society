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

fn append_jsonl<T: Serialize>(
    path: &Path,
    value: &T,
    rotate_bytes: u64,
    stem: &str,
) -> Result<(), String> {
    append_jsonl_rows(path, std::slice::from_ref(value), rotate_bytes, stem)
}

fn append_jsonl_rows<T: Serialize>(
    path: &Path,
    rows: &[T],
    rotate_bytes: u64,
    stem: &str,
) -> Result<(), String> {
    let mut bytes = FILE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    bytes.clear();
    let result = (|| {
        encode_jsonl_rows(&mut bytes, rows, stem)?;
        let append_error = |e| format!("{stem} append {}: {e}", path.display());
        let head = open_append(path);
        let full = match &head {
            Ok((_, len)) => *len >= rotate_bytes,
            // A full head can be renamed even if it cannot be written.
            Err(_) => fs::metadata(path).is_ok_and(|meta| meta.len() >= rotate_bytes),
        };
        let (file, len) = if full {
            drop(head);
            rotate_segments(path, stem).map_err(|e| e.to_string())?;
            open_append(path)
        } else {
            head
        }
        .map_err(append_error)?;
        append_synced(file, len, &bytes).map_err(append_error)
    })();
    if bytes.capacity() > RETAINED_APPEND_CAPACITY {
        *bytes = Vec::new();
    }
    result
}

fn encode_jsonl_rows<T: Serialize>(
    bytes: &mut Vec<u8>,
    rows: &[T],
    stem: &str,
) -> Result<(), String> {
    for row in rows {
        let prior_len = bytes.len();
        serde_json::to_writer(&mut *bytes, row).map_err(|e| e.to_string())?;
        if (bytes.len() - prior_len) as u64 >= MAX_LINE_BYTES {
            return Err(format!("{stem} entry exceeds evidence limit"));
        }
        bytes.push(b'\n');
    }
    Ok(())
}

fn open_append(path: &Path) -> std::io::Result<(fs::File, u64)> {
    let mut options = fs::OpenOptions::new();
    // Measure and inspect the same file that will receive the append.
    options.create(true).read(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let file = match options.open(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) else {
                return Err(error);
            };
            fs::create_dir_all(dir)?;
            options.open(path)?
        },
        result => result?,
    };
    let len = file.metadata()?.len();
    Ok((file, len))
}

fn append_synced(mut file: fs::File, len: u64, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    // One damaged line must not consume the following successful write.
    if tail_byte(&mut file, len)? != b'\n' {
        file.write_all(b"\n")?;
    }
    file.write_all(bytes)?;
    file.flush()?;
    file.sync_all()
}

fn tail_byte(file: &mut fs::File, len: u64) -> std::io::Result<u8> {
    use std::io::{Read as _, Seek as _, SeekFrom};

    if len == 0 {
        return Ok(b'\n');
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt as _;
        let mut tail = [0; 2];
        // One byte confirms the observed end. If the file grew or shrank,
        // take the end again instead of using the stale offset.
        match file.read_at(&mut tail, len - 1) {
            Ok(1) => return Ok(tail[0]),
            Ok(_) => (),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => (),
            Err(error) => return Err(error),
        }
    }
    match file.seek(SeekFrom::End(-1)) {
        Ok(_) => {
            let mut last = [0];
            file.read_exact(&mut last)?;
            Ok(last[0])
        },
        Err(_) if file.metadata()?.len() == 0 => Ok(b'\n'),
        Err(error) => Err(error),
    }
}

/// Remove one log path, whatever a foreign writer left there. A directory can be
/// renamed but never removed by [`fs::remove_file`], so it would otherwise climb
/// the slots and wedge every append.
fn retire(path: &Path) -> std::io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn rotate_segments(path: &Path, stem: &str) -> std::io::Result<()> {
    let oldest = segment_path(path, stem, RETAINED_SEGMENTS);
    let parked = slot_path(path, stem, "parked");
    // Clear foreign directories before any rename: they read as segments and
    // would be shifted into the retained slots untouched.
    for slot in rotated_segments(path)
        .into_iter()
        .chain(std::iter::once(parked.clone()))
    {
        if slot.is_dir() {
            retire(&slot)?;
        }
    }
    // A rotation that failed after parking left the segment aside; put it back
    // so a retry does not retire retained evidence it never replaced.
    if parked.exists() {
        if oldest.exists() {
            retire(&parked)?;
        } else {
            fs::rename(&parked, &oldest)?;
        }
    }
    // Older installations could hold more segments than the retained count.
    for old in rotated_segments(path) {
        if segment_number(path, &old).is_some_and(|n| n > RETAINED_SEGMENTS) {
            retire(&old)?;
        }
    }
    // Free the oldest slot by renaming, not deleting: a rename chain that
    // fails partway can then put every segment back.
    let parked_ok = if oldest.exists() {
        fs::rename(&oldest, &parked)?;
        true
    } else {
        false
    };
    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    let shift = (|| {
        for n in (1..RETAINED_SEGMENTS).rev() {
            let old = segment_path(path, stem, n);
            if old.exists() {
                let next = segment_path(path, stem, n + 1);
                fs::rename(&old, &next)?;
                moved.push((old, next));
            }
        }
        let head = segment_path(path, stem, 1);
        fs::rename(path, &head)?;
        moved.push((path.to_path_buf(), head));
        Ok(())
    })();
    match shift {
        Ok(()) => {
            // The head has moved, so the record still has to be appended even
            // if this cleanup fails; the next rotation retires the leftover.
            if parked_ok {
                let _ = retire(&parked);
            }
            Ok(())
        },
        Err(error) => {
            unwind(&moved);
            if parked_ok && !oldest.exists() {
                let _ = fs::rename(&parked, &oldest);
            }
            Err(error)
        },
    }
}

/// One slot beside the head: `{save}.{stem}.{slot}.jsonl`.
///
/// The slot name is derived from the head's own name bytes, so a save whose
/// name is not UTF-8 writes and discovers segments under exactly that name
/// instead of a lossy rendering another save could also claim.
fn slot_path(path: &Path, stem: &str, slot: &str) -> PathBuf {
    slot_name(path, stem, slot).map_or_else(
        || path.with_file_name(format!("{stem}.{slot}.jsonl")),
        |name| path.with_file_name(name),
    )
}

#[cfg(unix)]
fn slot_name(head: &Path, stem: &str, slot: &str) -> Option<std::ffi::OsString> {
    use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
    let name = head.file_name()?.as_bytes();
    let suffix = format!("{stem}.jsonl");
    let prefix = name.strip_suffix(suffix.as_bytes())?;
    let mut bytes = prefix.to_vec();
    bytes.extend_from_slice(format!("{stem}.{slot}.jsonl").as_bytes());
    Some(std::ffi::OsString::from_vec(bytes))
}

#[cfg(not(unix))]
fn slot_name(head: &Path, stem: &str, slot: &str) -> Option<std::ffi::OsString> {
    let name = head.file_name()?.to_string_lossy();
    let suffix = format!("{stem}.jsonl");
    let prefix = name.strip_suffix(&suffix)?;
    Some(std::ffi::OsString::from(format!(
        "{prefix}{stem}.{slot}.jsonl"
    )))
}

/// Put every rename a failed rotation made back, newest first.
fn unwind(moved: &[(PathBuf, PathBuf)]) {
    for (old, next) in moved.iter().rev() {
        let _ = fs::rename(next, old);
    }
}

fn segment_path(path: &Path, stem: &str, n: u32) -> PathBuf {
    slot_path(path, stem, &n.to_string())
}

#[cfg(unix)]
fn segment_number(head: &Path, candidate: &Path) -> Option<u32> {
    use std::os::unix::ffi::OsStrExt as _;
    let head_name = head.file_name()?.as_bytes();
    let head_name = head_name.strip_suffix(b".jsonl")?;
    let candidate_name = candidate.file_name()?.as_bytes();
    let rest = candidate_name.strip_prefix(head_name)?.strip_prefix(b".")?;
    let digits = rest.strip_suffix(b".jsonl")?;
    if digits.is_empty() || (digits.len() > 1 && digits[0] == b'0') {
        return None;
    }
    std::str::from_utf8(digits).ok()?.parse().ok()
}

#[cfg(not(unix))]
fn segment_number(head: &Path, candidate: &Path) -> Option<u32> {
    let head_name = head.file_name()?.to_string_lossy();
    let head_name = head_name.strip_suffix(".jsonl")?;
    let candidate_name = candidate.file_name()?.to_str()?;
    let rest = candidate_name.strip_prefix(head_name)?.strip_prefix('.')?;
    let digits = rest.strip_suffix(".jsonl")?;
    if digits.is_empty() || (digits.len() > 1 && digits.starts_with('0')) {
        return None;
    }
    digits.parse().ok()
}

fn rotated_segments(head: &Path) -> Vec<PathBuf> {
    let dir = head
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<_> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| segment_number(head, p).is_some())
        .collect();
    out.sort_by_key(|p| std::cmp::Reverse(segment_number(head, p)));
    out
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
mod tests {
    use super::*;

    fn tmp(prefix: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("society-diag-{}-{}", std::process::id(), prefix));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn rec(turn: u64) -> TurnRecord {
        TurnRecord {
            turn,
            day: turn / 12,
            agents: Vec::new(),
            births: Vec::new(),
            summary: society_sim::turn::TurnSummary::default(),
        }
    }

    #[test]
    fn borrowed_journal_writer_preserves_the_owned_wire_bytes() {
        let dir = tmp("borrowed-entry-bytes");
        let save = dir.join("v.json");
        let mut world = society_sim::World::founding(7);
        let mut record = society_sim::step(&mut world).unwrap();
        record.agents[0].intensity = Some(-0.0);
        record.agents[0].confidence = Some(f32::from_bits(1));
        let context = Context {
            session_id: "test-session".into(),
            operation_id: Some("test-operation".into()),
            ..Context::default()
        };
        append_turn_context(&save, 7, &record, "test-build", 2, context.clone()).unwrap();
        let written = fs::read(journal_path(&save)).unwrap();
        let read: JournalEntry = serde_json::from_slice(&written).unwrap();
        let mut expected = serde_json::to_vec(&JournalEntry {
            context,
            journal_version: JOURNAL_VERSION,
            build: "test-build".into(),
            save_version: 2,
            seed: 7,
            turn: record.turn,
            day: record.day,
            wall_time: read.wall_time,
            record,
        })
        .unwrap();
        expected.push(b'\n');
        assert_eq!(written, expected);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn append_buffer_stays_bounded_and_recovers_after_a_failed_batch() {
        let dir = tmp("failed-append-buffer");
        let save = dir.join("v.json");
        let context = Context::default();
        append_audit(
            &save,
            "valid_large_row",
            0,
            json!("x".repeat(RETAINED_APPEND_CAPACITY + 128)),
        )
        .unwrap();
        assert!(FILE_LOCK.lock().unwrap().capacity() <= RETAINED_APPEND_CAPACITY);
        let before = fs::read(audit_path(&save)).unwrap();
        let error = append_audit_batch(
            &save,
            [
                ("first_row_of_failed_batch", 1, json!({})),
                (
                    "oversized_row",
                    1,
                    json!("x".repeat(usize::try_from(MAX_LINE_BYTES).unwrap())),
                ),
            ],
            &context,
        )
        .unwrap_err();
        assert_eq!(error, "diagnostics entry exceeds evidence limit");
        assert!(FILE_LOCK.lock().unwrap().capacity() <= RETAINED_APPEND_CAPACITY);
        assert_eq!(fs::read(audit_path(&save)).unwrap(), before);

        append_turn(&save, 7, &rec(1), "test", 2).unwrap();
        append_audit(&save, "after_failure", 2, json!({"saved": true})).unwrap();
        let audit = scan_audit(&save, 10);
        assert_eq!(audit.corrupt_lines, 0);
        assert_eq!(
            audit
                .entries
                .iter()
                .map(|row| row.action.as_str())
                .collect::<Vec<_>>(),
            ["valid_large_row", "after_failure"]
        );
        let journal = scan_journal(&save, 0, 10);
        assert_eq!(journal.corrupt_lines, 0);
        assert_eq!(journal.entries.len(), 1);
        assert_eq!(journal.entries[0].record.turn, 1);
        fs::remove_dir_all(dir).unwrap();
    }

    /// A save name that is not UTF-8 must still name its own segments; matching
    /// on `to_str` returned `None` and silently narrowed history to the head.
    #[cfg(unix)]
    #[test]
    fn segment_number_matches_a_non_utf8_save_name() {
        use std::os::unix::ffi::OsStrExt as _;
        let head = Path::new(std::ffi::OsStr::from_bytes(b"v\xff.json.journal.jsonl"));
        let segment = Path::new(std::ffi::OsStr::from_bytes(b"v\xff.json.journal.2.jsonl"));
        assert_eq!(segment_number(head, segment), Some(2));
        let unrelated = Path::new(std::ffi::OsStr::from_bytes(b"notes.2.jsonl"));
        assert_eq!(segment_number(head, unrelated), None);
    }

    /// A directory where a segment belongs must not wedge rotation: it can be
    /// renamed but never removed by `remove_file`, so it would climb the slots and
    /// fail every append once it reached the parked path.
    #[test]
    fn rotation_retires_a_foreign_directory_in_a_slot_and_at_the_park() {
        let dir = tmp("rotation-directory");
        let save = dir.join("v.json");
        let head = journal_path(&save);
        let two = segment_path(&head, "journal", 2);
        let parked = slot_path(&head, "journal", "parked");
        fs::create_dir_all(two.join("nested")).unwrap();
        fs::write(two.join("nested/notes.txt"), b"foreign\n").unwrap();
        fs::create_dir_all(parked.join("nested")).unwrap();
        append_turn(&save, 7, &rec(0), "test", 1).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&head)
            .unwrap()
            .set_len(JOURNAL_ROTATE_BYTES)
            .unwrap();
        append_turn(&save, 7, &rec(1), "test", 1).unwrap();
        assert!(!two.exists(), "the foreign directory must not be shifted");
        assert!(!parked.exists(), "the parked directory must be retired");
        assert!(segment_path(&head, "journal", 1).exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_full_read_only_head_rotates_before_the_append() {
        let dir = tmp("rotation-read-only-head");
        let head = journal_path(&dir.join("village.soc"));
        let previous = b"{\"turn\":1}\n";
        fs::write(&head, previous).unwrap();
        let original_permissions = fs::metadata(&head).unwrap().permissions();
        let mut read_only = original_permissions.clone();
        read_only.set_readonly(true);
        fs::set_permissions(&head, read_only).unwrap();

        if fs::OpenOptions::new().append(true).open(&head).is_err() {
            assert!(append_jsonl(&head, &json!({"turn": 2}), 1024, "journal").is_err());
        }
        let result = append_jsonl(&head, &json!({"turn": 2}), previous.len() as u64, "journal");
        let rotated = segment_path(&head, "journal", 1);
        fs::set_permissions(
            if rotated.exists() { &rotated } else { &head },
            original_permissions,
        )
        .unwrap();
        result.unwrap();
        assert_eq!(fs::read(&rotated).unwrap(), previous);
        assert_eq!(fs::read(&head).unwrap(), b"{\"turn\":2}\n");
        fs::remove_dir_all(dir).unwrap();
    }

    /// A padded slot name is a foreign artifact, like the server assumes when it
    /// only ever writes canonical decimals.
    #[test]
    fn segment_number_ignores_a_padded_slot_name() {
        let head = Path::new("journal.jsonl");
        assert_eq!(segment_number(head, Path::new("journal.2.jsonl")), Some(2));
        assert_eq!(segment_number(head, Path::new("journal.02.jsonl")), None);
        assert_eq!(segment_number(head, Path::new("journal.jsonl.jsonl")), None);
    }

    /// A rotation that fails after shifting puts every renamed segment back.
    #[test]
    fn a_failed_rotation_unwinds_its_renames() {
        let dir = tmp("rotation-unwind");
        let head = dir.join("journal.jsonl");
        let one = dir.join("journal.1.jsonl");
        let two = dir.join("journal.2.jsonl");
        let three = dir.join("journal.3.jsonl");
        let four = dir.join("journal.4.jsonl");
        // The state a half-done chain leaves: 3→4, 2→3 and 1→2 already ran.
        fs::write(&four, b"old3\n").unwrap();
        fs::write(&three, b"old2\n").unwrap();
        fs::write(&two, b"old1\n").unwrap();
        fs::write(&one, b"head\n").unwrap();
        unwind(&[
            (three.clone(), four.clone()),
            (two.clone(), three.clone()),
            (one.clone(), two.clone()),
        ]);
        assert_eq!(fs::read(&one).unwrap(), b"old1\n");
        assert_eq!(fs::read(two).unwrap(), b"old2\n");
        assert_eq!(fs::read(three).unwrap(), b"old3\n");
        assert!(!four.exists());
        assert!(!head.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn journal_bytes_count_every_retained_segment() {
        let dir = tmp("journal-bytes");
        let save = dir.join("v.json");
        let head = journal_path(&save);
        fs::write(&head, b"head\n").unwrap();
        fs::write(segment_path(&head, "journal", 1), b"one\n").unwrap();
        fs::write(segment_path(&head, "journal", 2), b"two\n").unwrap();
        assert_eq!(journal_bytes(&save), 5 + 4 + 4);
        fs::remove_dir_all(dir).unwrap();
    }

    /// A rotation that cannot rename must not delete what it was going to
    /// retire: the oldest segment stays until a rotation actually replaces it.
    #[cfg(unix)]
    #[test]
    fn failed_rotation_keeps_the_oldest_segment() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tmp("rotation-failure");
        let save = dir.join("v.json");
        let head = journal_path(&save);
        let oldest = segment_path(&head, "journal", RETAINED_SEGMENTS);
        fs::write(&oldest, b"oldest\n").unwrap();
        append_turn(&save, 7, &rec(0), "test", 1).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&head)
            .unwrap()
            .set_len(JOURNAL_ROTATE_BYTES)
            .unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o500)).unwrap();
        let error = append_turn(&save, 7, &rec(1), "test", 1);
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(
            error.is_err(),
            "a read-only directory must fail the rotation"
        );
        assert_eq!(fs::read(&oldest).unwrap(), b"oldest\n");
        assert!(head.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    /// A rotation interrupted after parking its oldest segment restores that
    /// segment on the retry instead of shedding an extra one.
    #[test]
    fn interrupted_rotation_restores_its_parked_segment() {
        let dir = tmp("rotation-parked");
        let save = dir.join("v.json");
        let head = journal_path(&save);
        for n in 1..=RETAINED_SEGMENTS {
            fs::write(segment_path(&head, "journal", n), format!("old{n}\n")).unwrap();
        }
        fs::write(slot_path(&head, "journal", "parked"), b"parked\n").unwrap();
        append_turn(&save, 7, &rec(0), "test", 1).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&head)
            .unwrap()
            .set_len(JOURNAL_ROTATE_BYTES)
            .unwrap();
        append_turn(&save, 7, &rec(1), "test", 1).unwrap();
        assert!(!slot_path(&head, "journal", "parked").exists());
        assert_eq!(
            rotated_segments(&head).len(),
            RETAINED_SEGMENTS as usize,
            "a rotation restores the parked segment before it retires one"
        );
        assert_eq!(
            fs::read(segment_path(&head, "journal", RETAINED_SEGMENTS)).unwrap(),
            b"old3\n"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    /// A save whose name is not UTF-8 writes and finds its own segments, and a
    /// UTF-8 twin spelled with U+FFFD cannot claim them.
    #[cfg(unix)]
    #[test]
    fn segments_are_matched_by_exact_name_bytes() {
        use std::os::unix::ffi::OsStrExt as _;
        let head = Path::new(std::ffi::OsStr::from_bytes(b"v\xff.json.journal.jsonl"));
        let own = slot_path(head, "journal", "2");
        assert_eq!(own.as_os_str().as_bytes(), b"v\xff.json.journal.2.jsonl");
        assert_eq!(segment_number(head, &own), Some(2));
        let twin = Path::new("v\u{fffd}.json.journal.2.jsonl");
        assert_eq!(segment_number(head, twin), None);
    }

    /// Whitespace is absence, matching the epoch rule, so a stray space cannot
    /// invert an identity filter into "legacy rows only".
    #[test]
    fn a_blank_identity_filter_is_no_filter() {
        let filter: Filter =
            serde_json::from_value(json!({"world_id": " ", "session_id": "\t"})).unwrap();
        assert!(filter.is_empty());
    }

    #[test]
    fn a_rejected_inject_keeps_the_submitted_word() {
        let summary = inject_summary("whispr", Some("Ada"), None, None);
        assert_eq!(summary["kind"], "unknown");
        assert_eq!(summary["submitted_kind"], "whispr");
        assert!(inject_summary("gift", Some("Ada"), None, None)
            .get("submitted_kind")
            .is_none());
    }

    #[test]
    fn compare_records_checks_the_day_counter() {
        let a = rec(3);
        let mut b = rec(3);
        b.day += 1;
        assert!(compare_records(&a, &b).is_some_and(|reason| reason.contains("day")));
    }

    #[test]
    fn verify_rejects_a_non_ascending_slice() {
        let entries: Vec<JournalEntry> = [0, 2, 1]
            .into_iter()
            .map(|turn| JournalEntry {
                context: Context::default(),
                journal_version: JOURNAL_VERSION,
                build: "test".into(),
                save_version: crate::persistence::SAVE_VERSION,
                seed: 7,
                turn,
                day: 0,
                wall_time: 0,
                record: rec(turn),
            })
            .collect();
        let divergence = verify_journal(&entries).unwrap();
        assert!(divergence.reason.contains("ascending"), "{divergence:?}");
    }

    /// `/health` reports the journal window without materialising its rows. The
    /// window, its oldest turn and the clipping flag must be exactly what the
    /// typed reader returns, or the two answers describe different stores.
    #[test]
    fn journal_growth_reports_the_typed_reader_s_window() {
        let dir = tmp("journal-growth");
        let save = dir.join("v.json");
        for turn in 0..40 {
            append_turn(&save, 7, &rec(turn), "test", 2).unwrap();
        }
        // A torn tail is damage the health report must still count.
        let path = journal_path(&save);
        let mut bytes = fs::read(&path).unwrap();
        bytes.extend_from_slice(b"{\"turn\": 41, ");
        fs::write(&path, &bytes).unwrap();

        for limit in [1, 5, 39, 100] {
            let typed = scan_journal(&save, 0, limit);
            let growth = journal_growth(&save, limit);
            assert_eq!(growth.turns, typed.entries.len(), "limit {limit}");
            assert_eq!(
                growth.oldest_turn,
                typed.entries.iter().map(|e| e.turn).min(),
                "limit {limit}"
            );
            assert_eq!(growth.truncated, typed.truncated, "limit {limit}");
            assert_eq!(growth.corrupt_lines, typed.corrupt_lines, "limit {limit}");
            assert_eq!(growth.files_read, typed.files_read, "limit {limit}");
            assert_eq!(growth.head_missing, typed.head_missing, "limit {limit}");
        }

        fs::remove_file(&path).unwrap();
        let absent = journal_growth(&save, 100);
        assert_eq!(absent.turns, 0);
        assert_eq!(absent.oldest_turn, None);
        assert!(absent.head_missing);
    }

    #[test]
    fn retained_readers_share_byte_limits_but_not_row_validation() {
        let dir = tmp("reader-byte-limits");
        let save = dir.join("v.json");
        let head = journal_path(&save);
        let mut bytes = Vec::new();
        for turn in 0..10 {
            let mut entry = JournalEntry {
                context: Context::default(),
                journal_version: JOURNAL_VERSION,
                build: String::new(),
                save_version: crate::persistence::SAVE_VERSION,
                seed: 7,
                turn,
                day: 0,
                wall_time: 0,
                record: rec(turn),
            };
            let unpadded = serde_json::to_vec(&entry).unwrap().len();
            entry.build = "x".repeat(usize::try_from(MAX_LINE_BYTES).unwrap() - unpadded - 1);
            bytes.extend_from_slice(&serde_json::to_vec(&entry).unwrap());
            bytes.push(b'\n');
        }
        fs::write(&head, bytes).unwrap();
        let typed = scan_journal(&save, 0, 100);
        let growth = journal_growth(&save, 100);
        assert_eq!(
            typed.entries.iter().map(|e| e.turn).collect::<Vec<_>>(),
            vec![2, 3, 4, 5, 6, 7, 8, 9]
        );
        assert!(typed.truncated);
        assert_eq!(typed.corrupt_lines, 0);
        assert_eq!(growth.turns, 8);
        assert_eq!(growth.oldest_turn, Some(2));
        assert!(growth.truncated);
        assert_eq!(growth.corrupt_lines, 0);
        let filtered = scan_journal(&save, 5, 100);
        assert_eq!(
            filtered.entries.iter().map(|e| e.turn).collect::<Vec<_>>(),
            vec![5, 6, 7, 8, 9]
        );
        assert!(!filtered.truncated);
        let empty = scan_journal(&save, 0, 0);
        assert!(empty.entries.is_empty());
        assert!(empty.truncated);
        let empty_growth = journal_growth(&save, 0);
        assert_eq!(empty_growth.turns, 0);
        assert_eq!(empty_growth.oldest_turn, None);
        assert!(empty_growth.truncated);
        // Health validates only a row's turn; history requires the full envelope.
        fs::write(&head, b"{\"turn\":5}\n{\"turn\":\"bad\"}\n").unwrap();
        let typed = scan_journal(&save, 0, 100);
        let growth = journal_growth(&save, 100);
        assert!(typed.entries.is_empty());
        assert_eq!(typed.corrupt_lines, 2);
        assert_eq!(growth.turns, 1);
        assert_eq!(growth.oldest_turn, Some(5));
        assert_eq!(growth.corrupt_lines, 1);
        assert_eq!(growth.files_read, 1);
        assert!(!growth.head_missing);
        assert_eq!(growth.read_errors, 0);
        fs::remove_dir_all(dir).unwrap();
    }

    /// The window spans rotated segments, so the growth reader has to walk them
    /// in the same order as the typed one and drop the same oldest rows.
    #[test]
    fn journal_growth_matches_the_typed_reader_across_rotated_segments() {
        let dir = tmp("journal-growth-rotated");
        let save = dir.join("v.json");
        let head = journal_path(&save);
        for (slot, turns) in [(1_u32, 0..3_u64), (2, 3..6)] {
            let path = slot_path(&head, "journal", &slot.to_string());
            let mut bytes = Vec::new();
            for turn in turns {
                bytes.extend_from_slice(
                    serde_json::to_string(&JournalEntry {
                        context: Context::default(),
                        journal_version: JOURNAL_VERSION,
                        build: "test".into(),
                        save_version: crate::persistence::SAVE_VERSION,
                        seed: 7,
                        turn,
                        day: 0,
                        wall_time: 0,
                        record: rec(turn),
                    })
                    .unwrap()
                    .as_bytes(),
                );
                bytes.push(b'\n');
            }
            fs::write(path, bytes).unwrap();
        }
        for turn in 6..9 {
            append_turn(&save, 7, &rec(turn), "test", 2).unwrap();
        }

        for limit in [1, 2, 4, 8, 100] {
            let typed = scan_journal(&save, 0, limit);
            let growth = journal_growth(&save, limit);
            assert_eq!(growth.turns, typed.entries.len(), "limit {limit}");
            assert_eq!(
                growth.oldest_turn,
                typed.entries.iter().map(|e| e.turn).min(),
                "limit {limit}"
            );
            assert_eq!(growth.truncated, typed.truncated, "limit {limit}");
            assert_eq!(growth.files_read, typed.files_read, "limit {limit}");
            assert_eq!(growth.corrupt_lines, typed.corrupt_lines, "limit {limit}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn retained_scan_pins_the_prefix_while_a_writer_appends_and_rotates() {
        let dir = tmp("retained-snapshot");
        let save = dir.join("v.json");
        let head = journal_path(&save);
        for slot in 1..=RETAINED_SEGMENTS {
            fs::write(
                segment_path(&head, "journal", slot),
                format!("{{\"turn\":{}}}\n", RETAINED_SEGMENTS + 1 - slot),
            )
            .unwrap();
        }
        fs::write(&head, b"{\"turn\":5}\n{\"turn\":").unwrap();
        let original_bytes = journal_bytes(&save);
        let mut turns = Vec::new();
        let stats = std::thread::scope(|scope| {
            let (start, wait) = std::sync::mpsc::channel();
            let (done, written) = std::sync::mpsc::channel();
            let write_head = &head;
            scope.spawn(move || {
                wait.recv().unwrap();
                append_jsonl(write_head, &json!({"turn": 6}), u64::MAX, "journal").unwrap();
                append_jsonl(write_head, &json!({"turn": 7}), 1, "journal").unwrap();
                done.send(()).unwrap();
            });
            let mut start = Some(start);
            read_segments(&head, |file, length, line| {
                if let Some(start) = start.take() {
                    start.send(()).unwrap();
                    written
                        .recv_timeout(std::time::Duration::from_secs(5))
                        .unwrap();
                }
                assert!(length.is_some());
                read_lines(file, length, line, |bytes| {
                    let Ok(row) = serde_json::from_slice::<Value>(bytes) else {
                        return Line::Corrupt;
                    };
                    turns.push(row["turn"].as_u64().unwrap());
                    Line::Parsed
                })
            })
        });
        assert_eq!(turns, [1, 2, 3, 4, 5]);
        assert_eq!(stats.bytes, original_bytes);
        assert_eq!(stats.corrupt_lines, 1);
        assert_eq!(stats.read_errors, 0);
        let (next, bytes) = journal_growth_with_bytes(&save, 100);
        assert_eq!((next.turns, next.oldest_turn), (6, Some(2)));
        assert_eq!(next.corrupt_lines, 1);
        assert_eq!(bytes, journal_bytes(&save));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_legacy_window_with_extra_segments_keeps_its_complete_retained_order() {
        let dir = tmp("retained-legacy-window");
        let save = dir.join("v.json");
        let head = journal_path(&save);
        for slot in 1..=RETAINED_SEGMENTS + 2 {
            fs::write(segment_path(&head, "journal", slot), format!("{slot}\n")).unwrap();
        }
        fs::write(&head, b"0\n").unwrap();
        let mut segments = Vec::new();
        let stats = read_segments(&head, |file, length, line| {
            assert!(length.is_none());
            read_lines(file, length, line, |bytes| {
                segments.push(serde_json::from_slice::<u32>(bytes).unwrap());
                Line::Parsed
            })
        });
        assert_eq!(
            segments,
            (0..=RETAINED_SEGMENTS + 2).rev().collect::<Vec<_>>()
        );
        assert_eq!(stats.files_read, segments.len());
        assert_eq!(stats.bytes, journal_bytes(&save));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn journal_growth_rechecks_warm_segments_after_external_changes() {
        use std::io::Write as _;

        let dir = tmp("journal-growth-external");
        let save = dir.join("v.json");
        let head = journal_path(&save);
        let archive = segment_path(&head, "journal", 1);
        fs::write(&archive, b"{\"turn\":10}\n").unwrap();
        fs::write(&head, b"{\"turn\":50}\n").unwrap();
        let initial = journal_growth(&save, 100);
        assert_eq!(initial.oldest_turn, Some(10));
        assert_eq!(initial, journal_growth(&save, 100));

        let modified = fs::metadata(&archive).unwrap().modified().unwrap();
        let rewrite = fs::OpenOptions::new().write(true).open(&archive).unwrap();
        (&rewrite).write_all(b"{\"turn\":70}\n").unwrap();
        rewrite
            .set_times(fs::FileTimes::new().set_modified(modified))
            .unwrap();
        assert_eq!(journal_growth(&save, 100).oldest_turn, Some(50));

        let replacement = dir.join("replacement");
        fs::write(&replacement, b"{\"turn\":20}\n").unwrap();
        fs::rename(&replacement, &archive).unwrap();
        assert_eq!(journal_growth(&save, 100).oldest_turn, Some(20));
        fs::write(&head, b"{\"turn\":").unwrap();
        let damaged = journal_growth(&save, 100);
        assert_eq!((damaged.turns, damaged.corrupt_lines), (1, 1));

        append_jsonl(&head, &json!({"turn": 80}), 1, "journal").unwrap();
        let rotated = journal_growth(&save, 100);
        assert_eq!(
            (rotated.turns, rotated.corrupt_lines, rotated.files_read),
            (2, 1, 3)
        );
        assert_eq!(rotated.oldest_turn, Some(20));
        fs::remove_file(&head).unwrap();
        let missing = journal_growth(&save, 100);
        assert!(missing.head_missing);
        assert_eq!(
            (missing.turns, missing.corrupt_lines, missing.files_read),
            (1, 1, 2)
        );

        fs::create_dir(&head).unwrap();
        let unreadable = journal_growth(&save, 100);
        assert!(unreadable.read_errors > 0);
        assert!(!unreadable.head_missing);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cached_byte_clipping_cannot_bring_back_an_earlier_segment() {
        use std::io::Write as _;

        let dir = tmp("journal-growth-clipped-archive");
        let save = dir.join("v.json");
        let head = journal_path(&save);
        fs::write(segment_path(&head, "journal", 1), b"{\"turn\":1}\n").unwrap();
        let line = b"{\"turn\":5}";
        let mut long_line = vec![b' '; usize::try_from(MAX_LINE_BYTES).unwrap()];
        long_line[..line.len()].copy_from_slice(line);
        *long_line.last_mut().unwrap() = b'\n';
        let mut writer = fs::File::create(&head).unwrap();
        for _ in 0..8 {
            writer.write_all(&long_line).unwrap();
        }
        writer.write_all(b"{\"turn\":9}\n").unwrap();
        drop(writer);

        for limit in [100, 100, 2, 0] {
            let growth = journal_growth(&save, limit);
            assert_eq!(growth.turns, limit.min(8));
            assert_eq!(growth.oldest_turn, (limit != 0).then_some(5));
            assert!(growth.truncated);
            assert_eq!((growth.corrupt_lines, growth.read_errors), (0, 0));
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn audit_production_writer_rotates_to_a_discoverable_path() {
        let dir = tmp("actual-audit-rotation");
        let save = dir.join("v.json");
        append_audit(&save, "before", 0, json!({})).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(audit_path(&save))
            .unwrap()
            .set_len(AUDIT_ROTATE_BYTES)
            .unwrap();
        append_audit(&save, "after", 1, json!({})).unwrap();
        assert_eq!(rotated_segments(&audit_path(&save)).len(), 1);
        let evidence = scan_audit(&save, 10);
        assert_eq!(
            evidence
                .entries
                .iter()
                .map(|e| e.action.as_str())
                .collect::<Vec<_>>(),
            vec!["before", "after"]
        );
        assert_eq!(evidence.corrupt_lines, 1); // sparse padding is deliberately invalid evidence
        assert_eq!(evidence.files_read, 2);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rotation_is_bounded_discoverable_and_ordered() {
        let dir = tmp("rotation");
        let save = dir.join("contains-journal-name.json");
        let head = audit_path(&save);
        for t in 0..8 {
            let entry = AuditEntry {
                context: Context::default(),
                wall_time: t,
                action: "test".into(),
                build: "test".into(),
                turn: 0,
                detail: json!({}),
            };
            append_jsonl(&head, &entry, 1, "diagnostics").unwrap();
        }
        assert_eq!(rotated_segments(&head).len(), RETAINED_SEGMENTS as usize);
        let evidence = scan_audit(&save, 100);
        assert_eq!(evidence.files_read, 5);
        assert_eq!(
            evidence
                .entries
                .iter()
                .map(|e| e.wall_time)
                .collect::<Vec<_>>(),
            vec![3, 4, 5, 6, 7]
        );
        assert!(!evidence.truncated);
        assert!(scan_audit(&save, 2).truncated);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn torn_tail_does_not_consume_next_successful_write() {
        let dir = tmp("torn-tail");
        let save = dir.join("v.json");
        fs::write(audit_path(&save), b"{partial").unwrap();
        append_audit(&save, "after_crash", 0, json!({})).unwrap();
        let evidence = scan_audit(&save, 100);
        assert_eq!(evidence.corrupt_lines, 1);
        assert_eq!(evidence.entries[0].action, "after_crash");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn evidence_append_creates_missing_parents_and_reads_only_nonempty_tails() {
        let dir = tmp("new-evidence-head");
        let head = audit_path(&dir.join("parent/nested/village.soc"));
        let first: &[u8] = b"{\"row\":1}\n";
        let second: &[u8] = b"{\"row\":2}\n";
        let append = |bytes| {
            let (file, len) = open_append(&head).unwrap();
            append_synced(file, len, bytes).unwrap();
        };
        append(first);
        append(second);
        assert_eq!(fs::read(&head).unwrap(), [first, second].concat());

        fs::write(&head, []).unwrap();
        append(second);
        assert_eq!(fs::read(&head).unwrap(), second);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn evidence_append_recovers_when_observed_tail_offset_moves() {
        let dir = tmp("changed-evidence-tail");
        let head = dir.join("journal.jsonl");
        for recent in [&b"{cut"[..], b"{\"old\":1}\n{another partial row", b""] {
            fs::write(&head, b"{\"old\":1}\n").unwrap();
            let (file, len) = open_append(&head).unwrap();
            fs::write(&head, recent).unwrap();
            let next = b"{\"next\":2}\n";
            append_synced(file, len, next).unwrap();
            let mut expected = recent.to_vec();
            if !recent.is_empty() {
                expected.push(b'\n');
            }
            expected.extend_from_slice(next);
            assert_eq!(fs::read(&head).unwrap(), expected);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn read_failures_and_missing_heads_are_explicit() {
        let dir = tmp("read-error");
        let save = dir.join("v.json");
        assert!(scan_audit(&save, 10).head_missing);
        fs::create_dir(audit_path(&save)).unwrap();
        assert!(scan_audit(&save, 10).read_errors > 0);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn filters_preserve_same_seed_reset_histories_and_limit_after_filtering() {
        let dir = tmp("identities");
        let save = dir.join("v.json");
        for world in ["first", "reset"] {
            append_turn_context(
                &save,
                7,
                &rec(0),
                "test",
                2,
                Context {
                    world_id: world.into(),
                    operation_id: Some(world.into()),
                    ..Default::default()
                },
            )
            .unwrap();
        }
        assert_eq!(scan_journal(&save, 0, 10).entries.len(), 2);
        let filter = Filter {
            world_id: Some("first".into()),
            ..Default::default()
        };
        let evidence = query_journal(&save, 0, 1, &filter);
        assert_eq!(evidence.entries.len(), 1);
        assert_eq!(evidence.entries[0].context.world_id, "first");
        assert!(!evidence.truncated);
        assert!(verify_journal(&scan_journal(&save, 0, 10).entries)
            .unwrap()
            .reason
            .contains("mixed villages"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn journal_round_trips_and_reads_back_bounded() {
        let dir = tmp("roundtrip");
        let save = dir.join("v.json");
        for t in 0..5_u64 {
            append_turn(&save, 7, &rec(t), "0.1.0", 2).unwrap();
        }
        let (entries, corrupt) = read_journal(&save, 2, 2);
        assert_eq!(corrupt, 0);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].turn, 3);
        assert_eq!(entries[1].turn, 4);
        assert_eq!(entries[0].seed, 7);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_lines_are_skipped_and_counted() {
        let dir = tmp("corrupt");
        let save = dir.join("v.json");
        append_turn(&save, 7, &rec(0), "0.1.0", 2).unwrap();
        {
            use std::io::Write as _;
            let mut f = fs::OpenOptions::new()
                .append(true)
                .open(journal_path(&save))
                .unwrap();
            writeln!(f, "not json{{").unwrap();
        }
        append_turn(&save, 7, &rec(1), "0.1.0", 2).unwrap();
        let (entries, corrupt) = read_journal(&save, 0, 10);
        assert_eq!(corrupt, 1);
        assert_eq!(entries.len(), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_passes_on_a_real_replay() {
        let mut w = society_sim::World::founding(7);
        let mut records = Vec::new();
        for _ in 0..5 {
            records.push(society_sim::turn::step(&mut w).unwrap());
        }
        let entries: Vec<JournalEntry> = records
            .iter()
            .map(|r| JournalEntry {
                context: Context::default(),
                journal_version: JOURNAL_VERSION,
                build: "test".into(),
                save_version: 2,
                seed: 7,
                turn: r.turn,
                day: r.day,
                wall_time: 0,
                record: r.clone(),
            })
            .collect();
        assert_eq!(verify_journal(&entries), None);
    }

    #[test]
    fn verify_names_the_divergent_turn() {
        let mut w = society_sim::World::founding(7);
        let r0 = society_sim::turn::step(&mut w).unwrap();
        let r1 = society_sim::turn::step(&mut w).unwrap();
        let mut bad = r1;
        bad.agents[0].say = "tampered line".into();
        let entries: Vec<JournalEntry> = [r0, bad]
            .iter()
            .map(|r| JournalEntry {
                context: Context::default(),
                journal_version: JOURNAL_VERSION,
                build: "test".into(),
                save_version: 2,
                seed: 7,
                turn: r.turn,
                day: r.day,
                wall_time: 0,
                record: r.clone(),
            })
            .collect();
        let div = verify_journal(&entries).expect("divergence");
        assert_eq!(div.turn, 1);
        assert!(div.reason.contains("say"), "{}", div.reason);
    }

    #[test]
    fn verify_reports_a_divergent_birth() {
        // Births are part of the committed record: a replay that settles the
        // same turn elsewhere must not verify as a match.
        let mut w = society_sim::World::founding(7);
        let rec = society_sim::turn::step(&mut w).expect("turn");
        let mut replay = rec.clone();
        replay.births = vec![society_sim::turn::BirthRecord {
            child: "Nobody".into(),
            parents: vec!["Ada".into(), "Bo".into()],
            generation: 1,
            place: "market".into(),
        }];
        let reason = compare_records(&rec, &replay).expect("births differ");
        assert!(reason.contains("birth"), "{reason}");
    }
}
