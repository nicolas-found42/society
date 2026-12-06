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
mod tests;
