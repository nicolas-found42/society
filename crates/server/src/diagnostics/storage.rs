//! Durable JSONL appends and retention of rotated segments.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::{FILE_LOCK, MAX_LINE_BYTES, RETAINED_APPEND_CAPACITY, RETAINED_SEGMENTS};

pub(super) fn append_jsonl<T: Serialize>(
    path: &Path,
    value: &T,
    rotate_bytes: u64,
    stem: &str,
) -> Result<(), String> {
    append_jsonl_rows(path, std::slice::from_ref(value), rotate_bytes, stem)
}

pub(super) fn append_jsonl_rows<T: Serialize>(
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

pub(super) fn open_append(path: &Path) -> std::io::Result<(fs::File, u64)> {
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

pub(super) fn append_synced(mut file: fs::File, len: u64, bytes: &[u8]) -> std::io::Result<()> {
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
pub(super) fn slot_path(path: &Path, stem: &str, slot: &str) -> PathBuf {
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
pub(super) fn unwind(moved: &[(PathBuf, PathBuf)]) {
    for (old, next) in moved.iter().rev() {
        let _ = fs::rename(next, old);
    }
}

pub(super) fn segment_path(path: &Path, stem: &str, n: u32) -> PathBuf {
    slot_path(path, stem, &n.to_string())
}

#[cfg(unix)]
pub(super) fn segment_number(head: &Path, candidate: &Path) -> Option<u32> {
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
pub(super) fn segment_number(head: &Path, candidate: &Path) -> Option<u32> {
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

pub(super) fn rotated_segments(head: &Path) -> Vec<PathBuf> {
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
