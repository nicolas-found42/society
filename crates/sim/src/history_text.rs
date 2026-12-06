//! Save histories repeat names, actions and dialogue. Share identical strings
//! while loading a world; their serialized value and ordering stay the same.

use std::borrow::Borrow;
use std::cell::RefCell;
use std::collections::HashSet;
use std::fmt;
use std::ops::Deref;
use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

thread_local! {
    static STRINGS: RefCell<Option<HashSet<HistoryText>>> = const { RefCell::new(None) };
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
        Self(Arc::new(value.to_owned()))
    }
}

impl From<String> for HistoryText {
    fn from(value: String) -> Self {
        Self(Arc::new(value))
    }
}

impl PartialEq<&str> for HistoryText {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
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
                return HistoryText::from(value);
            };
            if let Some(shared) = table.get(value) {
                return shared.clone();
            }
            let new = HistoryText::from(value);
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
}
