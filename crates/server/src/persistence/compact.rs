//! An atomic checkpoint followed by individually synced, checksummed turns.
//! The container owns its checkpoint, so moving it moves the whole village.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

use crc32fast::Hasher;
use society_sim::save_delta::TurnDelta;
use society_sim::World;

use super::{
    format_error, io_error, temp_path, EnvelopeRef, SaveError, WorldEnvelope, SAVE_VERSION,
};

pub(super) const MAGIC: &[u8; 8] = b"SOCSAVE3";
const CHECKPOINT_HEADER: u64 = 20;
const FRAME_HEADER: u64 = 12;
const MAX_FRAME: u32 = 192 * 1024 * 1024;
const BUFFER: usize = 64 * 1024;

struct Checked<T> {
    inner: T,
    crc: Hasher,
}

impl<T> Checked<T> {
    fn new(inner: T) -> Self {
        Self {
            inner,
            crc: Hasher::new(),
        }
    }
}

impl<T: Read> Read for Checked<T> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let count = self.inner.read(bytes)?;
        self.crc.update(&bytes[..count]);
        Ok(count)
    }
}

impl<T: Write> Write for Checked<T> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let count = self.inner.write(bytes)?;
        self.crc.update(&bytes[..count]);
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Cursor {
    physical_end: u64,
    committed_end: u64,
    checkpoint_id: [u8; 12],
    pub(super) turn: u64,
}

pub(super) fn load(mut reader: BufReader<File>, path: &Path) -> Result<(World, Cursor), SaveError> {
    let read_error = |error| io_error(path, "read", error);
    let invalid = |reason| format_error(path, reason);
    let end = reader.get_ref().metadata().map_err(read_error)?.len();
    let mut magic = [0; 8];
    let mut checkpoint_id = [0; 12];
    reader.read_exact(&mut magic).map_err(read_error)?;
    reader.read_exact(&mut checkpoint_id).map_err(read_error)?;
    let (bytes, crc) = checkpoint_header(checkpoint_id);
    let mut pos = CHECKPOINT_HEADER
        .checked_add(bytes)
        .filter(|&pos| pos <= end && bytes > 0)
        .ok_or_else(|| invalid("truncated checkpoint".into()))?;
    let envelope: WorldEnvelope = decode(&mut reader, bytes, crc, path)?;
    if envelope.version != SAVE_VERSION {
        return Err(SaveError::Version {
            path: path.to_path_buf(),
            found: u64::from(envelope.version),
            expected: SAVE_VERSION,
        });
    }
    let mut world = envelope
        .world
        .ok_or_else(|| invalid("no world in checkpoint".into()))?;

    while end - pos >= FRAME_HEADER {
        let mut header = [0; 12];
        reader.read_exact(&mut header).map_err(read_error)?;
        let size = u32::from_le_bytes(
            header[0..4]
                .try_into()
                .expect("frame length has four bytes"),
        );
        let complement = u32::from_le_bytes(
            header[4..8]
                .try_into()
                .expect("length guard has four bytes"),
        );
        let crc = u32::from_le_bytes(header[8..12].try_into().expect("checksum has four bytes"));
        if size != !complement || size == 0 || size > MAX_FRAME {
            return Err(invalid(format!("invalid turn header at byte {pos}")));
        }
        let size = u64::from(size);
        if end - pos - FRAME_HEADER < size {
            // Interrupted append. Only a complete frame can be acknowledged.
            break;
        }
        let update: TurnDelta<'static> = decode(&mut reader, size, crc, path)?;
        update
            .apply(&mut world)
            .map_err(|reason| invalid(reason.into()))?;
        pos += FRAME_HEADER + size;
    }
    world.warm_caches();
    let turn = world.turn;
    Ok((
        world,
        Cursor {
            physical_end: end,
            committed_end: pos,
            checkpoint_id,
            turn,
        },
    ))
}

fn checkpoint_header(header: [u8; 12]) -> (u64, u32) {
    (
        u64::from_le_bytes(
            header[..8]
                .try_into()
                .expect("checkpoint length has eight bytes"),
        ),
        u32::from_le_bytes(
            header[8..]
                .try_into()
                .expect("checkpoint checksum has four bytes"),
        ),
    )
}

fn decode<T: serde::de::DeserializeOwned>(
    reader: &mut BufReader<File>,
    size: u64,
    crc: u32,
    path: &Path,
) -> Result<T, SaveError> {
    // Hash blocks as they enter the buffer. The JSON decoder consumes
    // individual bytes, so putting the checksum above the buffer would
    // make a separate hash call for each byte.
    let mut bytes = BufReader::with_capacity(BUFFER, Checked::new(reader.take(size)));
    let item =
        serde_json::from_reader(&mut bytes).map_err(|e| format_error(path, e.to_string()))?;
    let checked = bytes.into_inner();
    if checked.inner.limit() != 0 || checked.crc.finalize() != crc {
        return Err(format_error(path, "save record checksum mismatch".into()));
    }
    Ok(item)
}

pub(super) fn checkpoint(
    world: &World,
    path: &Path,
    previous: Option<Cursor>,
) -> Result<Cursor, SaveError> {
    super::validate_world(world, path)?;
    super::ensure_parent(path)?;
    let _existing = previous
        .map(|cursor| lock_current(path, cursor))
        .transpose()?;
    let tmp = temp_path(path);
    let result = (|| {
        let cursor = write_checkpoint(world, path, &tmp)?;
        fs::rename(&tmp, path).map_err(|source| io_error(path, "replace", source))?;
        Ok(cursor)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn write_checkpoint(world: &World, path: &Path, tmp: &Path) -> Result<Cursor, SaveError> {
    let write_error = |source| io_error(path, "write", source);
    let mut file = File::create(tmp).map_err(write_error)?;
    file.write_all(MAGIC).map_err(write_error)?;
    file.write_all(&[0; 12]).map_err(write_error)?;
    let mut output = BufWriter::with_capacity(BUFFER, Checked::new(file));
    serde_json::to_writer(
        &mut output,
        &EnvelopeRef {
            version: SAVE_VERSION,
            world,
        },
    )
    .map_err(|e| super::encode_error(path, e))?;
    let output = output
        .into_inner()
        .map_err(|e| write_error(e.into_error()))?;
    let crc = output.crc.finalize();
    let mut file = output.inner;
    let end = file.stream_position().map_err(write_error)?;
    let mut checkpoint_id = [0; 12];
    checkpoint_id[..8].copy_from_slice(&(end - CHECKPOINT_HEADER).to_le_bytes());
    checkpoint_id[8..].copy_from_slice(&crc.to_le_bytes());
    file.seek(SeekFrom::Start(8)).map_err(write_error)?;
    file.write_all(&checkpoint_id).map_err(write_error)?;
    file.sync_all().map_err(write_error)?;
    Ok(Cursor {
        physical_end: end,
        committed_end: end,
        checkpoint_id,
        turn: world.turn,
    })
}

pub(super) fn append(
    path: &Path,
    cursor: Cursor,
    turn: u64,
    delta: &TurnDelta<'_>,
    bytes: &mut Vec<u8>,
) -> Result<Option<Cursor>, SaveError> {
    let write_error = |source| io_error(path, "append", source);
    if !delta.finite() {
        return Err(SaveError::Unwritable {
            path: path.to_path_buf(),
            reason: "non-finite turn state".into(),
        });
    }
    bytes.clear();
    serde_json::to_writer(&mut *bytes, delta).map_err(|e| super::encode_error(path, e))?;
    let Ok(length) = u32::try_from(bytes.len()) else {
        return Ok(None);
    };
    if length > MAX_FRAME {
        return Ok(None);
    }

    let mut file = lock_current(path, cursor)?;
    if cursor.physical_end != cursor.committed_end {
        file.set_len(cursor.committed_end).map_err(write_error)?;
    }
    file.seek(SeekFrom::Start(cursor.committed_end))
        .map_err(write_error)?;

    let mut header = [0; 12];
    header[0..4].copy_from_slice(&length.to_le_bytes());
    header[4..8].copy_from_slice(&(!length).to_le_bytes());
    header[8..12].copy_from_slice(&crc32fast::hash(bytes).to_le_bytes());
    let write = file
        .write_all(&header)
        .and_then(|()| file.write_all(bytes))
        .and_then(|()| file.sync_all());
    if let Err(error) = write {
        // Best effort rollback when the filesystem will accept it. No caller
        // acknowledges this turn or uses the old cursor for a later turn.
        let _ = file
            .set_len(cursor.committed_end)
            .and_then(|()| file.sync_all());
        return Err(write_error(error));
    }

    let end = cursor.committed_end + FRAME_HEADER + u64::from(length);
    Ok(Some(Cursor {
        physical_end: end,
        committed_end: end,
        turn,
        ..cursor
    }))
}

fn lock_current(path: &Path, cursor: Cursor) -> Result<File, SaveError> {
    let write_error = |source| io_error(path, "lock", source);
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(write_error)?;
    file.try_lock().map_err(|error| write_error(error.into()))?;
    let mut magic = [0; 8];
    let mut id = [0; 12];
    file.read_exact(&mut magic)
        .and_then(|()| file.read_exact(&mut id))
        .map_err(write_error)?;
    if &magic != MAGIC
        || id != cursor.checkpoint_id
        || file.metadata().map_err(write_error)?.len() != cursor.physical_end
    {
        return Err(SaveError::Unwritable {
            path: path.to_path_buf(),
            reason: "save changed since the village was opened".into(),
        });
    }
    Ok(file)
}
