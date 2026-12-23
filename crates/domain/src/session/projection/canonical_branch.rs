//! Proof-carrying reconstruction of the confirmed canonical message branch.

use std::collections::{HashMap, HashSet};

use super::{ConversationSnapshot, ConversationState};
use crate::session::history::CanonicalEntryKind;

impl ConversationState {
    /// Pending observations are not native-branch proof. Borrow only IDs;
    /// a bookmark lookup must not clone the conversation or pending bodies.
    pub fn pending_history_ids(&self) -> impl Iterator<Item = &str> {
        self.pending_appended_entries
            .iter()
            .chain(&self.pending_history_updates)
            .filter_map(|entry| entry.meta.id.as_deref())
    }

    /// Whether a provisional appended observation still awaits a correlated
    /// history response before it can serve as confirmed history.
    pub fn has_pending_appended_entries(&self) -> bool {
        !self.pending_appended_entries.is_empty()
    }
}

impl ConversationSnapshot {
    /// Reconstruct the confirmed current branch as native message entry IDs.
    ///
    /// Returns `None` unless the snapshot proves a complete branch: a confirmed
    /// leaf exists, every entry on its parent chain is present, no nonempty ID is
    /// duplicated, and no unconfirmed append or update could replace a branch
    /// entry. Other-classified entries are proven non-messages and omitted;
    /// `Unknown` anywhere on the chain leaves completeness unproven.
    ///
    /// A missing leaf is not proof of empty history, and a full-history apply
    /// mode is not itself completeness evidence.
    pub fn canonical_branch_messages(&self) -> Option<Vec<String>> {
        let leaf = self.leaf_id.as_deref()?;
        let mut by_id = HashMap::new();
        for meta in &self.history_entries {
            let Some(id) = meta.id.as_deref().filter(|id| !id.is_empty()) else {
                continue;
            };
            if by_id.insert(id, meta).is_some() {
                return None;
            }
        }

        let pending_ids = self
            .pending_appended_entries
            .iter()
            .chain(&self.pending_history_updates)
            .filter_map(|entry| entry.meta.id.as_deref())
            .filter(|id| !id.is_empty())
            .collect::<HashSet<_>>();

        let mut visited = HashSet::new();
        let mut messages = Vec::new();
        let mut cursor = leaf;
        loop {
            if !visited.insert(cursor) || pending_ids.contains(cursor) {
                return None;
            }
            let meta = by_id.get(cursor)?;
            match meta.canonical_kind {
                CanonicalEntryKind::Unknown => return None,
                CanonicalEntryKind::Message => messages.push(cursor.to_owned()),
                CanonicalEntryKind::Other => {}
            }
            let Some(parent) = meta.parent_id.as_deref() else {
                break;
            };
            cursor = parent;
        }
        messages.reverse();
        Some(messages)
    }
}
