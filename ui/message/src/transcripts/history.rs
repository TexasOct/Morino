//! Read-only ancestry joining. Pages are append order, not branch authority.
use std::collections::HashMap;

use octarium_api::snapshots::SessionSnapshot;
use octarium_domain::{
    TimelineItem,
    session::history::{EntryMeta, SessionEntry},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryJoin {
    NoBoundary,
    Joined { missing: bool },
    Invalid,
}

/// Proof metadata only for the currently rendered bounded window, never payloads
/// from evicted pages. Reader and canonical boundary changes invalidate the proof.
#[derive(Clone, Default)]
pub(super) struct Trail {
    reader: u64,
    boundary: Option<(String, Option<String>)>,
    links: Vec<(String, Option<String>)>,
    /// Only the last bounded recent suffix: exact bridges as its edge moves.
    recent: Vec<(String, Option<String>)>,
}

impl Trail {
    pub(super) fn retain_observed(
        &mut self,
        snapshot: &SessionSnapshot,
        retained: &[String],
        reader: u64,
    ) {
        if reader == 0 {
            return;
        }
        self.reader = reader;
        for meta in &snapshot.conversation.history_entries {
            if let Some(id) = &meta.id
                && retained.contains(id)
                && !self.links.iter().any(|(known, _)| known == id)
            {
                self.links.push((id.clone(), meta.parent_id.clone()));
            }
        }
        self.links.retain(|(id, _)| retained.contains(id));
        self.recent = snapshot
            .conversation
            .history_entries
            .iter()
            .filter_map(|meta| meta.id.clone().map(|id| (id, meta.parent_id.clone())))
            .take(64)
            .collect();
        self.boundary = snapshot
            .conversation
            .timeline
            .iter()
            .find_map(|item| match item {
                TimelineItem::Message(message) | TimelineItem::HistoryMessage(message) => {
                    message.source_entry_id.as_ref()
                }
                TimelineItem::Compaction(item) => item.producer_id().and_then(|id| {
                    snapshot
                        .conversation
                        .history_entries
                        .iter()
                        .find_map(|meta| {
                            (meta.id.as_deref() == Some(id))
                                .then_some(meta.id.as_ref())
                                .flatten()
                        })
                }),
                _ => None,
            })
            .and_then(|id| {
                snapshot
                    .conversation
                    .history_entries
                    .iter()
                    .find(|meta| meta.id.as_ref() == Some(id))
                    .map(|meta| (id.clone(), meta.parent_id.clone()))
            });
    }

    pub(super) fn retain_bookmark(
        &mut self,
        snapshot: &SessionSnapshot,
        meta: &EntryMeta,
        reader: u64,
    ) {
        self.retain_observed(snapshot, &[], reader);
        if let Some(id) = &meta.id {
            self.links.push((id.clone(), meta.parent_id.clone()));
        }
    }

    pub(super) fn proves_entry(&self, id: &str) -> bool {
        self.links.iter().any(|(key, _)| key == id)
    }

    /// Find the newest previously verified `(id, parent_id)` inside `entries`
    /// so a sliding window can record a single verified checkpoint when evicting
    /// newer entries without keeping evicted payloads or unbounded ID trails.
    pub(super) fn newest_verified_in(
        &self,
        entries: &[SessionEntry],
    ) -> Option<(String, Option<String>)> {
        let mut by_id = HashMap::new();
        for entry in entries {
            if let Some(id) = entry.meta.id.as_deref() {
                by_id
                    .entry(id)
                    .and_modify(|slot| *slot = None)
                    .or_insert(Some(entry));
            }
        }
        self.links.iter().rev().find_map(|(id, parent)| {
            by_id
                .get(id.as_str())
                .copied()
                .flatten()
                .filter(|entry| entry.meta.parent_id == *parent)
                .map(|_| (id.clone(), parent.clone()))
        })
    }

    /// Restore one previously verified descendant checkpoint under the same
    /// reader so a downward window slide can extend its projected ancestry
    /// toward the live boundary.
    pub(super) fn advance_verified_leaf(&mut self, leaf: (String, Option<String>), reader: u64) {
        if reader != 0
            && self.reader == reader
            && !self
                .links
                .iter()
                .any(|(id, parent)| id == &leaf.0 && parent == &leaf.1)
        {
            self.links.push(leaf);
        }
    }
}
