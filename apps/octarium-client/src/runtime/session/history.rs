//! Publication of the client's saved-history paging and navigation views.
//!
//! Page ownership lives in `octarium_ui_sessions::controller::history`; this
//! module only translates that state into the worker publication.
use octarium_sync::PoisonExt;
use octarium_ui_message::{navigation::NavigationView, transcripts::HistoryJoin};

use crate::runtime::*;

#[derive(Clone, PartialEq)]
pub(crate) struct HistoryView {
    pub(crate) initial_loading: bool,
    pub(crate) status: crate::HistoryStatus,
    pub(crate) join: HistoryJoin,
    pub(crate) has_earlier: bool,
    pub(crate) navigation: NavigationView,
}

impl Worker {
    pub(super) fn remember_viewports(&mut self, keys: impl IntoIterator<Item = SessionKey>) {
        for key in keys {
            if let Some((marker, source)) = self.inbox.reading_marker(&key) {
                self.bookmarks.capture(&key, &marker, source);
            }
            // A passive sample of the fallback tail must not erase the old bookmark.
            if let Some((capture, source)) = self.inbox.stamped_viewport(&key) {
                self.viewport_cache.capture(&key, capture, source);
            }
        }
    }

    pub(in crate::runtime) fn project_history(&mut self) -> bool {
        let Some(observation) = &self.observation else {
            return false;
        };
        // An observer that has not supplied its bootstrap is not an empty
        // authoritative membership list. Keep parked readings during acquisition.
        if observation.snapshot().is_none() {
            return false;
        }
        // A closed or released observation is not an authoritative "no reading"
        // fact. Retain the last rendered history until a new observation
        // replaces it, so a transport loss never blanks the transcript.
        let state = observation.sessions.workspace_observation();
        if state.closed || state.released || observation.workspace.invalidation().is_some() {
            // A failed or closed observation is not an authoritative "no
            // reading" fact. Keep the last history view until a new
            // observation replaces it.
            return false;
        }
        // Cold restore uses only current rows, never bytes from an unverifiable preview.
        // Commit before publishing the first live frame; don't override a moved
        // preview, an Inspector-only demand, or navigation on an existing reader.
        let visible = self
            .reading_demand
            .lock_or_recover()
            .as_ref()
            .filter(|demand| demand.matches(self.model.request, Some(&observation.service)))
            .map(|demand| demand.visible_keys(self.model.request, Some(&observation.service)))
            .unwrap_or_else(|| observation.pending_hints.iter().cloned().collect());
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
                .model
                .history
                .get(&key)
                .is_none_or(|view| view.initial_loading)
                && !self.inbox.initial_history_loading(&key)
                && !handoff_mounted
                && self.snapshots.contains_key(&key)
                && self.inbox.reading_available(&key)
                && let Some(entry) = self
                    .bookmarks
                    .get(&key)
                    .or_else(|| self.viewport_cache.get(&key))
                && !self.inbox.resume_current_bookmark(&key, &entry.capture)
                && let Some((rows, namespace)) =
                    self.inbox.current_reading(&key, &observation.service)
                && let Some(row) = self.model.sessions.iter_mut().find(|row| row.key == key)
                && (row.reading_namespace != namespace || !Arc::ptr_eq(&row.transcript, &rows))
            {
                row.transcript = rows;
                row.reading_namespace = namespace;
            }
        }
        let available = |key: &SessionKey| {
            self.snapshots.contains_key(key) && self.inbox.reading_available(key)
        };
        let previous = self.model.history.len();
        let removed: Vec<_> = self
            .model
            .history
            .keys()
            .filter(|key| !available(key))
            .cloned()
            .collect();
        self.model.history.retain(|key, _| available(key));
        let mut changed = previous != self.model.history.len();
        let dirtied = removed;
        for row in &mut self.model.sessions {
            if !available(&row.key) {
                continue;
            }
            if let Some((rows, namespace)) =
                self.inbox.current_reading(&row.key, &observation.service)
                && (row.reading_namespace != namespace || !Arc::ptr_eq(&row.transcript, &rows))
            {
                row.transcript = rows;
                row.reading_namespace = namespace;
                changed = true;
            }
            let paging = self.inbox.history_paging(&row.key);
            let view = HistoryView {
                initial_loading: self.inbox.initial_history_loading(&row.key),
                status: history_status(paging, row.incarnation.unwrap_or_default()),
                join: self
                    .inbox
                    .history_join(&row.key)
                    .unwrap_or(HistoryJoin::NoBoundary),
                has_earlier: paging.is_some_and(|paging| paging.has_older),
                navigation: self.inbox.history_navigation(&row.key).unwrap_or_default(),
            };
            changed |= self.model.history.get(&row.key) != Some(&view);
            self.model.history.insert(row.key.clone(), view);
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
                self.model.viewport_handoffs.insert(
                    key,
                    viewport_cache::Handoff {
                        since: preview.since,
                        anchor,
                    },
                );
                changed = true;
            }
        }
        self.model.sessions_dirty.extend(dirtied);
        changed
    }
}

fn history_status(
    paging: Option<octarium_ui_sessions::controller::mailbox::PagingView>,
    reader_revision: u64,
) -> crate::HistoryStatus {
    let (load, pages, has_older, cache_revision, stale) = match paging {
        None => (crate::HistoryLoad::NotLoaded, 0, false, 0, false),
        Some(paging) => {
            let load = match (
                paging.error,
                paging.loading,
                paging.loading_tail,
                paging.loading_newer,
                paging.pages,
            ) {
                (Some(code), _, _, _, _) => crate::HistoryLoad::Failed(code),
                (None, true, true, _, _) => crate::HistoryLoad::LoadingTail,
                (None, true, false, true, _) => crate::HistoryLoad::LoadingNewer,
                (None, true, false, false, _) => crate::HistoryLoad::LoadingOlder,
                (None, false, _, _, 0) => crate::HistoryLoad::NotLoaded,
                (None, false, _, _, _) => crate::HistoryLoad::Ready,
            };
            (
                load,
                paging.pages,
                paging.has_older,
                paging.revision,
                paging.stale,
            )
        }
    };
    crate::HistoryStatus {
        load,
        stale,
        pages,
        has_older,
        cached_bytes: 0,
        cache_revision,
        reader_revision,
    }
}
