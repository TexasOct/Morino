//! Publication of the client's saved-history paging and navigation views.
//!
//! Page ownership lives in `octarium_ui_sessions::controller::history`; this
//! module only translates that state into the worker publication.
use crate::runtime::*;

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
        octarium_ui_sessions::history::projection::Projection {
            request: self.model.request,
            service: &observation.service,
            demand: &self.reading_demand,
            pending_hints: &observation.pending_hints,
            has_snapshot: &|key| self.snapshots.contains_key(key),
            inbox: &mut self.inbox,
            bookmarks: &self.bookmarks,
            viewport_cache: &self.viewport_cache,
            viewport_handoffs: &mut self.viewport_handoffs,
            published_handoffs: &mut self.model.viewport_handoffs,
            rows: &mut self.model.sessions,
            history: &mut self.model.history,
            dirty: &mut self.model.sessions_dirty,
        }
        .publish()
    }
}
