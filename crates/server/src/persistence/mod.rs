//! Persistence. This is the only module in the server that touches the
//! filesystem, and it is the only new IO the society has.
//!
//! One file per village, written after every committed turn: close the window,
//! come back later, and the village is where you left it. Two failure modes are
//! designed around:
//!
//! * a half-written world: writes go to a sibling temporary file, are flushed
//!   and synced, then renamed over the target;
//! * a silent reset: a corrupt or version-mismatched save fails startup with an
//!   error naming the path, never a fresh founding.

use std::fs;
use std::io::{self, BufRead, BufReader, BufWriter, Seek, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use society_sim::save_delta::{SaveAnchor, TurnDelta, TurnSaveBaseline};
use society_sim::{Event, EventKind, Place, World};

mod checkpoint_blocks;
mod compact;

/// Bumped whenever the serialised shape changes incompatibly. A save carrying
/// any other version is rejected with its path, not misparsed.
pub const SAVE_VERSION: u32 = 2;

/// Overrides where the village file lives, so several villages can sit side by
/// side: `SOCIETY_SAVE_PATH=data/second.json cargo run`.
pub const SAVE_PATH_ENV: &str = "SOCIETY_SAVE_PATH";

/// Default under the project's ignored data directory.
pub const DEFAULT_SAVE_PATH: &str = "data/society.json";

/// Borrowed form for writing, so a save does not clone the world it is saving.
#[derive(Serialize)]
struct EnvelopeRef<'a> {
    version: u32,
    world: &'a World,
}

/// The version of a save on disk, read without building the document.
///
/// A save is a two-key envelope and the version decides whether the world is
/// even readable, so the version is settled before the world is parsed: a file
/// from another build fails on its version, not on whichever field that build
/// renamed first. The world's own keys are skipped rather than materialised,
/// which is where the load's cost used to go: `serde_json::Value` built a
/// string-and-map copy of the whole village, and `World::deserialize` then
/// walked that copy to build the village a second time.
#[derive(Debug)]
struct Header(Option<serde_json::Value>);

impl<'de> Deserialize<'de> for Header {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(HeaderVisitor)
    }
}

struct HeaderVisitor;

impl<'de> serde::de::Visitor<'de> for HeaderVisitor {
    type Value = Header;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a save envelope object")
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Header, A::Error> {
        let mut version = None;
        while let Some(key) = map.next_key::<std::borrow::Cow<'_, str>>()? {
            if key == "version" {
                // Kept as a `Value` so a non-integer version reads as absent,
                // which is the same answer the whole-document parse gave.
                version = Some(map.next_value::<serde_json::Value>()?);
            } else {
                map.next_value::<serde::de::IgnoredAny>()?;
            }
        }
        Ok(Header(version))
    }

    // A save that is not a JSON object carries no version. The document is
    // still consumed so a truncated or malformed one fails as a parse error.
    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Header, A::Error> {
        while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
        Ok(Header(None))
    }

    fn visit_unit<E: serde::de::Error>(self) -> Result<Header, E> {
        Ok(Header(None))
    }

    fn visit_none<E: serde::de::Error>(self) -> Result<Header, E> {
        Ok(Header(None))
    }

    fn visit_some<D: serde::Deserializer<'de>>(self, d: D) -> Result<Header, D::Error> {
        d.deserialize_any(self)
    }

    fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Header, E> {
        Ok(Header(None))
    }

    fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Header, E> {
        Ok(Header(None))
    }

    fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Header, E> {
        Ok(Header(None))
    }

    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Header, E> {
        Ok(Header(None))
    }

    fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Header, E> {
        Ok(Header(None))
    }
}

/// A save read back into a world. The version was already settled by [`Header`],
/// so only the world's presence matters here.
#[derive(Deserialize)]
struct WorldEnvelope {
    version: u32,
    world: Option<World>,
}

/// Lightweight metadata summary of a saved village on disk.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SaveSummary {
    pub version: u32,
    pub seed: u64,
    pub turn: u64,
    pub day: u64,
    pub living: u64,
    pub season: String,
    pub weather_kind: String,
    pub halted: Option<String>,
}

#[derive(Debug)]
pub enum SaveError {
    /// The file could not be read, written, or removed.
    Io {
        path: PathBuf,
        action: &'static str,
        source: io::Error,
    },
    /// The bytes on disk are not a save this build understands.
    Corrupt { path: PathBuf, reason: String },
    /// A different schema version wrote this file.
    Version {
        path: PathBuf,
        found: u64,
        expected: u32,
    },
    /// The world could not be turned into a save that would load back.
    Unwritable { path: PathBuf, reason: String },
}

impl std::fmt::Display for SaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io {
                path,
                action,
                source,
            } => write!(f, "cannot {action} save {}: {source}", path.display()),
            Self::Corrupt { path, reason } => {
                write!(f, "save {} is corrupt: {reason}", path.display())
            },
            Self::Version {
                path,
                found,
                expected,
            } => write!(
                f,
                "save {} has format version {found}, this build reads version {expected}",
                path.display()
            ),
            Self::Unwritable { path, reason } => {
                write!(f, "cannot write save {}: {reason}", path.display())
            },
        }
    }
}

impl std::error::Error for SaveError {}

/// Resolve the village path: the environment variable if set, otherwise the
/// project's ignored data directory.
pub fn save_path() -> PathBuf {
    std::env::var_os(SAVE_PATH_ENV).map_or_else(|| PathBuf::from(DEFAULT_SAVE_PATH), PathBuf::from)
}

/// Load a village. An absent file is not an error; it means first run, and the
/// caller founds a fresh world from the seed.
///
/// # Errors
///
/// Returns a `SaveError` if the file cannot be read, parsed, or migrated.
pub fn load(path: &Path) -> Result<Option<World>, SaveError> {
    Ok(open(path)?.map(|loaded| loaded.0))
}

/// Load a saved world and the writer that tracks its committed checkpoint.
/// Keep that writer when committing changes back to the same path.
/// # Errors
/// Returns a `SaveError` under the same conditions as [`load`].
pub fn open(path: &Path) -> Result<Option<(World, SaveWriter)>, SaveError> {
    society_sim::intern_history_during(|| read_save(path))
}

fn read_save(path: &Path) -> Result<Option<(World, SaveWriter)>, SaveError> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(SaveError::Io {
                path: path.to_path_buf(),
                action: "read",
                source,
            })
        },
    };

    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let prefix = reader.fill_buf().map_err(|e| io_error(path, "read", e))?;
    if prefix.starts_with(compact::MAGIC) {
        let (world, cursor) = compact::load(reader, path)?;
        return Ok(Some((
            world,
            SaveWriter {
                cursor: Some(cursor),
                incremental: true,
                frame_buffers: compact::FrameBuffers::default(),
                baseline: None,
            },
        )));
    }
    // Files written by this version start with the version before the world.
    // Parse those directly. The general reader still accepts rearranged
    // fields and diagnoses unsupported versions before interpreting a world.
    let canonical_prefix = format!("{{\"version\":{SAVE_VERSION},\"world\":");
    if prefix.starts_with(canonical_prefix.as_bytes()) {
        match serde_json::from_reader::<_, WorldEnvelope>(&mut reader) {
            Ok(envelope) => return loaded_json(envelope, path),
            Err(error) if error.is_io() => return Err(io_error(path, "read", error.into())),
            Err(_) => reader.rewind().map_err(|e| io_error(path, "read", e))?,
        }
    }
    let header: Header = serde_json::from_reader(&mut reader).map_err(|e| SaveError::Corrupt {
        path: path.to_path_buf(),
        reason: e.to_string(),
    })?;
    let Some(version) = header.0.as_ref().and_then(serde_json::Value::as_u64) else {
        return Err(SaveError::Corrupt {
            path: path.to_path_buf(),
            reason: "no format version".into(),
        });
    };
    if version != u64::from(SAVE_VERSION) {
        return Err(SaveError::Version {
            path: path.to_path_buf(),
            found: version,
            expected: SAVE_VERSION,
        });
    }
    reader.rewind().map_err(|source| SaveError::Io {
        path: path.to_path_buf(),
        action: "read",
        source,
    })?;
    let envelope: WorldEnvelope =
        serde_json::from_reader(reader).map_err(|e| SaveError::Corrupt {
            path: path.to_path_buf(),
            reason: e.to_string(),
        })?;
    loaded_json(envelope, path)
}

fn loaded_json(
    envelope: WorldEnvelope,
    path: &Path,
) -> Result<Option<(World, SaveWriter)>, SaveError> {
    let Some(mut world) = envelope.world else {
        return Err(SaveError::Corrupt {
            path: path.to_path_buf(),
            reason: "no world in save".into(),
        });
    };
    world.warm_caches();
    Ok(Some((world, SaveWriter::default())))
}

/// The app's single writer, shared by all callers that hold its world lock.
#[derive(Debug, Default)]
pub struct SaveWriter {
    cursor: Option<compact::Cursor>,
    incremental: bool,
    frame_buffers: compact::FrameBuffers,
    baseline: Option<TurnSaveBaseline>,
}

impl SaveWriter {
    pub(crate) fn capture(&mut self, world: &World) -> Option<SaveAnchor> {
        self.cursor.filter(|cursor| cursor.turn == world.turn)?;
        self.baseline
            .get_or_insert_with(|| TurnSaveBaseline::capture(world));
        Some(SaveAnchor::capture(world))
    }

    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    /// Atomically save the complete world in the game's current storage format.
    /// # Errors
    /// Returns a `SaveError` if the checkpoint cannot be written, or if a
    /// previously opened compact save has changed on disk.
    pub fn checkpoint(&mut self, world: &World, path: &Path) -> Result<(), SaveError> {
        // Keep small villages directly readable as JSON. Once either of the
        // main histories becomes large, migrate on the next successful save.
        self.incremental |= world.events.len() >= 32_768 || world.town.wards().len() >= 512;
        if self.incremental {
            self.cursor = Some(compact::checkpoint(world, path, self.cursor)?);
            self.baseline = None;
            self.frame_buffers.clear_dictionary();
        } else {
            save(world, path)?;
        }
        Ok(())
    }

    pub(crate) fn turn(
        &mut self,
        world: &World,
        path: &Path,
        anchor: Option<&SaveAnchor>,
    ) -> Result<(), SaveError> {
        if let Some((cursor, anchor)) = self
            .cursor
            .zip(anchor)
            .filter(|(cursor, anchor)| cursor.turn == anchor.turn())
        {
            let delta = TurnDelta::with_baseline(anchor, world, self.baseline.as_ref()).map_err(
                |reason| SaveError::Unwritable {
                    path: path.to_path_buf(),
                    reason: reason.into(),
                },
            )?;
            let append = compact::append(path, cursor, world.turn, &delta, &mut self.frame_buffers);
            self.frame_buffers.release_large();
            if let Some(next) = append? {
                if let Some(baseline) = &mut self.baseline {
                    baseline.advance(&delta);
                }
                self.cursor = Some(next);
                return Ok(());
            }
        }
        // Also bridges an unsaved turn or a whole-world observer mutation.
        self.checkpoint(world, path)
    }
}

pub(super) fn io_error(path: &Path, action: &'static str, source: io::Error) -> SaveError {
    SaveError::Io {
        path: path.to_path_buf(),
        action,
        source,
    }
}

pub(super) fn format_error(path: &Path, reason: String) -> SaveError {
    SaveError::Corrupt {
        path: path.to_path_buf(),
        reason,
    }
}

pub(super) fn encode_error(path: &Path, e: serde_json::Error) -> SaveError {
    if e.is_io() {
        io_error(path, "write", e.into())
    } else {
        SaveError::Unwritable {
            path: path.to_path_buf(),
            reason: e.to_string(),
        }
    }
}

/// Inspect a village save file without replacing the active simulation state.
///
/// # Errors
///
/// Returns a `SaveError` under the same conditions as [`load`].
pub fn inspect(path: &Path) -> Result<Option<SaveSummary>, SaveError> {
    let Some(w) = load(path)? else {
        return Ok(None);
    };
    Ok(Some(SaveSummary {
        version: SAVE_VERSION,
        seed: w.seed,
        turn: w.turn,
        day: w.day,
        living: w.population(),
        season: w.season().id().to_owned(),
        weather_kind: w.weather_kind.id().to_owned(),
        halted: w.halted,
    }))
}

/// Check the required floating-point fields before writing JSON: `serde_json`
/// emits non-finite values as null, which cannot be read back into an f32.
///
/// # Errors
///
/// Returns a `SaveError` if a required floating-point field is not finite.
pub fn validate_world(world: &World, path: &Path) -> Result<(), SaveError> {
    let unwritable = |reason| SaveError::Unwritable {
        path: path.to_path_buf(),
        reason,
    };
    if ![world.weather, world.village_morale, world.morale_bias]
        .into_iter()
        .all(f32::is_finite)
    {
        return Err(unwritable("non-finite world weather or morale".into()));
    }
    for (place, state) in &world.places {
        if !state.fertility.is_finite() {
            return Err(unwritable(format!(
                "non-finite fertility at {}",
                place.id()
            )));
        }
    }
    for a in &world.agents {
        if !a.current_floats_are_finite() || !a.facts.confidences_are_finite() {
            return Err(unwritable(format!("non-finite state for agent {}", a.name)));
        }
    }
    Ok(())
}

/// Save a village atomically. Stream the same versioned JSON into a sibling
/// file, flush and sync it, then replace the old save.
///
/// # Errors
///
/// Returns a `SaveError` if validation, serialisation or the write fails.
pub fn save(world: &World, path: &Path) -> Result<(), SaveError> {
    validate_world(world, path)?;
    let envelope = EnvelopeRef {
        version: SAVE_VERSION,
        world,
    };
    ensure_parent(path)?;

    let tmp = temp_path(path);
    if let Err(error) = write_save(&envelope, path, &tmp) {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    fs::rename(&tmp, path).map_err(|source| {
        let _ = fs::remove_file(&tmp);
        SaveError::Io {
            path: path.to_path_buf(),
            action: "replace",
            source,
        }
    })
}

pub(super) fn ensure_parent(path: &Path) -> Result<(), SaveError> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir).map_err(|source| io_error(path, "create", source))?;
    }
    Ok(())
}

fn write_save(envelope: &EnvelopeRef<'_>, path: &Path, tmp: &Path) -> Result<(), SaveError> {
    let write_error = |source| SaveError::Io {
        path: path.to_path_buf(),
        action: "write",
        source,
    };
    let file = fs::File::create(tmp).map_err(write_error)?;
    let mut writer = BufWriter::with_capacity(64 * 1024, file);
    serde_json::to_writer(&mut writer, envelope).map_err(|e| {
        if e.is_io() {
            write_error(io::Error::from(e))
        } else {
            SaveError::Unwritable {
                path: path.to_path_buf(),
                reason: e.to_string(),
            }
        }
    })?;
    writer.flush().map_err(write_error)?;
    writer.get_ref().sync_all().map_err(write_error)
}

/// Remove the save. Returns whether a file was actually cleared, so `/reset`
/// and `--reset` can report what they did.
///
/// # Errors
///
/// Returns a `SaveError` if the file exists but cannot be removed.
pub fn clear(path: &Path) -> Result<bool, SaveError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(SaveError::Io {
            path: path.to_path_buf(),
            action: "remove",
            source,
        }),
    }
}

/// Record that a discontinuity happened, so the observers of the *new* world
/// can see it did not simply begin.
pub fn mark_reset(world: &mut World, cause: &str) {
    world.push_event(Event {
        turn: world.turn,
        actor: "observer".into(),
        place: Place::Granary,
        kind: EventKind::Divine,
        action: "reset".into(),
        text: cause.to_owned().into(),
        spoken: false,
        social: None,
        intensity: None,
        grounded: None,
        divine: true,
    });
}

/// Load the village at `path`, founding a new one at `seed` only when there is
/// no save. `--seed` is ignored when a village exists, because restarting must
/// never replace a living settlement.
///
/// # Errors
///
/// Returns a `SaveError` if an existing save cannot be loaded.
pub fn load_or_found(path: &Path, seed: u64) -> Result<(World, bool), SaveError> {
    Ok(load(path)?.map_or_else(|| (World::founding(seed), false), |world| (world, true)))
}

fn temp_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use society_sim::{Agent, Memory, Promise};
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    /// Temporary directory that removes itself.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "society-persist-{}-{}-{n}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn join(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn append_fixture(path: &Path, size: u32, bytes: &[u8]) {
        let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
        file.write_all(&size.to_le_bytes()).unwrap();
        file.write_all(&(!size).to_le_bytes()).unwrap();
        file.write_all(&crc32fast::hash(bytes).to_le_bytes())
            .unwrap();
        file.write_all(bytes).unwrap();
    }

    fn frame_flags(path: &Path, start: u64) -> u32 {
        use std::io::Read as _;

        let mut file = fs::File::open(path).unwrap();
        file.seek(io::SeekFrom::Start(start)).unwrap();
        let mut word = [0; 4];
        file.read_exact(&mut word).unwrap();
        u32::from_le_bytes(word) & (compact::PACKED_FLAG | compact::DICTIONARY_FLAG)
    }

    #[test]
    fn dictionary_starts_again_after_a_raw_turn_or_a_new_checkpoint() {
        let dir = TempDir::new();
        let path = dir.join("dictionary-boundaries.save");
        let mut world = World::founding(7);
        let mut writer = SaveWriter {
            incremental: true,
            ..SaveWriter::default()
        };
        writer.checkpoint(&world, &path).unwrap();
        for (index, expected) in [
            compact::PACKED_FLAG,
            compact::PACKED_FLAG | compact::DICTIONARY_FLAG,
            0,
            compact::PACKED_FLAG,
            compact::PACKED_FLAG | compact::DICTIONARY_FLAG,
        ]
        .into_iter()
        .enumerate()
        {
            let start = fs::metadata(&path).unwrap().len();
            let anchor = writer.capture(&world).unwrap();
            society_sim::step(&mut world).unwrap();
            if index == 2 {
                let mut event = world.events.last().unwrap().into_owned();
                event.text = "x".repeat(compact::MAX_PACKED_PLAIN as usize).into();
                world.push_event(event);
            }
            writer.turn(&world, &path, Some(&anchor)).unwrap();
            assert_eq!(frame_flags(&path, start), expected);
        }
        assert_eq!(
            serde_json::to_vec(&load(&path).unwrap().unwrap()).unwrap(),
            serde_json::to_vec(&world).unwrap()
        );

        writer.checkpoint(&world, &path).unwrap();
        let start = fs::metadata(&path).unwrap().len();
        let anchor = writer.capture(&world).unwrap();
        society_sim::step(&mut world).unwrap();
        writer.turn(&world, &path, Some(&anchor)).unwrap();
        assert_eq!(frame_flags(&path, start), compact::PACKED_FLAG);
        assert_eq!(
            serde_json::to_vec(&load(&path).unwrap().unwrap()).unwrap(),
            serde_json::to_vec(&world).unwrap()
        );
    }

    #[test]
    fn complete_dictionary_frame_without_its_predecessor_is_rejected() {
        let dir = TempDir::new();
        let path = dir.join("orphan-dictionary.save");
        let mut world = World::founding(7);
        let mut writer = SaveWriter {
            incremental: true,
            ..SaveWriter::default()
        };
        writer.checkpoint(&world, &path).unwrap();
        let anchor = writer.capture(&world).unwrap();
        society_sim::step(&mut world).unwrap();
        let bytes = serde_json::to_vec(&TurnDelta::between(&anchor, &world).unwrap()).unwrap();
        let packed = lz4_flex::block::compress_prepend_size(&bytes);
        append_fixture(
            &path,
            u32::try_from(packed.len()).unwrap() | compact::PACKED_FLAG | compact::DICTIONARY_FLAG,
            &packed,
        );
        assert!(matches!(
            load(&path).unwrap_err(),
            SaveError::Corrupt { reason, .. } if reason.contains("no packed predecessor")
        ));
    }

    #[test]
    fn incremental_turns_reopen_with_exact_history_and_census() {
        let dir = TempDir::new();
        let path = dir.join("village.save");
        let mut world = World::founding(7);
        while (world.town.wards().is_empty() || world.turn % 144 != 141) && world.turn < 3000 {
            society_sim::step(&mut world).unwrap();
        }
        assert_ne!(world.town.wards(), []);
        let year = world.town.census_year();
        let mut writer = SaveWriter {
            incremental: true,
            ..SaveWriter::default()
        };
        writer.checkpoint(&world, &path).unwrap();
        let initial_size = fs::metadata(&path).unwrap().len();
        let mut previous_event_count = world.events.len();
        for _ in 0..20 {
            let anchor = writer.capture(&world).unwrap();
            society_sim::step(&mut world).unwrap();
            writer.turn(&world, &path, Some(&anchor)).unwrap();
            assert!(world.events.len() > previous_event_count);
            previous_event_count = world.events.len();
        }
        assert!(world.town.census_year() > year);
        assert!(fs::metadata(&path).unwrap().len() < initial_size * 2);
        let mut loaded = load(&path).unwrap().unwrap();
        assert_eq!(
            serde_json::to_vec(&world).unwrap(),
            serde_json::to_vec(&loaded).unwrap()
        );
        let expected = society_sim::step(&mut world).unwrap();
        let actual = society_sim::step(&mut loaded).unwrap();
        assert_eq!(
            serde_json::to_vec(&expected).unwrap(),
            serde_json::to_vec(&actual).unwrap()
        );
    }

    #[test]
    fn incomplete_compact_tail_is_discarded_before_appending_again() {
        let dir = TempDir::new();
        let path = dir.join("interrupted.save");
        let mut world = World::founding(7);
        let mut writer = SaveWriter {
            incremental: true,
            ..SaveWriter::default()
        };
        writer.checkpoint(&world, &path).unwrap();
        let anchor = writer.capture(&world).unwrap();
        society_sim::step(&mut world).unwrap();
        writer.turn(&world, &path, Some(&anchor)).unwrap();
        let end = fs::metadata(&path).unwrap().len();
        {
            let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
            let length = 1024_u32 | compact::PACKED_FLAG | compact::DICTIONARY_FLAG;
            file.write_all(&length.to_le_bytes()).unwrap();
            file.write_all(&(!length).to_le_bytes()).unwrap();
            file.write_all(&[0; 5]).unwrap();
        }
        let (mut loaded, mut writer) = open(&path).unwrap().unwrap();
        assert_eq!(world.turn, loaded.turn);
        assert_eq!(
            serde_json::to_vec(&world).unwrap(),
            serde_json::to_vec(&loaded).unwrap()
        );
        let anchor = writer.capture(&loaded).unwrap();
        society_sim::step(&mut loaded).unwrap();
        writer.turn(&loaded, &path, Some(&anchor)).unwrap();
        assert_eq!(frame_flags(&path, end), compact::PACKED_FLAG);
        assert_eq!(load(&path).unwrap().unwrap().turn, 2);
        assert!(fs::metadata(&path).unwrap().len() > end);
    }

    #[test]
    fn a_failed_append_keeps_the_agent_baseline_for_retry() {
        let dir = TempDir::new();
        let path = dir.join("retry.save");
        let mut world = World::founding(7);
        let mut writer = SaveWriter {
            incremental: true,
            ..SaveWriter::default()
        };
        writer.checkpoint(&world, &path).unwrap();
        let anchor = writer.capture(&world).unwrap();
        society_sim::step(&mut world).unwrap();
        writer.turn(&world, &path, Some(&anchor)).unwrap();
        let end = fs::metadata(&path).unwrap().len();
        let anchor = writer.capture(&world).unwrap();
        world.agents[0].trust[0].1 = -0.0;
        world.agents[0]
            .line_ledger
            .push((world.turn, "retry this line".into()));
        world.turn += 1;
        // A conflicting extended file fails the cursor check before the write.
        let outside = fs::OpenOptions::new().write(true).open(&path).unwrap();
        outside.set_len(end + 1).unwrap();
        assert!(writer.turn(&world, &path, Some(&anchor)).is_err());
        outside.set_len(end).unwrap();
        writer.turn(&world, &path, Some(&anchor)).unwrap();
        assert_eq!(
            frame_flags(&path, end),
            compact::PACKED_FLAG | compact::DICTIONARY_FLAG
        );
        assert_eq!(
            serde_json::to_vec(&world).unwrap(),
            serde_json::to_vec(&load(&path).unwrap().unwrap()).unwrap()
        );
    }

    #[test]
    fn a_corrupt_complete_compact_frame_is_a_load_error() {
        let dir = TempDir::new();
        let path = dir.join("corrupt.save");
        let mut world = World::founding(7);
        let mut writer = SaveWriter {
            incremental: true,
            ..SaveWriter::default()
        };
        writer.checkpoint(&world, &path).unwrap();
        let anchor = writer.capture(&world).unwrap();
        society_sim::step(&mut world).unwrap();
        let end_of_checkpoint = fs::metadata(&path).unwrap().len();
        let delta = TurnDelta::between(&anchor, &world).unwrap();
        let payload = serde_json::to_vec(&delta).unwrap();
        append_fixture(&path, u32::try_from(payload.len()).unwrap(), &payload);
        assert_eq!(load(&path).unwrap().unwrap().turn, 1);
        let digit = payload
            .windows(br#""day":0"#.len())
            .position(|w| w == br#""day":0"#)
            .unwrap()
            + br#""day":"#.len();
        let offset = end_of_checkpoint + 12 + digit as u64;
        let mut file = fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.seek(io::SeekFrom::Start(offset)).unwrap();
        file.write_all(b"1").unwrap();
        let err = load(&path).unwrap_err();
        assert!(matches!(err, SaveError::Corrupt { reason, .. } if reason.contains("checksum")));
    }

    #[test]
    fn an_oversized_decoded_record_is_rejected_even_with_a_valid_checksum() {
        let dir = TempDir::new();
        let path = dir.join("invalid-decoded-size.save");
        let mut writer = SaveWriter {
            incremental: true,
            ..SaveWriter::default()
        };
        writer.checkpoint(&World::founding(7), &path).unwrap();
        let mut payload = Vec::from((compact::MAX_PACKED_PLAIN + 1).to_le_bytes());
        payload.push(0);
        append_fixture(&path, 5 | compact::PACKED_FLAG, &payload);
        let err = load(&path).unwrap_err();
        assert!(
            matches!(err, SaveError::Corrupt { reason, .. } if reason.contains("decoded save record length"))
        );
    }

    #[test]
    fn a_second_writer_cannot_replace_a_newer_compact_checkpoint() {
        let dir = TempDir::new();
        let path = dir.join("competing.save");
        let mut world = World::founding(7);
        let mut first = SaveWriter {
            incremental: true,
            ..SaveWriter::default()
        };
        first.checkpoint(&world, &path).unwrap();
        let (stale, mut second) = open(&path).unwrap().unwrap();
        let anchor = first.capture(&world).unwrap();
        society_sim::step(&mut world).unwrap();
        first.turn(&world, &path, Some(&anchor)).unwrap();
        assert!(second.checkpoint(&stale, &path).is_err());
        assert_eq!(load(&path).unwrap().unwrap().turn, world.turn);
    }

    /// A world that differs from the founding in every field the observer can
    /// see: turn, day, weather, halt, trust, promises, scars, events, lineage.
    fn lived_in_world(seed: u64) -> World {
        let mut w = World::founding(seed);
        w.turn = 31;
        w.day = 2;
        w.weather = 1.37;
        w.morale_bias = 0.17;
        w.halted = Some("the last villager died".into());
        w.agent_mut("Ada").unwrap().food = 3;
        w.agent_mut("Ada").unwrap().hunger = 0;
        w.agent_mut("Ada")
            .unwrap()
            .adopt_explicit_goal("raise the granary roof");
        w.agent_mut("Ada").unwrap().set_trust("Bo", 0.35);
        w.agent_mut("Bo").unwrap().promise = Some(Promise {
            to: "Ada".into(),
            text: "half my grain".into(),
            made_turn: 20,
            kept: None,
        });
        w.agent_mut("Bo")
            .unwrap()
            .remember(Memory::scar(9, "You watched Cor starve."));
        let names: Vec<String> = w.agents.iter().map(|a| a.name.clone()).collect();
        let mut child = Agent::new(
            "Ash",
            "cautious; anxious",
            Place::Hut,
            2,
            1,
            27,
            1,
            vec!["Ada".into(), "Bo".into()],
            &names,
        );
        child.set_trust("Ada", 3.25);
        w.agents.push(child);
        w.place_state_mut(Place::Granary).food = 11;
        w.place_state_mut(Place::Market).owner = Some("Sable".into());
        w.push_event(Event {
            turn: 30,
            actor: "Tam".into(),
            place: Place::Woods,
            kind: EventKind::Birth,
            action: "birth".into(),
            text: "Ash was born to Ada and Bo.".into(),
            spoken: false,
            social: None,
            intensity: Some(3.5),
            grounded: None,
            divine: false,
        });
        w
    }

    fn json(w: &World) -> serde_json::Value {
        serde_json::to_value(w).unwrap()
    }

    #[test]
    fn round_trip_preserves_every_observable_field() {
        let dir = TempDir::new();
        let path = dir.join("village.json");
        let world = lived_in_world(7);
        save(&world, &path).unwrap();

        let loaded = load(&path).unwrap().expect("a village");
        assert_eq!(json(&loaded), json(&world));
        assert_eq!(loaded.halted.as_deref(), Some("the last villager died"));
        assert_eq!(loaded.agent("Ash").unwrap().parents, vec!["Ada", "Bo"]);
        assert_eq!(loaded.agent("Ash").unwrap().generation, 1);
    }

    #[test]
    fn a_loaded_village_continues_like_the_uninterrupted_one() {
        use society_sim::{apply, Intent, SocialAct};

        let script = |w: &mut World| {
            let intent = Intent::parse("go:market", Place::Granary).unwrap();
            apply(w, "Ada", &intent, "", SocialAct::None);
            let intent = Intent::parse("speak", Place::Market).unwrap();
            apply(w, "Nell", &intent, "the grain is short", SocialAct::Gossip);
            w.settle();
        };

        let dir = TempDir::new();
        let path = dir.join("village.json");
        let mut uninterrupted = World::founding(41);
        // Start just before a day boundary so the settlement below consumes
        // the RNG for weather: equal outcomes then prove the RNG state itself
        // survived, not just the visible fields.
        uninterrupted.turn = 10;
        save(&uninterrupted, &path).unwrap();
        let mut resumed = load(&path).unwrap().unwrap();

        for _ in 0..3 {
            script(&mut uninterrupted);
            script(&mut resumed);
        }
        assert_eq!(resumed.turn, 13, "the script crosses a day boundary");
        assert!(resumed.day > 0);
        assert_eq!(json(&resumed), json(&uninterrupted));
    }

    #[test]
    fn absent_save_yields_a_fresh_founding_at_the_requested_seed() {
        let dir = TempDir::new();
        let path = dir.join("nothing.json");
        assert!(load(&path).unwrap().is_none());
        let (world, resumed) = load_or_found(&path, 99).unwrap();
        assert!(!resumed);
        assert_eq!(world.seed, 99);
        assert_eq!(world.turn, 0);
        assert_eq!(world.living().count(), 9);
    }

    #[test]
    fn an_existing_save_wins_over_the_seed() {
        let dir = TempDir::new();
        let path = dir.join("village.json");
        let mut world = World::founding(5);
        world.turn = 17;
        save(&world, &path).unwrap();

        let (loaded, resumed) = load_or_found(&path, 1234).unwrap();
        assert!(resumed);
        assert_eq!(loaded.seed, 5);
        assert_eq!(loaded.turn, 17);
    }

    #[test]
    fn corrupt_save_fails_loudly_and_names_the_path() {
        let dir = TempDir::new();
        let path = dir.join("broken.json");
        fs::write(&path, b"{not a world").unwrap();
        let err = load(&path).unwrap_err();
        let text = err.to_string();
        assert!(text.contains(&path.display().to_string()), "{text}");
        assert!(matches!(err, SaveError::Corrupt { .. }));
        // No fallback was written.
        assert_eq!(fs::read(&path).unwrap(), b"{not a world");
    }

    #[test]
    fn portable_envelope_accepts_world_before_version() {
        let dir = TempDir::new();
        let path = dir.join("ordered.json");
        let world = World::founding(7);
        let json_world = serde_json::to_string(&world).unwrap();
        fs::write(
            &path,
            format!("{{\"world\":{json_world}, \"version\":{SAVE_VERSION}}}"),
        )
        .unwrap();
        let loaded = load(&path).unwrap().unwrap();
        assert_eq!(
            serde_json::to_vec(&loaded).unwrap(),
            serde_json::to_vec(&world).unwrap()
        );
    }

    #[test]
    fn wrong_version_fails_loudly_and_names_the_path() {
        let dir = TempDir::new();
        let path = dir.join("future.json");
        fs::write(&path, br#"{"version": 99, "world": {}}"#).unwrap();
        let err = load(&path).unwrap_err();
        let text = err.to_string();
        assert!(text.contains(&path.display().to_string()), "{text}");
        assert!(text.contains("99"), "{text}");
        match err {
            SaveError::Version {
                found, expected, ..
            } => {
                assert_eq!(found, 99);
                assert_eq!(expected, SAVE_VERSION);
            },
            other => panic!("wrong error: {other}"),
        }
    }

    #[test]
    fn an_unwritable_world_never_replaces_a_good_save() {
        let dir = TempDir::new();
        let path = dir.join("village.json");
        let good = lived_in_world(11);
        save(&good, &path).unwrap();
        let before = fs::read(&path).unwrap();

        // NaN cannot survive the JSON round trip: saved as null it would fail
        // to load as an f32, so the save is refused before the target moves.
        let mut broken = good.clone();
        broken.weather = f32::NAN;
        let err = save(&broken, &path).unwrap_err();
        assert!(matches!(err, SaveError::Unwritable { .. }), "{err}");

        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(json(&load(&path).unwrap().unwrap()), json(&good));
        assert!(
            !temp_path(&path).exists(),
            "no partial temp file left behind"
        );
    }

    #[test]
    fn a_nonfinite_historical_fact_does_not_replace_a_valid_snapshot() {
        let dir = TempDir::new();
        let path = dir.join("village.json");
        let mut world = lived_in_world(11);
        save(&world, &path).unwrap();
        let before = fs::read(&path).unwrap();
        let tick = world.turn;
        world.agents[0].record_fact("test", "invalid confidence", tick, f32::INFINITY);
        assert!(matches!(
            save(&world, &path),
            Err(SaveError::Unwritable { .. })
        ));
        assert_eq!(fs::read(&path).unwrap(), before);
        assert!(!temp_path(&path).exists());
    }

    /// An atomic replacement of a larger save carries only the new world.
    #[test]
    fn a_shrinking_village_saves_exactly_its_own_bytes() {
        let dir = TempDir::new();
        let path = dir.join("village.json");
        let mut big = lived_in_world(29);
        for i in 0..40 {
            big.push_event(Event {
                turn: 30,
                actor: format!("Villager {i}").into(),
                place: Place::Market,
                kind: EventKind::Speech,
                action: "speak".into(),
                text: "a long line that makes the save longer than the next one"
                    .repeat(8)
                    .into(),
                spoken: true,
                social: Some("gossip".into()),
                intensity: Some(1.0),
                grounded: Some(1.0),
                divine: false,
            });
        }
        save(&big, &path).unwrap();
        let big_len = fs::metadata(&path).unwrap().len();

        let small = World::founding(29);
        save(&small, &path).unwrap();
        assert!(fs::metadata(&path).unwrap().len() < big_len);
        assert_eq!(json(&load(&path).unwrap().unwrap()), json(&small));

        // Saving over the same file again reuses the hint and must stay exact.
        save(&small, &path).unwrap();
        assert_eq!(json(&load(&path).unwrap().unwrap()), json(&small));
    }

    #[test]
    fn save_creates_the_data_directory() {
        let dir = TempDir::new();
        let path = dir.join("nested/data/village.json");
        save(&World::founding(3), &path).unwrap();
        assert!(path.exists());
    }

    #[test]
    fn clear_removes_the_save_and_reports_what_it_did() {
        let dir = TempDir::new();
        let path = dir.join("village.json");
        assert!(!clear(&path).unwrap(), "nothing to remove yet");
        save(&World::founding(13), &path).unwrap();
        assert!(clear(&path).unwrap());
        assert!(load(&path).unwrap().is_none());
        assert!(!clear(&path).unwrap());
    }

    #[test]
    fn a_reset_is_visible_in_the_new_world() {
        let mut w = World::founding(17);
        let before = w.events.len();
        mark_reset(&mut w, "the observer discarded the village");
        let e = w.events.last().unwrap();
        assert_eq!(e.kind, EventKind::Divine);
        assert!(e.divine);
        assert_eq!(w.events.len(), before + 1);
    }

    #[test]
    fn a_halted_village_reloads_halted() {
        let dir = TempDir::new();
        let path = dir.join("village.json");
        let mut w = World::founding(19);
        w.halt("the last villager died");
        save(&w, &path).unwrap();
        let loaded = load(&path).unwrap().unwrap();
        assert_eq!(loaded.halted.as_deref(), Some("the last villager died"));
    }

    #[test]
    fn inspect_summarizes_saved_village_metadata() {
        let dir = TempDir::new();
        let path = dir.join("village.json");
        assert!(inspect(&path).unwrap().is_none());

        let w = lived_in_world(23);
        save(&w, &path).unwrap();
        let summary = inspect(&path).unwrap().expect("save summary");
        assert_eq!(summary.seed, 23);
        assert_eq!(summary.turn, 31);
        assert_eq!(summary.day, 2);
        assert_eq!(summary.halted.as_deref(), Some("the last villager died"));
    }
}
