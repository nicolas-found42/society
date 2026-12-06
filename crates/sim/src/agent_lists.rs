//! Carry substantial agent lists forward from the preceding committed state.

use std::borrow::Cow;

use serde::{Deserialize, Serialize};

use crate::{Agent, Belief, Memory, RelationDetail};

#[derive(Debug, Deserialize, Serialize)]
struct Edit<'a, T: Clone> {
    previous_len: usize,
    start: usize,
    remove: usize,
    items: Cow<'a, [T]>,
}

impl<'a, T: Clone> Edit<'a, T> {
    fn between(before: &[T], after: &'a [T], same: impl Fn(&T, &T) -> bool) -> Option<Self> {
        let start = before
            .iter()
            .zip(after)
            .take_while(|(l, r)| same(l, r))
            .count();
        let old = &before[start..];
        let new = &after[start..];
        if old.is_empty() && new.is_empty() {
            return None;
        }
        let suffix = old
            .iter()
            .rev()
            .zip(new.iter().rev())
            .take_while(|(l, r)| same(l, r))
            .count();
        Some(Self {
            previous_len: before.len(),
            start,
            remove: old.len() - suffix,
            items: Cow::Borrowed(&new[..new.len() - suffix]),
        })
    }

    fn valid(&self, len: usize) -> bool {
        len == self.previous_len
            && len
                .checked_sub(self.start)
                .is_some_and(|rest| self.remove <= rest)
    }

    fn apply(self, list: &mut Vec<T>) {
        list.splice(
            self.start..self.start + self.remove,
            self.items.into_owned(),
        );
    }

    fn copy_into(&self, list: &mut Vec<T>) {
        list.splice(
            self.start..self.start + self.remove,
            self.items.iter().cloned(),
        );
    }
}

#[derive(Debug)]
pub(crate) struct AgentLists {
    memories: Vec<Memory>,
    relations: Vec<RelationDetail>,
    beliefs: Vec<Belief>,
    trust: Vec<(String, f32)>,
    line_ledger: Vec<(u64, String)>,
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct ListPatch<'a> {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    memories: Option<Edit<'a, Memory>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    relations: Option<Edit<'a, RelationDetail>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    beliefs: Option<Edit<'a, Belief>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    trust: Option<Edit<'a, (String, f32)>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    line_ledger: Option<Edit<'a, (u64, String)>>,
}

impl AgentLists {
    pub(crate) fn capture(agent: &Agent) -> Self {
        Self {
            memories: agent.memories.clone(),
            relations: agent.relations.clone(),
            beliefs: agent.beliefs.clone(),
            trust: agent.trust.clone(),
            line_ledger: agent.line_ledger.clone(),
        }
    }

    pub(crate) fn advance(&mut self, patch: &ListPatch<'_>) {
        if let Some(edit) = &patch.memories {
            edit.copy_into(&mut self.memories);
        }
        if let Some(edit) = &patch.relations {
            edit.copy_into(&mut self.relations);
        }
        if let Some(edit) = &patch.beliefs {
            edit.copy_into(&mut self.beliefs);
        }
        if let Some(edit) = &patch.trust {
            edit.copy_into(&mut self.trust);
        }
        if let Some(edit) = &patch.line_ledger {
            edit.copy_into(&mut self.line_ledger);
        }
    }
}

impl<'a> ListPatch<'a> {
    pub(crate) fn between(before: &AgentLists, after: &'a Agent) -> Self {
        Self {
            memories: Edit::between(&before.memories, &after.memories, same_memory),
            relations: Edit::between(&before.relations, &after.relations, same_relation),
            beliefs: Edit::between(&before.beliefs, &after.beliefs, Belief::eq),
            trust: Edit::between(&before.trust, &after.trust, |left, right| {
                left.1.to_bits() == right.1.to_bits() && left.0 == right.0
            }),
            line_ledger: Edit::between(
                &before.line_ledger,
                &after.line_ledger,
                <(u64, String)>::eq,
            ),
        }
    }

    pub(crate) fn matches(&self, previous: &Agent, state: &Agent) -> bool {
        state.memories.is_empty()
            && state.relations.is_empty()
            && state.beliefs.is_empty()
            && state.trust.is_empty()
            && state.line_ledger.is_empty()
            && self
                .memories
                .as_ref()
                .is_none_or(|edit| edit.valid(previous.memories.len()))
            && self
                .relations
                .as_ref()
                .is_none_or(|edit| edit.valid(previous.relations.len()))
            && self
                .beliefs
                .as_ref()
                .is_none_or(|edit| edit.valid(previous.beliefs.len()))
            && self
                .trust
                .as_ref()
                .is_none_or(|edit| edit.valid(previous.trust.len()))
            && self
                .line_ledger
                .as_ref()
                .is_none_or(|edit| edit.valid(previous.line_ledger.len()))
    }

    pub(crate) fn apply(self, previous: &mut Agent, state: &mut Agent) {
        state.memories = std::mem::take(&mut previous.memories);
        state.relations = std::mem::take(&mut previous.relations);
        state.beliefs = std::mem::take(&mut previous.beliefs);
        state.trust = std::mem::take(&mut previous.trust);
        state.line_ledger = std::mem::take(&mut previous.line_ledger);
        if let Some(edit) = self.memories {
            edit.apply(&mut state.memories);
        }
        if let Some(edit) = self.relations {
            edit.apply(&mut state.relations);
        }
        if let Some(edit) = self.beliefs {
            edit.apply(&mut state.beliefs);
        }
        if let Some(edit) = self.trust {
            edit.apply(&mut state.trust);
        }
        if let Some(edit) = self.line_ledger {
            edit.apply(&mut state.line_ledger);
        }
    }

    pub(crate) fn finite(&self) -> bool {
        self.memories.as_ref().is_none_or(|edit| {
            edit.items
                .iter()
                .all(|m| m.salience.is_finite() && m.valence.is_finite())
        }) && self.relations.as_ref().is_none_or(|edit| {
            edit.items.iter().all(|r| {
                [r.affinity, r.respect, r.grudge, r.credibility]
                    .into_iter()
                    .all(f32::is_finite)
            })
        }) && self
            .trust
            .as_ref()
            .is_none_or(|edit| edit.items.iter().all(|(_, trust)| trust.is_finite()))
    }
}

// Float equality must distinguish signed zeros to preserve portable exports.
fn same_memory(left: &Memory, right: &Memory) -> bool {
    let Memory {
        turn,
        text,
        salience,
        kind,
        permanent,
        accesses,
        last_access,
        valence,
        tags,
    } = left;
    *turn == right.turn
        && *kind == right.kind
        && *permanent == right.permanent
        && *accesses == right.accesses
        && *last_access == right.last_access
        && salience.to_bits() == right.salience.to_bits()
        && valence.to_bits() == right.valence.to_bits()
        && *text == right.text
        && *tags == right.tags
}

fn same_relation(left: &RelationDetail, right: &RelationDetail) -> bool {
    let RelationDetail {
        other,
        affinity,
        respect,
        grudge,
        kinship,
        credibility,
    } = left;
    affinity.to_bits() == right.affinity.to_bits()
        && respect.to_bits() == right.respect.to_bits()
        && grudge.to_bits() == right.grudge.to_bits()
        && credibility.to_bits() == right.credibility.to_bits()
        && *kinship == right.kinship
        && *other == right.other
}
