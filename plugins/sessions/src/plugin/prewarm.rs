//! Prewarmed session observations and reading details.

use std::sync::Arc;

use morino_api::{ServiceId, WorkspaceKey};
use morino_ui_core::{
    runtime::{
        prewarm::{PrewarmEntry, Prewarms},
        scope::PrewarmTarget,
    },
    store::Selector,
};

use super::runtime::WorkerCx;
use crate::{
    controller::{
        SessionController,
        details::{Details, PrewarmDetails, WarmReadings},
    },
    plugin::SessionsWorkspaceOwner,
};

/// The prewarm lifecycle, as the worker sees it.
pub(super) enum PrewarmEvent<'a> {
    Start(&'a PrewarmTarget<'a>),
    Poll {
        workspace: &'a WorkspaceKey,
        service: &'a ServiceId,
    },
    Cancel {
        workspace: &'a WorkspaceKey,
        service: &'a ServiceId,
    },
}

struct PrewarmedScope<O> {
    owner: Arc<O>,
    service: ServiceId,
    sessions: SessionController,
    details: Details,
    readers: PrewarmDetails,
}

const PREWARM_MAX_ENTRIES: usize = 2;
const PREWARM_MAX_BYTES: usize = 24 * 1024 * 1024;

impl<O: SessionsWorkspaceOwner> PrewarmEntry for PrewarmedScope<O> {
    fn is_settled(&self) -> bool {
        if self.owner.is_invalidated() {
            return true;
        }
        let state = self.sessions.workspace_observation();
        state.closed || state.released
    }

    fn cancel(&mut self) {
        self.sessions.withdraw_workspace_observation();
    }

    fn estimated_bytes(&self) -> usize {
        let snapshot_bytes = self
            .sessions
            .workspace_observation()
            .snapshot
            .map_or(0, |snap| snap.sessions.len().saturating_mul(512));
        snapshot_bytes.saturating_add(self.details.estimated_bytes())
    }
}

/// Worker-owned prewarm cache for session observations and retained details.
///
/// The runtime plugin only needs to attach an entry, poll it, or discard it.
/// Store and detail-reader setup stays behind this interface so lifecycle code
/// does not need to know how a prewarm is assembled.
pub(super) struct SessionsPrewarms<O> {
    entries: Prewarms<PrewarmedScope<O>>,
    warm_readings: WarmReadings,
}

impl<O: SessionsWorkspaceOwner> Default for SessionsPrewarms<O> {
    fn default() -> Self {
        Self {
            entries: Prewarms::with_limits(PREWARM_MAX_ENTRIES, PREWARM_MAX_BYTES),
            warm_readings: Default::default(),
        }
    }
}

impl<O: SessionsWorkspaceOwner> SessionsPrewarms<O> {
    pub(super) fn take_for_attach(
        &mut self,
        workspace: &WorkspaceKey,
        service: &ServiceId,
    ) -> Option<(SessionController, Details)> {
        let mut entry = self.entries.take(workspace, service)?;
        if entry.is_settled() {
            entry.cancel();
            return None;
        }
        entry.sessions.poll();
        let obs = entry.sessions.workspace_observation();
        if obs.closed
            || obs.released
            || obs.refreshing
            || obs.error.is_some()
            || entry.owner.is_invalidated()
        {
            entry.cancel();
            return None;
        }
        Some((entry.sessions, entry.details))
    }

    pub(super) fn warm_readings_mut(&mut self) -> &mut WarmReadings {
        &mut self.warm_readings
    }

    pub(super) fn clear_warm_readings(&mut self) {
        self.warm_readings.clear();
    }

    pub(super) fn retain_workspace(&mut self, key: &WorkspaceKey) {
        self.entries.retain_workspace(key);
    }

    pub(super) fn handle(&mut self, event: PrewarmEvent<'_>, ctx: &mut WorkerCx<'_>) -> bool {
        match event {
            PrewarmEvent::Start(target) => self.start(target, ctx),
            PrewarmEvent::Poll { workspace, service } => self.poll(workspace, service, ctx),
            PrewarmEvent::Cancel { workspace, service } => self.cancel(workspace, service),
        }
    }

    fn start(&mut self, target: &PrewarmTarget<'_>, ctx: &mut WorkerCx<'_>) -> bool {
        let Some(owner) = target.owner.clone().downcast::<O>().ok() else {
            return true;
        };
        let Some(store) = target.store else {
            return true;
        };
        let Ok(sessions) = SessionController::observe_workspace_readonly(
            owner.backend(),
            target.workspace.clone(),
            None,
        )
        else {
            return true;
        };
        let layout = store.read(&Selector::layout(target.workspace.clone()));
        let mut details = Details::default();
        let readers = PrewarmDetails::register(
            layout.value,
            sessions.workspace_observation().snapshot,
            &owner.detail_workspace(),
            &mut details,
            ctx.tasks.waker(),
        );
        self.entries.insert(
            target.workspace.clone(),
            target.service.clone(),
            PrewarmedScope {
                owner,
                service: target.service.clone(),
                sessions,
                details,
                readers,
            },
        );
        true
    }

    fn poll(
        &mut self,
        workspace: &WorkspaceKey,
        service: &ServiceId,
        ctx: &mut WorkerCx<'_>,
    ) -> bool {
        let Some(mut entry) = self.entries.take(workspace, service) else {
            return true;
        };
        if entry.owner.is_invalidated() {
            entry.cancel();
            return true;
        }
        entry.sessions.poll();
        let state = entry.sessions.workspace_observation();
        if state.closed || state.released {
            entry.cancel();
            return true;
        }
        let settled = entry.readers.poll(
            state.snapshot,
            &entry.owner.detail_workspace(),
            &mut entry.details,
            ctx.tasks.waker(),
        );
        self.entries
            .insert(workspace.clone(), service.clone(), entry);
        settled
    }

    fn cancel(&mut self, workspace: &WorkspaceKey, service: &ServiceId) -> bool {
        if let Some(mut entry) = self.entries.take(workspace, service) {
            entry.details.cache_prewarmed_details(
                entry.sessions.workspace_observation().snapshot,
                &entry.service,
                &mut self.warm_readings,
            );
            entry.cancel();
        }
        true
    }
}
