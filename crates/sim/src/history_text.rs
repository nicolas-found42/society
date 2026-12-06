//! Save histories repeat names, actions and dialogue. Share identical strings
//! while loading a world; their serialized value and ordering stay the same.

use std::borrow::Borrow;
use std::cell::RefCell;
use std::collections::HashSet;
use std::fmt;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Deref;
use std::sync::Arc;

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

/// Shared string storage for persistent events and facts. Keeping the length
/// in the shared allocation leaves one pointer in each history record.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
#[allow(
    clippy::rc_buffer,
    reason = "one pointer per history entry saves space when a million entries share a few strings"
)]
pub struct HistoryText(Arc<String>);

impl HistoryText {
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    pub(crate) fn allocation_id(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }

    fn recent(value: impl AsRef<str> + Into<String>) -> Self {
        let text = value.as_ref();
        if text.len() > MAX_RECENT_BYTES {
            return Self(Arc::new(value.into()));
        }
        let mut hash = DefaultHasher::new();
        text.hash(&mut hash);
        let index = (hash.finish() % RECENT_SLOTS as u64) as usize;
        RECENT.with_borrow_mut(|recent| {
            if let Some(shared) = &recent[index] {
                if shared.as_str() == value.as_ref() {
                    return shared.clone();
                }
            }
            // Only the cache's reference is replaced. All history records
            // retain their previous text when a slot is reused.
            let mut owned = value.into();
            if owned.capacity() > MAX_RECENT_BYTES {
                owned = owned.into_boxed_str().into_string();
            }
            let shared = Self(Arc::new(owned));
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
        Self::recent(value)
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
            let new = HistoryText(Arc::new(value.to_owned()));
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
        assert!(Arc::ptr_eq(&history[0].0, &history[2].0));
        assert!(!Arc::ptr_eq(&history[0].0, &history[1].0));
        assert_eq!(serde_json::to_vec(&history).unwrap(), json);
    }

    #[test]
    fn live_strings_reuse_storage_without_retaining_unbounded_input() {
        let first = HistoryText::from(String::from("Ada"));
        let repeated = HistoryText::from("Ada");
        assert!(Arc::ptr_eq(&first.0, &repeated.0));
        let long = "a".repeat(MAX_RECENT_BYTES + 1);
        let a = HistoryText::from(long.as_str());
        let b = HistoryText::from(long);
        assert_eq!(a, b);
        assert!(!Arc::ptr_eq(&a.0, &b.0));
        let mut reserved = String::with_capacity(MAX_RECENT_BYTES * 8);
        reserved.push_str("preallocated input");
        let cached = HistoryText::from(reserved);
        assert!(cached.0.capacity() <= MAX_RECENT_BYTES);
        assert!(Arc::ptr_eq(
            &cached.0,
            &HistoryText::from("preallocated input").0
        ));
        for index in 0..RECENT_SLOTS * 2 {
            let _ = HistoryText::from(index.to_string());
        }
        assert_eq!(first.as_str(), "Ada");
        RECENT.with_borrow(|cache| assert_eq!(cache.len(), RECENT_SLOTS));
    }
}
