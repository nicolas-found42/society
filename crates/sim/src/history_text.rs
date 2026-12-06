//! Save histories repeat names, actions and dialogue. Share identical strings
//! while loading a world; their serialized value and ordering stay the same.

use std::borrow::Borrow;
use std::cell::RefCell;
use std::collections::HashSet;
use std::fmt;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Deref;

use arcstr::ArcStr;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

const RECENT_SLOTS: usize = 2048;
const MAX_RECENT_BYTES: usize = 256;

thread_local! {
    static STRINGS: RefCell<Option<HashSet<HistoryText>>> = const { RefCell::new(None) };
    static RECENT: RefCell<Vec<Option<HistoryText>>> = RefCell::new(vec![None; RECENT_SLOTS]);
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
}

impl<'de> Deserialize<'de> for HistoryText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_str(TextVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
