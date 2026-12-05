//! Wire the worker's current workspace and view publication to Sessions detail observation.
use octarium_sync::PoisonExt;
#[cfg(test)]
pub(crate) use octarium_ui_sessions::controller::details::INITIAL_DETAIL_TIMELINE_LIMIT;
use octarium_ui_sessions::controller::details::{Demand, DetailProjection};
pub(in crate::runtime) use octarium_ui_sessions::controller::details::{
    DemandSlot, Details, WarmReadings,
};

use crate::runtime::{viewport_cache::Preview, *};

impl Observation {
    pub(in crate::runtime) fn cache_prewarmed_details(&self, warm_readings: &mut WarmReadings) {
        if let Some(snapshot) = self.snapshot() {
            self.details
                .cache_prewarmed_details(snapshot, &self.service, warm_readings);
        }
    }

    pub(in crate::runtime) fn prewarm_details_ready(&self, hints: &[SessionKey]) -> bool {
        self.snapshot()
            .is_some_and(|snapshot| self.details.prewarm_details_ready(snapshot, hints))
    }

    pub(in crate::runtime) fn poll_prewarm_details(
        &mut self,
        hints: &[SessionKey],
        waker: &std::task::Waker,
    ) {
        if let Some(snapshot) = self.sessions.workspace_observation().snapshot {
            self.details.poll_prewarm_details(
                snapshot,
                &self.workspace.session_detail_workspace(),
                hints,
                waker,
            );
        }
    }

    pub(in crate::runtime) fn admit_prewarmed_details(
        &mut self,
        hints: &[SessionKey],
        inbox: &mut SessionInbox,
        warm_readings: &mut WarmReadings,
    ) {
        if let Some(snapshot) = self.sessions.workspace_observation().snapshot {
            self.details.admit_prewarmed_details(
                snapshot,
                &self.service,
                hints,
                inbox,
                warm_readings,
            );
        }
    }
}

impl Connection {
    #[cfg(test)]
    pub(crate) fn set_fixture_visible(
        &self,
        request: u64,
        service: &ServiceId,
        key: &SessionKey,
    ) -> Instant {
        self.set_reading_demand(
            request,
            Some(service.clone()),
            HashSet::from([key.clone()]),
            None,
        );
        self.reading_demand
            .lock_or_recover()
            .as_ref()
            .unwrap()
            .visible_since(key)
            .unwrap()
    }

    pub(crate) fn preview_is_current(
        &self,
        request: u64,
        key: &SessionKey,
        preview: &Preview,
    ) -> bool {
        self.request.load(Ordering::Acquire) == request
            && !self.stop.load(Ordering::Acquire)
            && self
                .reading_demand
                .lock_or_recover()
                .as_ref()
                .is_some_and(|demand| demand.preview_is_current(request, key, preview))
    }

    pub(crate) fn set_reading_demand(
        &self,
        request: u64,
        service: Option<ServiceId>,
        visible: HashSet<SessionKey>,
        inspector: Option<SessionKey>,
    ) {
        if self.request.load(Ordering::Acquire) != request || self.stop.load(Ordering::Acquire) {
            return;
        }
        let mut slot = self.reading_demand.lock_or_recover();
        let next = service.map(|service| {
            Demand::replace(
                slot.as_ref(),
                request,
                service,
                visible,
                inspector,
                Instant::now(),
            )
        });
        if *slot != next {
            *slot = next;
            drop(slot);
            self.wake_worker();
        }
    }
}

impl Worker {
    pub(in crate::runtime) fn prepare_workspace_details(
        &mut self,
        observation: &mut Observation,
        request: u64,
        hints: Vec<SessionKey>,
    ) {
        let workspaces = &self.model.workspaces;
        let project = |workspace: &WorkspaceKey| {
            workspaces
                .iter()
                .find(|row| &row.key == workspace)
                .map(|row| row.project_id.clone())
        };
        for key in hints {
            if key.workspace != *observation.workspace.key()
                || !observation.pending_hints.insert(key.clone())
                || self.snapshots.contains_key(&key)
            {
                continue;
            }
            // Use the same fenced Open admission as the dock to prepare selected tabs.
            let admission = Admission {
                request: self.request.load(Ordering::Acquire),
                published: self.model.request,
                backend: Some(&observation.backend),
                owner: None,
                snapshots: &self.snapshots,
                project: &project,
            };
            if let Err(error) = self.inbox.restore_session(
                &mut self.session,
                &admission,
                request,
                &observation.service,
                key.clone(),
            ) {
                self.model.error = Some(error);
            }
        }
    }

    pub(in crate::runtime) fn poll_details(&mut self) -> bool {
        let Some(observation) = &mut self.observation else {
            return false;
        };
        if self.model.request != self.request.load(Ordering::Acquire) {
            return false;
        }
        let now = Instant::now();
        observation.details.poll(
            &observation.workspace.session_detail_workspace(),
            self.tasks.waker(),
            now,
            DetailProjection {
                current_request: &self.request,
                published_request: self.model.request,
                published_service: self.model.service.as_ref(),
                demand_slot: &self.reading_demand,
                pending_hints: &mut observation.pending_hints,
                observation_service: &observation.service,
                session: &self.session,
                snapshots: &self.snapshots,
                rows: &self.model.sessions,
                published_handoffs: &mut self.model.viewport_handoffs,
                published_previews: &mut self.model.viewport_previews,
                pending_handoffs: &mut self.viewport_handoffs,
                warm_readings: &mut self.warm_readings,
                viewport_cache: &self.viewport_cache,
                bookmarks: &self.bookmarks,
                inbox: &mut self.inbox,
            },
        )
    }
}
