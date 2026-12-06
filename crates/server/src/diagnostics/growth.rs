use std::collections::VecDeque;
use std::fs::File;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use serde::Deserialize;

use super::{
    journal_path, read_lines, read_segments, Line, ReadStats, Tail, FILE_LOCK, MAX_QUERY_ENTRIES,
    RETAINED_SEGMENTS,
};

/// Only health polling uses this cache. Typed readers still validate complete
/// envelopes, and the writer can append without updating the cache.
static SEGMENTS: Mutex<VecDeque<Segment>> = Mutex::new(VecDeque::new());
const CACHE_SEGMENTS: usize = RETAINED_SEGMENTS as usize + 1;

/// The retained journal window, counted without building full turn records.
/// A row needs valid JSON and a valid turn. History readers additionally need
/// the complete envelope and its record.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct JournalGrowth {
    /// Rows retained inside the window.
    pub turns: usize,
    /// Lowest turn among them.
    pub oldest_turn: Option<u64>,
    pub truncated: bool,
    pub corrupt_lines: usize,
    pub read_errors: usize,
    pub head_missing: bool,
    pub files_read: usize,
}

#[derive(Deserialize)]
struct Row {
    turn: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Version {
    identity: (u64, u64),
    len: u64,
    changed: (i64, i64),
    modified: (i64, i64),
}

impl Version {
    #[cfg(unix)]
    fn of(file: &File) -> Option<Self> {
        use std::os::unix::fs::MetadataExt as _;
        let meta = file.metadata().ok()?;
        (meta.is_file() && meta.len() > 0).then(|| Self {
            identity: (meta.dev(), meta.ino()),
            len: meta.len(),
            changed: (meta.ctime(), meta.ctime_nsec()),
            modified: (meta.mtime(), meta.mtime_nsec()),
        })
    }

    #[cfg(not(unix))]
    const fn of(_file: &File) -> Option<Self> {
        // Modification time alone misses a same-size rewrite with a restored
        // timestamp. Keep reading normally when file identity is unavailable.
        None
    }
}

struct Segment {
    version: Version,
    tail: Tail<u64>,
    stats: ReadStats,
}

fn merge(target: &mut Tail<u64>, segment: &Tail<u64>, limit: usize) {
    if segment.truncated {
        // The segment evicted some of its own entries. Every earlier segment
        // would have been evicted first, even if its short final suffix fits.
        target.entries.clear();
        target.bytes = 0;
        target.truncated = true;
    }
    for &(turn, bytes) in &segment.entries {
        target.push(turn, bytes, limit);
    }
}

fn read_growth(
    file: &File,
    line: &mut Vec<u8>,
    cache: &mut VecDeque<Segment>,
    target: &mut Tail<u64>,
    limit: usize,
) -> ReadStats {
    let version = Version::of(file);
    let cached = cache.iter().position(|item| Some(item.version) == version);
    if let Some(segment) = cached.and_then(|index| cache.remove(index)) {
        merge(target, &segment.tail, limit);
        let stats = segment.stats;
        cache.push_back(segment);
        return stats;
    }

    let mut tail = Tail::new();
    let stats = read_lines(file, line, |bytes| {
        let Ok(row) = serde_json::from_slice::<Row>(bytes) else {
            return Line::Corrupt;
        };
        tail.push(row.turn, bytes.len(), MAX_QUERY_ENTRIES);
        Line::Parsed
    });
    merge(target, &tail, limit);
    // Do not retain failures or a result read across an external edit.
    if let Some(version) =
        version.filter(|&before| stats.read_errors == 0 && Version::of(file) == Some(before))
    {
        cache.retain(|old| old.version.identity != version.identity);
        if cache.len() == CACHE_SEGMENTS {
            cache.pop_front();
        }
        cache.push_back(Segment {
            version,
            tail,
            stats,
        });
    }
    stats
}

/// Summarise the retained journal window. See [`JournalGrowth`].
#[must_use]
pub fn journal_growth(save: &Path, limit: usize) -> JournalGrowth {
    let _guard = FILE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut cache = SEGMENTS.lock().unwrap_or_else(PoisonError::into_inner);
    let limit = limit.min(MAX_QUERY_ENTRIES);
    let mut tail = Tail::new();
    let reads = read_segments(&journal_path(save), |file, line| {
        read_growth(file, line, &mut cache, &mut tail, limit)
    });
    JournalGrowth {
        turns: tail.entries.len(),
        oldest_turn: tail.entries.into_iter().map(|(turn, _)| turn).min(),
        truncated: tail.truncated,
        corrupt_lines: reads.corrupt_lines,
        read_errors: reads.read_errors,
        head_missing: reads.head_missing,
        files_read: reads.files_read,
    }
}
