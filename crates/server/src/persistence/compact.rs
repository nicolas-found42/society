//! An atomic checkpoint followed by individually synced, checksummed turns.
//! The container owns its checkpoint, so moving it moves the whole village.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

use crc32fast::Hasher;
use serde::de::{self, SeqAccess};
use serde::ser::SerializeTuple;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use society_sim::save_delta::TurnDelta;
use society_sim::{CheckpointTextEncoder, CheckpointTextTable, World};

use super::{
    checkpoint_blocks, format_error, io_error, temp_path, SaveError, WorldEnvelope, SAVE_VERSION,
};

pub(super) const MAGIC: &[u8; 8] = b"SOCSAVE3";
const CHECKPOINT_HEADER_BYTES: usize = 20;
const CHECKPOINT_HEADER: u64 = CHECKPOINT_HEADER_BYTES as u64;
const CHECKPOINT_PACKED: u64 = 1 << 63;
const CHECKPOINT_TEXT_TABLE: u64 = 1 << 62;
const FRAME_HEADER_BYTES: usize = 12;
const FRAME_HEADER: u64 = FRAME_HEADER_BYTES as u64;
const MAX_FRAME: u32 = 192 * 1024 * 1024;
pub(super) const PACKED_FLAG: u32 = 1 << 31;
pub(super) const DICTIONARY_FLAG: u32 = 1 << 30;
pub(super) const MAX_PACKED_PLAIN: u32 = 4 * 1024 * 1024;
const DICTIONARY_BYTES: usize = 64 * 1024;
const BUFFER: usize = 64 * 1024;

struct TextCheckpoint<'a>(&'a World);

impl Serialize for TextCheckpoint<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let texts = CheckpointTextEncoder::capture(self.0);
        let mut tuple = serializer.serialize_tuple(3)?;
        tuple.serialize_element(&SAVE_VERSION)?;
        tuple.serialize_element(texts.table())?;
        texts.encode(|| {
            society_sim::with_positional_checkpoint_history(|| tuple.serialize_element(self.0))
        })?;
        tuple.end()
    }
}

struct DecodedTextCheckpoint(WorldEnvelope);

impl<'de> Deserialize<'de> for DecodedTextCheckpoint {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct Visitor;

        impl<'de> de::Visitor<'de> for Visitor {
            type Value = DecodedTextCheckpoint;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a compact checkpoint version, text table and world")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut fields: A) -> Result<Self::Value, A::Error> {
                let version = fields
                    .next_element()?
                    .ok_or_else(|| de::Error::invalid_length(0, &self))?;
                let texts: CheckpointTextTable = fields
                    .next_element()?
                    .ok_or_else(|| de::Error::invalid_length(1, &self))?;
                let world = texts
                    .decode(|| fields.next_element())?
                    .ok_or_else(|| de::Error::invalid_length(2, &self))?;
                Ok(DecodedTextCheckpoint(WorldEnvelope { version, world }))
            }
        }

        input.deserialize_tuple(3, Visitor)
    }
}

#[derive(Debug, Default)]
pub(super) struct FrameBuffers {
    plain: Vec<u8>,
    packed: Vec<u8>,
    // Tail of the preceding committed packed frame. An independent packed
    // frame seeds it, and a raw frame or a new checkpoint clears it.
    dictionary: Vec<u8>,
}

impl FrameBuffers {
    pub(super) fn clear_dictionary(&mut self) {
        self.dictionary.clear();
    }

    fn remember_plain(&mut self, start: usize) {
        let start = start.max(self.plain.len().saturating_sub(DICTIONARY_BYTES));
        let tail = &self.plain[start..];
        self.dictionary.clear();
        if self.dictionary.capacity() < tail.len() {
            self.dictionary
                .reserve_exact(tail.len().next_power_of_two());
        }
        self.dictionary.extend_from_slice(tail);
    }

    pub(super) fn release_large(&mut self) {
        for bytes in [&mut self.plain, &mut self.packed] {
            if bytes.capacity() > 256 * 1024 {
                *bytes = Vec::new();
            }
        }
    }

    fn encode(&mut self, delta: &TurnDelta<'_>, path: &Path) -> Result<Option<&[u8]>, SaveError> {
        self.plain.clear();
        self.plain.resize(FRAME_HEADER_BYTES, 0);
        serde_json::to_writer(&mut self.plain, delta).map_err(|e| super::encode_error(path, e))?;
        let payload = &self.plain[FRAME_HEADER_BYTES..];
        let Ok(length) = u32::try_from(payload.len()) else {
            return Ok(None);
        };
        if length > MAX_FRAME {
            return Ok(None);
        }
        if length > 0 && length <= MAX_PACKED_PLAIN {
            let compressed_start = FRAME_HEADER_BYTES + 4;
            self.packed.resize(
                compressed_start + lz4_flex::block::get_maximum_output_size(payload.len()),
                0,
            );
            self.packed[FRAME_HEADER_BYTES..compressed_start]
                .copy_from_slice(&length.to_le_bytes());
            let output = &mut self.packed[compressed_start..];
            let (compressed, flags) = if self.dictionary.is_empty() {
                (lz4_flex::block::compress_into(payload, output), PACKED_FLAG)
            } else {
                (
                    lz4_flex::block::compress_into_with_dict(payload, output, &self.dictionary),
                    PACKED_FLAG | DICTIONARY_FLAG,
                )
            };
            let packed_len = compressed.expect("output is sized to LZ4's upper bound") + 4;
            if packed_len < payload.len() {
                let size = u32::try_from(packed_len).expect("packed size is at most 4 MiB") | flags;
                return Ok(Some(finish_frame(
                    &mut self.packed[..FRAME_HEADER_BYTES + packed_len],
                    size,
                )));
            }
        }
        Ok(Some(finish_frame(&mut self.plain, length)))
    }

    fn decode(
        &mut self,
        reader: &mut BufReader<File>,
        length: u32,
        crc: u32,
        uses_dictionary: bool,
        path: &Path,
    ) -> Result<TurnDelta<'static>, SaveError> {
        let invalid = |reason: &str| format_error(path, reason.into());
        let length = length as usize;
        if !(5..=MAX_PACKED_PLAIN as usize).contains(&length) {
            return Err(invalid("invalid packed save record length"));
        }
        self.packed.resize(length, 0);
        reader
            .read_exact(&mut self.packed)
            .map_err(|source| io_error(path, "read", source))?;
        if crc32fast::hash(&self.packed) != crc {
            return Err(invalid("save record checksum mismatch"));
        }
        let plain_len = u32::from_le_bytes(
            self.packed[..4]
                .try_into()
                .expect("packed record contains its decoded length"),
        );
        if plain_len > MAX_PACKED_PLAIN || plain_len as usize <= length {
            return Err(invalid("invalid decoded save record length"));
        }
        self.plain.resize(plain_len as usize, 0);
        let packed = &self.packed[4..];
        let decoded = if uses_dictionary {
            if self.dictionary.is_empty() {
                return Err(invalid("dictionary frame has no packed predecessor"));
            }
            lz4_flex::block::decompress_into_with_dict(packed, &mut self.plain, &self.dictionary)
        } else {
            lz4_flex::block::decompress_into(packed, &mut self.plain)
        }
        .map_err(|error| format_error(path, format!("invalid packed save record: {error}")))?;
        if decoded != self.plain.len() {
            return Err(invalid("decoded save record length differs"));
        }
        let update =
            serde_json::from_slice(&self.plain).map_err(|e| format_error(path, e.to_string()))?;
        self.remember_plain(0);
        Ok(update)
    }
}

fn finish_frame(frame: &mut [u8], size: u32) -> &[u8] {
    let (header, payload) = frame.split_at_mut(FRAME_HEADER_BYTES);
    header[0..4].copy_from_slice(&size.to_le_bytes());
    header[4..8].copy_from_slice(&(!size).to_le_bytes());
    header[8..12].copy_from_slice(&crc32fast::hash(payload).to_le_bytes());
    frame
}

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
    let (size, crc) = checkpoint_header(checkpoint_id);
    let uses_text_table = size & CHECKPOINT_TEXT_TABLE != 0;
    let packed = size & CHECKPOINT_PACKED != 0;
    if uses_text_table && !packed {
        return Err(invalid(
            "checkpoint text table requires a packed checkpoint".into(),
        ));
    }
    let bytes = size & !(CHECKPOINT_PACKED | CHECKPOINT_TEXT_TABLE);
    let mut pos = CHECKPOINT_HEADER
        .checked_add(bytes)
        .filter(|&pos| pos <= end && bytes > 0)
        .ok_or_else(|| invalid("truncated checkpoint".into()))?;
    let envelope: WorldEnvelope = if packed {
        let checked = Checked::new((&mut reader).take(bytes));
        // The decoder already retains a decompressed block for byte reads.
        let mut input = checkpoint_blocks::Decoder::new(checked);
        let envelope = if uses_text_table {
            serde_json::from_reader::<_, DecodedTextCheckpoint>(&mut input).map(|decoded| decoded.0)
        } else {
            serde_json::from_reader(&mut input)
        }
        .map_err(|e| invalid(e.to_string()))?;
        validate_checksum(input.inner, crc, path)?;
        envelope
    } else {
        decode(&mut reader, bytes, crc, path)?
    };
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

    let mut buffers = FrameBuffers::default();
    while end - pos >= FRAME_HEADER {
        let mut header = [0; FRAME_HEADER_BYTES];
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
        let stored_length = size & !(PACKED_FLAG | DICTIONARY_FLAG);
        let packed = size & PACKED_FLAG != 0;
        let uses_dictionary = size & DICTIONARY_FLAG != 0;
        if size != !complement
            || stored_length == 0
            || stored_length > MAX_FRAME
            || (uses_dictionary && !packed)
        {
            return Err(invalid(format!("invalid turn header at byte {pos}")));
        }
        if end - pos - FRAME_HEADER < u64::from(stored_length) {
            // Interrupted append. Only a complete frame can be acknowledged.
            break;
        }
        let update: TurnDelta<'static> = if packed {
            buffers.decode(&mut reader, stored_length, crc, uses_dictionary, path)?
        } else {
            buffers.clear_dictionary();
            decode(&mut reader, u64::from(stored_length), crc, path)?
        };
        update
            .apply(&mut world)
            .map_err(|reason| invalid(reason.into()))?;
        pos += FRAME_HEADER + u64::from(stored_length);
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

fn decode<T: de::DeserializeOwned>(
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
    validate_checksum(bytes.into_inner(), crc, path)?;
    Ok(item)
}

fn validate_checksum(
    checked: Checked<io::Take<impl Read>>,
    crc: u32,
    path: &Path,
) -> Result<(), SaveError> {
    if checked.inner.limit() != 0 || checked.crc.finalize() != crc {
        return Err(format_error(path, "save record checksum mismatch".into()));
    }
    Ok(())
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
    let checked = Checked::new(BufWriter::with_capacity(BUFFER, file));
    let blocks = checkpoint_blocks::Encoder::new(checked);
    let mut output = BufWriter::with_capacity(BUFFER, blocks);
    serde_json::to_writer(&mut output, &TextCheckpoint(world))
        .map_err(|e| super::encode_error(path, e))?;
    let output = output
        .into_inner()
        .map_err(|e| write_error(e.into_error()))?
        .inner;
    let crc = output.crc.finalize();
    let mut file = output
        .inner
        .into_inner()
        .map_err(|e| write_error(e.into_error()))?;
    let end = file.stream_position().map_err(write_error)?;
    let mut checkpoint_id = [0; 12];
    let size = (end - CHECKPOINT_HEADER) | CHECKPOINT_PACKED | CHECKPOINT_TEXT_TABLE;
    checkpoint_id[..8].copy_from_slice(&size.to_le_bytes());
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
    buffers: &mut FrameBuffers,
) -> Result<Option<Cursor>, SaveError> {
    let write_error = |source| io_error(path, "append", source);
    if !delta.finite() {
        return Err(SaveError::Unwritable {
            path: path.to_path_buf(),
            reason: "non-finite turn state".into(),
        });
    }
    let Some(frame) = buffers.encode(delta, path)? else {
        return Ok(None);
    };

    let file = lock_current(path, cursor)?;
    if cursor.physical_end != cursor.committed_end {
        file.set_len(cursor.committed_end).map_err(write_error)?;
    }
    let write = write_frame_at(&file, cursor.committed_end, frame).and_then(|()| file.sync_all());
    if let Err(error) = write {
        // Best effort rollback when the filesystem will accept it. No caller
        // acknowledges this turn or uses the old cursor for a later turn.
        let _ = file
            .set_len(cursor.committed_end)
            .and_then(|()| file.sync_all());
        return Err(write_error(error));
    }

    let end = cursor.committed_end + frame.len() as u64;
    let length = u32::from_le_bytes(frame[..4].try_into().expect("frame contains a length"));
    // A failed write must leave the dictionary keyed to the previous cursor.
    if length & PACKED_FLAG == 0 {
        buffers.clear_dictionary();
    } else {
        buffers.remember_plain(FRAME_HEADER_BYTES);
    }
    Ok(Some(Cursor {
        physical_end: end,
        committed_end: end,
        turn,
        ..cursor
    }))
}

fn write_frame_at(file: &File, offset: u64, frame: &[u8]) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt as _;
        // A positioned write joins the header and payload without seeking
        // or disturbing the cursor used to verify the checkpoint identity.
        file.write_all_at(frame, offset)
    }
    #[cfg(not(unix))]
    {
        let mut file = file;
        file.seek(SeekFrom::Start(offset))?;
        file.write_all(frame)
    }
}

fn lock_current(path: &Path, cursor: Cursor) -> Result<File, SaveError> {
    let write_error = |source| io_error(path, "lock", source);
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(write_error)?;
    file.try_lock().map_err(|error| write_error(error.into()))?;
    let mut header = [0; CHECKPOINT_HEADER_BYTES];
    file.read_exact(&mut header).map_err(write_error)?;
    if !header.starts_with(MAGIC)
        || header[MAGIC.len()..] != cursor.checkpoint_id
        || file.metadata().map_err(write_error)?.len() != cursor.physical_end
    {
        return Err(SaveError::Unwritable {
            path: path.to_path_buf(),
            reason: "save changed since the village was opened".into(),
        });
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use society_sim::{save_delta::SaveAnchor, Event, EventKind, HistoryText, Place};

    #[test]
    fn checkpoint_tables_preserve_history_and_are_scoped_to_the_body() {
        let mut world = World::founding(7);
        society_sim::step(&mut world).unwrap();
        let original = serde_json::to_vec(&world).unwrap();
        let packed = serde_json::to_vec(&TextCheckpoint(&world)).unwrap();
        let unpacked: DecodedTextCheckpoint = serde_json::from_slice(&packed).unwrap();
        assert_eq!(unpacked.0.version, SAVE_VERSION);
        assert_eq!(
            serde_json::to_vec(&unpacked.0.world.unwrap()).unwrap(),
            original
        );

        let mut fixture: serde_json::Value = serde_json::from_slice(&packed).unwrap();
        let actor = usize::try_from(fixture[2]["events"][0][1].as_u64().unwrap()).unwrap();
        fixture[2]["events"][0][1] = fixture[1][actor].clone();
        let unpacked: DecodedTextCheckpoint = serde_json::from_value(fixture.clone()).unwrap();
        assert_eq!(
            serde_json::to_vec(&unpacked.0.world.unwrap()).unwrap(),
            original
        );

        fixture[2]["events"][0][1] = serde_json::json!(u64::MAX);
        let invalid = serde_json::from_value::<DecodedTextCheckpoint>(fixture.clone());
        assert!(
            matches!(invalid, Err(e) if e.to_string().contains("invalid checkpoint text index"))
        );
        fixture[1][0] = serde_json::json!(0);
        let invalid = serde_json::from_value::<DecodedTextCheckpoint>(fixture);
        assert!(matches!(invalid, Err(e) if e.to_string().contains("expected history text")));
        assert!(serde_json::from_str::<HistoryText>("0").is_err());
        assert_eq!(serde_json::to_vec(&world).unwrap(), original);
    }

    #[test]
    fn contiguous_frames_preserve_packed_and_plain_wire_bytes() {
        let path = Path::new("village.save");
        let mut world = World::founding(7);
        let anchor = SaveAnchor::capture(&world);
        society_sim::step(&mut world).unwrap();
        let mut buffers = FrameBuffers::default();
        let mut check_wire = |world: &World, packed| {
            let delta = TurnDelta::between(&anchor, world).unwrap();
            let plain = serde_json::to_vec(&delta).unwrap();
            let payload = if packed {
                let compressed = lz4_flex::block::compress_prepend_size(&plain);
                assert!(compressed.len() < plain.len());
                compressed
            } else {
                assert!(plain.len() > MAX_PACKED_PLAIN as usize);
                plain
            };
            let size = u32::try_from(payload.len()).unwrap() | if packed { PACKED_FLAG } else { 0 };
            let frame = buffers.encode(&delta, path).unwrap().unwrap();
            assert_eq!(frame[..4], size.to_le_bytes());
            assert_eq!(frame[4..8], (!size).to_le_bytes());
            assert_eq!(frame[8..12], crc32fast::hash(&payload).to_le_bytes());
            assert_eq!(frame[12..], payload);
        };

        check_wire(&world, true);
        world.events.push(Event {
            turn: world.turn - 1,
            actor: "test".into(),
            place: Place::Hut,
            kind: EventKind::System,
            action: "test".into(),
            text: "x".repeat(MAX_PACKED_PLAIN as usize).into(),
            spoken: false,
            social: None,
            intensity: None,
            grounded: None,
            divine: false,
        });
        check_wire(&world, false);
    }
}
