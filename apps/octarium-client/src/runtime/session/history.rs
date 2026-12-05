//! Wire the observed workspace and publication slots to the Sessions history pass.
use octarium_ui_sessions::history::projection::HistoryProjection;

use crate::runtime::*;

impl Worker {
    pub(in crate::runtime) fn project_history(&mut self) -> bool {
        let Some(observation) = &self.observation else {
            return false;
        };
        self.inbox.project_history(
            &observation.sessions,
            || observation.workspace.invalidation().is_some(),
            HistoryProjection {
                request: self.model.request,
                service: &observation.service,
                demand: &self.reading_demand,
                pending_hints: &observation.pending_hints,
                has_snapshot: &|key| self.snapshots.contains_key(key),
                bookmarks: &self.bookmarks,
                viewport_cache: &self.viewport_cache,
                viewport_handoffs: &mut self.viewport_handoffs,
                published_handoffs: &mut self.model.viewport_handoffs,
                rows: &mut self.model.sessions,
                history: &mut self.model.history,
                dirty: &mut self.model.sessions_dirty,
            },
        )
    }
}
