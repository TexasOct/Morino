//! Applies cold bookmarks and publishes the live paged reading view.
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, atomic::Ordering},
};

use octarium_api::{ServiceId, SessionKey};
use octarium_sync::PoisonExt;
use octarium_ui_message::{navigation::NavigationView, transcripts::HistoryJoin};

use crate::{
    controller::{details::DemandSlot, mailbox::SessionInbox},
    row::SessionRow,
    viewport_cache,
};

use super::HistoryStatus;

#[derive(Clone, PartialEq)]
pub struct HistoryView {
    pub initial_loading: bool,
    pub status: HistoryStatus,
    pub join: HistoryJoin,
    pub has_earlier: bool,
    pub navigation: NavigationView,
}

pub struct Projection<'a> {
    pub request: u64,
    pub service: &'a ServiceId,
    pub demand: &'a DemandSlot,
    pub pending_hints: &'a HashSet<SessionKey>,
    pub has_snapshot: &'a dyn Fn(&SessionKey) -> bool,
    pub inbox: &'a mut SessionInbox,
    pub bookmarks: &'a viewport_cache::Cache,
    pub viewport_cache: &'a viewport_cache::Cache,
    pub viewport_handoffs: &'a mut viewport_cache::Previews,
    pub published_handoffs: &'a mut viewport_cache::Handoffs,
    pub rows: &'a mut [SessionRow],
    pub history: &'a mut HashMap<SessionKey, HistoryView>,
    pub dirty: &'a mut Vec<SessionKey>,
}

impl Projection<'_> {
    pub fn publish(self) -> bool {
        // Cold restore uses only current rows, never bytes from an unverifiable preview.
        // Commit before publishing the first live frame; don't override a moved
        // preview, an Inspector-only demand, or navigation on an existing reader.
        let visible = self
            .demand
            .lock_or_recover()
            .as_ref()
            .filter(|demand| demand.matches(self.request, Some(self.service)))
            .map(|demand| demand.visible_keys(self.request, Some(self.service)))
            .unwrap_or_else(|| self.pending_hints.iter().cloned().collect());
        for key in visible {
            let handoff_mounted = self.viewport_handoffs.get(&key).is_some_and(|preview| {
                preview.mounted.load(Ordering::Acquire)
                    && self
                        .inbox
                        .resolve_viewport_anchor(
                            &key,
                            &preview.entry.capture,
                            &preview.entry.source,
                        )
                        .is_some()
            });
            if self
                .history
                .get(&key)
                .is_none_or(|view| view.initial_loading)
                && !self.inbox.initial_history_loading(&key)
                && !handoff_mounted
                && (self.has_snapshot)(&key)
                && self.inbox.reading_available(&key)
                && let Some(entry) = self
                    .bookmarks
                    .get(&key)
                    .or_else(|| self.viewport_cache.get(&key))
                && !self.inbox.resume_current_bookmark(&key, &entry.capture)
                && let Some((rows, namespace)) = self.inbox.current_reading(&key, self.service)
                && let Some(row) = self.rows.iter_mut().find(|row| row.key == key)
                && (row.reading_namespace != namespace || !Arc::ptr_eq(&row.transcript, &rows))
            {
                row.transcript = rows;
                row.reading_namespace = namespace;
            }
        }
        let available =
            |key: &SessionKey| (self.has_snapshot)(key) && self.inbox.reading_available(key);
        let previous = self.history.len();
        let removed: Vec<_> = self
            .history
            .keys()
            .filter(|key| !available(key))
            .cloned()
            .collect();
        self.history.retain(|key, _| available(key));
        let mut changed = previous != self.history.len();
        let dirtied = removed;
        for row in self.rows.iter_mut() {
            if !available(&row.key) {
                continue;
            }
            if let Some((rows, namespace)) = self.inbox.current_reading(&row.key, self.service)
                && (row.reading_namespace != namespace || !Arc::ptr_eq(&row.transcript, &rows))
            {
                row.transcript = rows;
                row.reading_namespace = namespace;
                changed = true;
            }
            let paging = self.inbox.history_paging(&row.key);
            let view = HistoryView {
                initial_loading: self.inbox.initial_history_loading(&row.key),
                status: HistoryStatus::from_paging(paging, row.incarnation.unwrap_or_default()),
                join: self
                    .inbox
                    .history_join(&row.key)
                    .unwrap_or(HistoryJoin::NoBoundary),
                has_earlier: paging.is_some_and(|paging| paging.has_older),
                navigation: self.inbox.history_navigation(&row.key).unwrap_or_default(),
            };
            changed |= self.history.get(&row.key) != Some(&view);
            self.history.insert(row.key.clone(), view);
        }
        for (key, preview) in self.viewport_handoffs.drain() {
            // A follow-tail capture is a preview, not a request to pause
            // at its first visible row. A legacy capture carries no intent.
            if preview.entry.capture.following == Some(false)
                && available(&key)
                && let Some(anchor) = self.inbox.resolve_viewport_anchor(
                    &key,
                    &preview.entry.capture,
                    &preview.entry.source,
                )
            {
                self.published_handoffs.insert(
                    key,
                    viewport_cache::Handoff {
                        since: preview.since,
                        anchor,
                    },
                );
                changed = true;
            }
        }
        self.dirty.extend(dirtied);
        changed
    }
}
