//! Applies cold bookmarks and publishes the live paged reading view.
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, atomic::Ordering},
};

use octarium_api::{ServiceId, SessionKey};
use octarium_sync::PoisonExt;
use octarium_ui_message::{navigation::NavigationView, transcripts::HistoryJoin};

use crate::{
    controller::{SessionController, details::DemandSlot, mailbox::SessionInbox},
    reading::row::SessionRow,
    reading::viewport_cache,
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

pub struct HistoryProjection<'a> {
    pub request: u64,
    pub service: &'a ServiceId,
    pub demand: &'a DemandSlot,
    pub pending_hints: &'a HashSet<SessionKey>,
    pub has_snapshot: &'a dyn Fn(&SessionKey) -> bool,
    pub bookmarks: &'a viewport_cache::Cache,
    pub viewport_cache: &'a viewport_cache::Cache,
    pub viewport_handoffs: &'a mut viewport_cache::Previews,
    pub published_handoffs: &'a mut viewport_cache::Handoffs,
    pub rows: &'a mut [SessionRow],
    pub history: &'a mut HashMap<SessionKey, HistoryView>,
    pub dirty: &'a mut Vec<SessionKey>,
}

impl SessionInbox {
    pub fn project_history(
        &mut self,
        owner: &SessionController,
        invalidated: impl FnOnce() -> bool,
        projection: HistoryProjection<'_>,
    ) -> bool {
        // Keep the previous reading until an authoritative observation replaces it.
        let observation = owner.workspace_observation();
        if observation.snapshot.is_none()
            || observation.closed
            || observation.released
            || invalidated()
        {
            return false;
        }
        // Cold restore uses only current rows, never bytes from an unverifiable preview.
        // Commit before publishing the first live frame; don't override a moved
        // preview, an Inspector-only demand, or navigation on an existing reader.
        let visible = projection
            .demand
            .lock_or_recover()
            .as_ref()
            .filter(|demand| demand.matches(projection.request, Some(projection.service)))
            .map(|demand| demand.visible_keys(projection.request, Some(projection.service)))
            .unwrap_or_else(|| projection.pending_hints.iter().cloned().collect());
        for key in visible {
            let handoff_mounted = projection
                .viewport_handoffs
                .get(&key)
                .is_some_and(|preview| {
                    preview.mounted.load(Ordering::Acquire)
                        && self
                            .resolve_viewport_anchor(
                                &key,
                                &preview.entry.capture,
                                &preview.entry.source,
                            )
                            .is_some()
                });
            if projection
                .history
                .get(&key)
                .is_none_or(|view| view.initial_loading)
                && !self.initial_history_loading(&key)
                && !handoff_mounted
                && (projection.has_snapshot)(&key)
                && self.reading_available(&key)
                && let Some(entry) = projection
                    .bookmarks
                    .get(&key)
                    .or_else(|| projection.viewport_cache.get(&key))
                && !self.resume_current_bookmark(&key, &entry.capture)
                && let Some((rows, namespace)) = self.current_reading(&key, projection.service)
                && let Some(row) = projection.rows.iter_mut().find(|row| row.key == key)
                && (row.reading_namespace != namespace || !Arc::ptr_eq(&row.transcript, &rows))
            {
                row.transcript = rows;
                row.reading_namespace = namespace;
            }
        }
        let available =
            |key: &SessionKey| (projection.has_snapshot)(key) && self.reading_available(key);
        let previous = projection.history.len();
        let removed: Vec<_> = projection
            .history
            .keys()
            .filter(|key| !available(key))
            .cloned()
            .collect();
        projection.history.retain(|key, _| available(key));
        let mut changed = previous != projection.history.len();
        let dirtied = removed;
        for row in projection.rows.iter_mut() {
            if !available(&row.key) {
                continue;
            }
            if let Some((rows, namespace)) = self.current_reading(&row.key, projection.service)
                && (row.reading_namespace != namespace || !Arc::ptr_eq(&row.transcript, &rows))
            {
                row.transcript = rows;
                row.reading_namespace = namespace;
                changed = true;
            }
            let paging = self.history_paging(&row.key);
            let view = HistoryView {
                initial_loading: self.initial_history_loading(&row.key),
                status: HistoryStatus::from_paging(paging, row.incarnation.unwrap_or_default()),
                join: self
                    .history_join(&row.key)
                    .unwrap_or(HistoryJoin::NoBoundary),
                has_earlier: paging.is_some_and(|paging| paging.has_older),
                navigation: self.history_navigation(&row.key).unwrap_or_default(),
            };
            changed |= projection.history.get(&row.key) != Some(&view);
            projection.history.insert(row.key.clone(), view);
        }
        for (key, preview) in projection.viewport_handoffs.drain() {
            // A follow-tail capture is a preview, not a request to pause
            // at its first visible row. A legacy capture carries no intent.
            if preview.entry.capture.following == Some(false)
                && available(&key)
                && let Some(anchor) = self.resolve_viewport_anchor(
                    &key,
                    &preview.entry.capture,
                    &preview.entry.source,
                )
            {
                projection.published_handoffs.insert(
                    key,
                    viewport_cache::Handoff {
                        since: preview.since,
                        anchor,
                    },
                );
                changed = true;
            }
        }
        projection.dirty.extend(dirtied);
        changed
    }
}
