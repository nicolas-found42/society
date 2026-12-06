//! Save histories repeat names, actions and dialogue. Share identical strings
//! while loading a world; their serialized value and ordering stay the same.

use std::borrow::Borrow;
use std::cell::RefCell;
use std::collections::HashSet;
use std::fmt;
use std::hash::{BuildHasher, DefaultHasher, Hash, Hasher, RandomState};
use std::ops::Deref;
use std::rc::Rc;
use std::thread::LocalKey;

use arcstr::ArcStr;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

const RECENT_SLOTS: usize = 2048;
const MAX_RECENT_BYTES: usize = 256;
const CHECKPOINT_TEXT_ENTRIES: usize = 1 << 18;
const CHECKPOINT_TEXT_BYTES: usize = 32 << 20;
const CHECKPOINT_LOOKUP_SLOTS: usize = 512;

thread_local! {
    static STRINGS: RefCell<Option<HashSet<HistoryText>>> = const { RefCell::new(None) };
    static RECENT: RefCell<Vec<Option<HistoryText>>> = RefCell::new(vec![None; RECENT_SLOTS]);
    static CHECKPOINT_INDICES: RefCell<Option<Rc<CheckpointTextIndex>>> = const { RefCell::new(None) };
    static CHECKPOINT_TEXTS: RefCell<Option<CheckpointTextTable>> = const { RefCell::new(None) };
}

fn checkpoint_scope<T: 'static, R>(
    table: &'static LocalKey<RefCell<Option<T>>>,
    value: T,
    run: impl FnOnce() -> R,
) -> R {
    struct Restore<T: 'static> {
        table: &'static LocalKey<RefCell<Option<T>>>,
        previous: Option<T>,
    }

    impl<T> Drop for Restore<T> {
        fn drop(&mut self) {
            self.table.replace(self.previous.take());
        }
    }

    let _restore = Restore {
        table,
        previous: table.replace(Some(value)),
    };
    run()
}

/// Text shared by the archive rows in one compact checkpoint.
#[derive(Debug, Serialize)]
#[serde(transparent)]
pub struct CheckpointTextTable(Vec<HistoryText>);

impl CheckpointTextTable {
    /// Resolve archive text references only while decoding this checkpoint.
    pub fn decode<R>(self, read: impl FnOnce() -> R) -> R {
        checkpoint_scope(&CHECKPOINT_TEXTS, self, read)
    }
}

impl<'de> Deserialize<'de> for CheckpointTextTable {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error as _;

        struct TableVisitor;

        impl<'de> serde::de::Visitor<'de> for TableVisitor {
            type Value = CheckpointTextTable;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a compact checkpoint text table")
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut sequence: A,
            ) -> Result<Self::Value, A::Error> {
                let mut values = Vec::new();
                let mut remaining = CHECKPOINT_TEXT_BYTES;
                while let Some(text) = sequence.next_element_seed(LiteralText)? {
                    if values.len() == CHECKPOINT_TEXT_ENTRIES || text.len() > remaining {
                        return Err(A::Error::custom("checkpoint text table exceeds its limits"));
                    }
                    remaining -= text.len();
                    values.push(text);
                }
                values.shrink_to_fit();
                Ok(CheckpointTextTable(values))
            }
        }

        deserializer.deserialize_seq(TableVisitor)
    }
}

#[derive(Debug)]
struct CheckpointTextIndex {
    table: CheckpointTextTable,
    hash: RandomState,
    // A positive slot holds a one-based ID into the text table, which also
    // owns the value used for collision checks.
    slots: Vec<u32>,
    recent: RefCell<Box<[Option<CheckpointTextHit>]>>,
}

#[derive(Clone, Debug)]
struct CheckpointTextHit {
    text: HistoryText,
    id: u32,
}

impl CheckpointTextIndex {
    fn new() -> Self {
        Self {
            table: CheckpointTextTable(Vec::new()),
            hash: RandomState::new(),
            slots: vec![0; 1024],
            recent: RefCell::new(vec![None; CHECKPOINT_LOOKUP_SLOTS].into_boxed_slice()),
        }
    }

    fn slot(&self, text: &HistoryText) -> usize {
        let mask = self.slots.len() - 1;
        let mut slot = self.hash.hash_one(text.as_str()) as usize & mask;
        while let Some(index) = self.slots[slot].checked_sub(1) {
            if self.table.0[index as usize] == *text {
                break;
            }
            slot = (slot + 1) & mask;
        }
        slot
    }

    fn insert(&mut self, text: &HistoryText) -> bool {
        let mut slot = self.slot(text);
        if self.slots[slot] != 0 {
            return false;
        }
        if self.table.0.len() >= self.slots.len() - self.slots.len() / 4 {
            self.slots = vec![0; self.slots.len() * 2];
            for index in 0..self.table.0.len() {
                let slot = self.slot(&self.table.0[index]);
                self.slots[slot] = index as u32 + 1;
            }
            slot = self.slot(text);
        }
        self.table.0.push(text.clone());
        self.slots[slot] = self.table.0.len() as u32;
        true
    }

    fn reference(&self, text: &HistoryText) -> Option<u32> {
        if text.len() > MAX_RECENT_BYTES {
            return self.slots[self.slot(text)].checked_sub(1);
        }
        // Archive rows often refer to the same few strings. Own a small
        // number of recent aliases so a reused address cannot hit stale text.
        let address = text.allocation_id();
        let hash = (address as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let slot = (hash >> (64 - CHECKPOINT_LOOKUP_SLOTS.ilog2())) as usize;
        let mut recent = self.recent.borrow_mut();
        if let Some(hit) = &recent[slot] {
            if hit.text.allocation_id() == address {
                return Some(hit.id);
            }
        }
        let id = self.slots[self.slot(text)].checked_sub(1)?;
        recent[slot] = Some(CheckpointTextHit {
            text: text.clone(),
            id,
        });
        Some(id)
    }
}

/// Bounded writer lookup over the already allocated event and fact texts.
#[derive(Debug)]
pub struct CheckpointTextEncoder(Rc<CheckpointTextIndex>);

impl CheckpointTextEncoder {
    #[must_use]
    pub fn capture(world: &crate::World) -> Self {
        let mut indices = CheckpointTextIndex::new();
        let mut remaining = CHECKPOINT_TEXT_BYTES;
        let mut collect = |text: &HistoryText| {
            if indices.table.0.len() < CHECKPOINT_TEXT_ENTRIES
                && text.len() <= remaining
                && indices.insert(text)
            {
                remaining -= text.len();
            }
        };
        world.events.visit_text(&mut collect);
        for agent in &world.agents {
            agent.facts.visit_text(&mut collect);
        }
        Self(Rc::new(indices))
    }

    #[must_use]
    pub fn table(&self) -> &CheckpointTextTable {
        &self.0.table
    }

    /// Use table indices for archive text written in the checkpoint body.
    pub fn encode<R>(&self, write: impl FnOnce() -> R) -> R {
        checkpoint_scope(&CHECKPOINT_INDICES, Rc::clone(&self.0), write)
    }
}

pub(crate) struct CheckpointText<'a>(pub &'a HistoryText);

impl Serialize for CheckpointText<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let index = CHECKPOINT_INDICES.with_borrow(|indices| {
            let indices = indices.as_ref()?;
            indices.reference(self.0)
        });
        match index {
            Some(index) => serializer.serialize_u32(index),
            None => self.0.serialize(serializer),
        }
    }
}

/// Decode one saved world's history with a temporary string table.
pub fn intern_history_during<R>(read: impl FnOnce() -> R) -> R {
    struct Scope(bool);

    impl Drop for Scope {
        fn drop(&mut self) {
            if self.0 {
                STRINGS.with_borrow_mut(|strings| {
                    strings.take();
                });
            }
        }
    }

    let entered = STRINGS.with_borrow_mut(|strings| {
        if strings.is_some() {
            false
        } else {
            *strings = Some(HashSet::new());
            true
        }
    });
    let _scope = Scope(entered);
    read()
}

/// Shared string storage for events and facts. The bytes and reference count
/// occupy one allocation behind a single pointer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct HistoryText(ArcStr);

const _: () = assert!(size_of::<HistoryText>() == size_of::<usize>());

impl HistoryText {
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    pub(crate) fn allocation_id(&self) -> usize {
        self.as_str().as_ptr() as usize
    }

    fn recent(text: &str) -> Self {
        if text.len() > MAX_RECENT_BYTES {
            return Self(ArcStr::from(text));
        }
        let mut hash = DefaultHasher::new();
        text.hash(&mut hash);
        let index = (hash.finish() % RECENT_SLOTS as u64) as usize;
        RECENT.with_borrow_mut(|recent| {
            if let Some(shared) = &recent[index] {
                if shared.as_str() == text {
                    return shared.clone();
                }
            }
            // Only the cache's reference is replaced. All history records
            // retain their previous text when a slot is reused.
            let shared = Self(ArcStr::from(text));
            recent[index] = Some(shared.clone());
            shared
        })
    }
}

impl Borrow<str> for HistoryText {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl Deref for HistoryText {
    type Target = str;

    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for HistoryText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl From<&str> for HistoryText {
    fn from(value: &str) -> Self {
        Self::recent(value)
    }
}

impl From<String> for HistoryText {
    fn from(value: String) -> Self {
        Self::recent(&value)
    }
}

impl PartialEq<&str> for HistoryText {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl PartialEq<str> for HistoryText {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<String> for HistoryText {
    fn eq(&self, other: &String) -> bool {
        self.as_str() == other
    }
}

impl Serialize for HistoryText {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

struct TextVisitor;

struct LiteralText;

impl<'de> serde::de::DeserializeSeed<'de> for LiteralText {
    type Value = HistoryText;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_str(TextVisitor)
    }
}

impl serde::de::Visitor<'_> for TextVisitor {
    type Value = HistoryText;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("history text")
    }

    fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<HistoryText, E> {
        Ok(STRINGS.with_borrow_mut(|strings| {
            let Some(table) = strings else {
                return HistoryText::recent(value);
            };
            if let Some(shared) = table.get(value) {
                return shared.clone();
            }
            let new = HistoryText(ArcStr::from(value));
            table.insert(new.clone());
            new
        }))
    }

    fn visit_u64<E: serde::de::Error>(self, index: u64) -> Result<HistoryText, E> {
        CHECKPOINT_TEXTS
            .with_borrow(|table| {
                let index = usize::try_from(index).ok()?;
                table.as_ref()?.0.get(index).cloned()
            })
            .ok_or_else(|| E::custom("invalid checkpoint text index"))
    }
}

impl<'de> Deserialize<'de> for HistoryText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if CHECKPOINT_TEXTS.with_borrow(Option::is_some) {
            deserializer.deserialize_any(TextVisitor)
        } else {
            deserializer.deserialize_str(TextVisitor)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkpoint_shares_equal_text_from_separate_allocations() {
        let original = HistoryText(ArcStr::from("An equal checkpoint line"));
        let alias = HistoryText(ArcStr::from("An equal checkpoint line"));
        let other = HistoryText(ArcStr::from("A distinct checkpoint line"));
        assert_ne!(original.allocation_id(), alias.allocation_id());
        let mut index = CheckpointTextIndex::new();
        assert!(index.insert(&original));
        assert!(!index.insert(&alias));
        assert!(index.insert(&other));
        let encoded = CheckpointTextEncoder(Rc::new(index));
        assert_eq!(encoded.table().0.len(), 2);
        encoded.encode(|| {
            for (text, wire) in [(&original, "0"), (&alias, "0"), (&other, "1")] {
                assert_eq!(serde_json::to_string(&CheckpointText(text)).unwrap(), wire);
            }
        });
    }

    #[test]
    fn checkpoint_write_indices_survive_growth_and_keep_missing_text_literal() {
        let mut index = CheckpointTextIndex::new();
        let values: Vec<_> = (0..3_000)
            .map(|number| HistoryText::from(format!("caption {number}")))
            .collect();
        for value in &values {
            assert!(index.insert(value));
        }
        for (expected, value) in values.iter().enumerate() {
            assert!(!index.insert(value));
            assert_eq!(index.slots[index.slot(value)], expected as u32 + 1);
        }
        let absent = HistoryText::from("unlisted text");
        let encoded = CheckpointTextEncoder(Rc::new(index));
        encoded.encode(|| {
            assert_eq!(
                serde_json::to_string(&CheckpointText(&values[2_000])).unwrap(),
                "2000"
            );
            assert_eq!(
                serde_json::to_string(&CheckpointText(&absent)).unwrap(),
                "\"unlisted text\""
            );
        });
    }

    #[test]
    fn repeated_history_strings_share_an_allocation_and_keep_their_json() {
        let json = br#"["spoken text","another phrase","spoken text"]"#;
        let history: Vec<HistoryText> =
            intern_history_during(|| serde_json::from_slice(json)).unwrap();
        assert_eq!(history[0].allocation_id(), history[2].allocation_id());
        assert_ne!(history[0].allocation_id(), history[1].allocation_id());
        assert_eq!(serde_json::to_vec(&history).unwrap(), json);
    }

    #[test]
    fn live_strings_reuse_storage_without_retaining_unbounded_input() {
        let first = HistoryText::from(String::from("Ada"));
        let repeated = HistoryText::from("Ada");
        assert_eq!(first.allocation_id(), repeated.allocation_id());
        let long = "a".repeat(MAX_RECENT_BYTES + 1);
        let a = HistoryText::from(long.as_str());
        let b = HistoryText::from(long);
        assert_eq!(a, b);
        assert_ne!(a.allocation_id(), b.allocation_id());
        let mut reserved = String::with_capacity(MAX_RECENT_BYTES * 8);
        reserved.push_str("preallocated input");
        let cached = HistoryText::from(reserved);
        assert_eq!(
            cached.allocation_id(),
            HistoryText::from("preallocated input").allocation_id()
        );
        for index in 0..RECENT_SLOTS * 2 {
            let _ = HistoryText::from(index.to_string());
        }
        assert_eq!(first.as_str(), "Ada");
        RECENT.with_borrow(|cache| assert_eq!(cache.len(), RECENT_SLOTS));
    }

    #[test]
    fn empty_and_long_unicode_text_keep_exact_hash_and_bytes() {
        let long = "é\0雪".repeat(MAX_RECENT_BYTES);
        let original = ["", long.as_str(), "", long.as_str()];
        let bytes = serde_json::to_vec(&original).unwrap();
        let loaded: Vec<HistoryText> =
            intern_history_during(|| serde_json::from_slice(&bytes)).unwrap();
        assert_eq!(serde_json::to_vec(&loaded).unwrap(), bytes);
        assert_eq!(loaded[0].allocation_id(), loaded[2].allocation_id());
        assert_eq!(loaded[1].allocation_id(), loaded[3].allocation_id());
        assert_ne!(loaded[0].allocation_id(), loaded[1].allocation_id());
        let indexed: HashSet<_> = loaded.into_iter().collect();
        assert_eq!(indexed.len(), 2);
        assert!(indexed.contains(""));
        assert!(indexed.contains(long.as_str()));
    }
}
