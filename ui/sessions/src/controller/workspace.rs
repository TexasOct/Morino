//! The workspace observation owner and its immutable projection. This is the
//! controller's one subscription, not a second transport or draft owner.
use std::time::Instant;

use octarium_api::{
    BackendError, BackendHandle, BackendSnapshot, ErrorCode, ServiceId, Wake, WorkspaceKey,
    events::{BackendEvent, Event},
    identity::{EventCursor, RuntimeLease},
    snapshots::SessionSnapshot,
};

use super::{DrainResult, EVENT_BUDGET, EVENT_QUOTA, SessionController};

pub(crate) mod client;
use client::{ClientObservation, WorkspaceClient};

#[derive(Default)]
pub(super) struct WorkspaceState {
    permission_projection: Option<(bool, bool, bool, bool, bool)>,
    pub(super) snapshot: Option<BackendSnapshot>,
    // Only a full bootstrap can prove absent-session membership. An event
    // aggregate does not manufacture a newer full-snapshot absence proof.
    pub(super) complete_at: Option<EventCursor>,
    diagnostic: Option<BackendError>,
    released: bool,
    permission_ready: bool,
}

/// Borrowed facts from the actual observation owner. Snapshot cursor is the
/// original producer cursor, not a host frame counter or native adoption proof.
pub struct WorkspaceObservation<'a> {
    pub workspace: &'a WorkspaceKey,
    pub service: &'a ServiceId,
    pub snapshot: Option<&'a BackendSnapshot>,
    pub available: bool,
    pub closed: bool,
    pub refreshing: bool,
    pub released: bool,
    pub error: Option<&'a BackendError>,
    pub permission_ready: bool,
}

impl WorkspaceState {
    pub(super) fn replace(
        &mut self,
        snapshot: BackendSnapshot,
        workspace: &WorkspaceKey,
        service: &ServiceId,
    ) -> Result<(), BackendError> {
        self.validate_cursor(&snapshot.cursor, workspace, service, false)?;
        let mut seen = std::collections::HashSet::new();
        for session in &snapshot.sessions {
            if !seen.insert(&session.key) {
                return Err(BackendError::new(
                    octarium_api::ErrorCode::InvalidInput,
                    "duplicate workspace session",
                ));
            }
            self.validate_session(session, workspace, service)?;
        }
        self.complete_at = Some(snapshot.cursor.clone());
        self.snapshot = Some(snapshot);
        self.diagnostic = None;
        self.released = false;
        Ok(())
    }

    pub(super) fn event(
        &mut self,
        event: &Event<BackendEvent>,
        workspace: &WorkspaceKey,
        service: &ServiceId,
    ) -> Result<(), BackendError> {
        // Validate the whole event before advancing the canonical cursor or
        // changing membership. Transcript revision is not a full-state version.
        self.validate_cursor(&event.cursor, workspace, service, true)?;
        match &event.value {
            BackendEvent::SessionChanged(session) => {
                self.validate_session(session, workspace, service)?
            }
            BackendEvent::SessionReleased(lease) => {
                service.validate_service(&lease.service)?;
                if lease.session.workspace != *workspace || lease.generation == 0 {
                    return Err(BackendError::new(
                        octarium_api::ErrorCode::InvalidInput,
                        "foreign or zero-generation session release",
                    ));
                }
            }
            BackendEvent::SessionRemoved(key) if &key.workspace != workspace => {
                return Err(BackendError::new(
                    octarium_api::ErrorCode::InvalidInput,
                    "foreign session removal",
                ));
            }
            BackendEvent::WorkspaceReleased(key) if key != workspace => {
                return Err(BackendError::new(
                    octarium_api::ErrorCode::InvalidInput,
                    "foreign workspace release",
                ));
            }
            _ => {}
        }
        let snapshot = self.snapshot.as_mut().ok_or_else(|| {
            BackendError::new(
                octarium_api::ErrorCode::NotOpen,
                "event has no canonical bootstrap",
            )
        })?;
        snapshot.cursor = event.cursor.clone();
        match &event.value {
            BackendEvent::RegistryChanged(registry) => snapshot.registry = registry.clone(),
            BackendEvent::SessionChanged(session) => {
                if let Some(previous) = snapshot
                    .sessions
                    .iter_mut()
                    .find(|old| old.key == session.key)
                {
                    *previous = session.clone();
                } else {
                    snapshot.sessions.push(session.clone());
                }
            }
            BackendEvent::SessionReleased(lease) => {
                snapshot.sessions.retain(|session| {
                    session.key != lease.session || session.generation != Some(lease.generation)
                });
            }
            BackendEvent::SessionRemoved(key) => {
                snapshot.sessions.retain(|session| &session.key != key)
            }
            BackendEvent::WorkspaceReleased(_) => self.released = true,
            BackendEvent::Diagnostic { error, .. } => self.diagnostic = Some(error.clone()),
            _ => {}
        }
        Ok(())
    }

    fn validate_cursor(
        &self,
        cursor: &EventCursor,
        workspace: &WorkspaceKey,
        service: &ServiceId,
        strict: bool,
    ) -> Result<(), BackendError> {
        service.validate_workspace(workspace)?;
        service.validate_service(&cursor.service)?;
        if service.epoch == 0 {
            return Err(BackendError::new(
                octarium_api::ErrorCode::StaleService,
                "zero canonical service epoch",
            ));
        }
        if let Some(previous) = &self.snapshot {
            service.validate_service(&previous.cursor.service)?;
            if cursor.revision < previous.cursor.revision
                || (strict && cursor.revision == previous.cursor.revision)
            {
                return Err(BackendError::new(
                    octarium_api::ErrorCode::StaleRevision,
                    "canonical workspace cursor regressed or repeated",
                ));
            }
        }
        Ok(())
    }

    fn validate_session(
        &self,
        session: &SessionSnapshot,
        workspace: &WorkspaceKey,
        service: &ServiceId,
    ) -> Result<(), BackendError> {
        if session.key.workspace != *workspace
            || session.key.session != session.summary.id
            || session.generation == Some(0)
            || session
                .opening
                .as_ref()
                .is_some_and(|opening| opening.incarnation == 0)
        {
            return Err(BackendError::new(
                octarium_api::ErrorCode::InvalidInput,
                "invalid canonical session identity",
            ));
        }
        if let Some(previous) = self.snapshot.as_ref().and_then(|snapshot| {
            snapshot
                .sessions
                .iter()
                .find(|previous| previous.key == session.key)
        }) {
            if session.summary.workspace_root != previous.summary.workspace_root {
                return Err(BackendError::new(
                    octarium_api::ErrorCode::InvalidInput,
                    "canonical session workspace root changed",
                ));
            }
            if session
                .generation
                .zip(previous.generation)
                .is_some_and(|(next, old)| next < old)
            {
                return Err(BackendError::new(
                    octarium_api::ErrorCode::StaleGeneration,
                    "canonical session generation regressed",
                ));
            }
        }
        let lease = session.generation.map(|generation| RuntimeLease {
            service: service.clone(),
            session: session.key.clone(),
            generation,
        });
        for observed in session
            .settings
            .confirmed_lease
            .as_ref()
            .into_iter()
            .chain(session.editor_text.as_ref().map(|editor| &editor.lease))
        {
            let current = lease.as_ref().ok_or_else(|| {
                BackendError::new(
                    octarium_api::ErrorCode::StaleGeneration,
                    "session metadata has no current runtime",
                )
            })?;
            observed.validate_current(current)?;
        }
        Ok(())
    }
}

impl SessionController {
    /// Bind the workspace observation and permission responding interest.
    /// No session is opened here; drafts, queue and actions custody arrive
    /// only through [`SessionController::inherit_custody`].
    pub fn observe_workspace(
        backend: BackendHandle,
        workspace: WorkspaceKey,
        wake: Option<Wake>,
    ) -> Result<Self, BackendError> {
        let mut client = WorkspaceClient::new(backend, workspace.clone(), wake)?;
        let mut workspace_state = WorkspaceState::default();
        match client.bootstrap() {
            Ok(snapshot) => {
                workspace_state.replace(snapshot.clone(), &workspace, client.service())?;
                client.retain_observation(ClientObservation::Snapshot(snapshot));
            }
            Err(error) if error.code == ErrorCode::Busy => {}
            Err(error) => return Err(error),
        }
        Ok(Self {
            client,
            workspace_state,
            permission_decisions: Default::default(),
            extension_responses: Default::default(),
            custody: None,
        })
    }

    pub fn workspace_observation(&self) -> WorkspaceObservation<'_> {
        let client = &self.client;
        WorkspaceObservation {
            workspace: client.workspace(),
            service: client.service(),
            snapshot: self.workspace_state.snapshot.as_ref(),
            available: !client.closed && client.subscription.is_some(),
            closed: client.closed,
            refreshing: client.resync && !client.closed,
            released: self.workspace_state.released,
            error: client
                .observation_error
                .as_ref()
                .or(self.workspace_state.diagnostic.as_ref()),
            permission_ready: client.permission_consumer.is_some() && !client.closed,
        }
    }

    /// Explicit refresh only replaces observation. No business command is
    /// resubmitted and original response observers remain in this controller.
    pub fn refresh_workspace_observation(&mut self) {
        if !self.client.closed {
            self.client.refresh_observations();
        }
    }

    /// Withdraw observation and both registrations before another owner binds.
    /// This does not stop execution, cancel originals or discard their status.
    pub fn withdraw_workspace_observation(&mut self) {
        self.handle().withdraw();
        self.client.withdraw();
    }

    /// Whether observation and both registrations are withdrawn, so custody
    /// and receipts may move to another owner.
    pub(super) fn observation_withdrawn(&self) -> bool {
        self.client.closed
            && self.client.subscription.is_none()
            && self.client.permission_request.is_none()
            && self.client.permission_consumer.is_none()
    }

    /// Poll observation, then owned draft and permission originals.
    pub fn poll(&mut self) -> DrainResult {
        // Terminal item operations request fresh authority, never a business retry.
        if self.custody.as_ref().is_some_and(|owner| {
            owner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .items
                .take_refresh()
        }) && !self.client.closed
        {
            self.client.refresh_observations();
        }
        let mut result = self.drain_observations();
        result.dirty_sessions = self.poll_draft_changes();
        result.needs_frame |= !result.dirty_sessions.is_empty();
        result
            .dirty_sessions
            .extend(self.permission_decisions.tick());
        result
            .dirty_sessions
            .extend(self.extension_responses.tick());
        // Removal may already be canonical before this original becomes terminal.
        // Record only valid current authority, then reclaim from retained proofs.
        self.record_permission_removals();
        result
            .dirty_sessions
            .extend(self.permission_decisions.reclaim_removed());
        result
            .dirty_sessions
            .extend(self.extension_responses.reclaim_removed());
        self.workspace_state.permission_ready =
            self.client.permission_consumer.is_some() && !self.client.closed;
        let permission_projection = (
            self.client.closed,
            self.client.resync,
            self.client.subscription.is_some(),
            self.client.permission_consumer.is_some(),
            self.client.permission_request.is_some(),
        );
        if self
            .workspace_state
            .permission_projection
            .replace(permission_projection)
            != Some(permission_projection)
            && let Some(snapshot) = &self.workspace_state.snapshot
        {
            result.dirty_sessions.extend(
                snapshot
                    .sessions
                    .iter()
                    .filter(|session| !session.permissions.is_empty())
                    .map(|session| session.key.clone()),
            );
        }
        let mut seen = std::collections::HashSet::new();
        result.dirty_sessions.retain(|key| seen.insert(key.clone()));
        result.needs_frame |= !result.dirty_sessions.is_empty();
        result
    }

    /// Bounded adoption of genuine Backend observations within one frame budget.
    fn drain_observations(&mut self) -> DrainResult {
        let started = Instant::now();
        let mut changed = false;
        let mut processed = 0;
        while processed < EVENT_QUOTA {
            if processed > 0 && started.elapsed() >= EVENT_BUDGET {
                break;
            }
            let observation = match self.client.poll_observation() {
                Ok(ClientObservation::Empty) | Err(_) => break,
                Ok(observation) => observation,
            };
            processed += 1;
            changed |= self.adopt_observation(observation);
        }
        // One bounded lookahead schedules another frame only for actual work.
        let deferred = match self.client.poll_observation() {
            Ok(ClientObservation::Empty) | Err(_) => 0,
            Ok(observation) => {
                self.client.retain_observation(observation);
                1
            }
        };
        DrainResult {
            processed,
            deferred,
            needs_frame: changed || deferred > 0,
            dirty_sessions: Vec::new(),
        }
    }

    fn adopt_observation(&mut self, observation: ClientObservation) -> bool {
        match observation {
            ClientObservation::Snapshot(snapshot) => {
                if let Err(error) = self.workspace_state.replace(
                    snapshot,
                    &self.client.workspace,
                    &self.client.service,
                ) {
                    self.reject_workspace_observation(error);
                    return true;
                }
                // Absence and request identity are read only from the canonical
                // whole snapshot that was actually accepted above.
                self.record_permission_removals();
                true
            }
            ClientObservation::Event(event) => {
                if let Err(error) =
                    self.workspace_state
                        .event(&event, &self.client.workspace, &self.client.service)
                {
                    self.reject_workspace_observation(error);
                    return true;
                }
                // Record proofs before the next poll can resync or withdraw.
                // Never reconcile against a payload ignored by canonical adoption.
                self.record_permission_removals();
                match &event.value {
                    BackendEvent::SessionReleased(lease)
                        if !self.client.closed
                            && !self.client.resync
                            && self.client.subscription.is_some() =>
                    {
                        self.permission_decisions
                            .record_release(&event.cursor, lease);
                        self.extension_responses
                            .record_release(&event.cursor, lease);
                    }
                    BackendEvent::QueueRecoveriesChanged => self.client.refresh_observations(),
                    _ => {}
                }
                true
            }
            ClientObservation::Closed => true,
            ClientObservation::Empty | ClientObservation::Ignored => false,
        }
    }

    fn reject_workspace_observation(&mut self, error: BackendError) {
        self.withdraw_workspace_observation();
        self.client.observation_error = Some(error);
    }

    pub fn permission_receipts_settled(&self) -> bool {
        self.permission_decisions.settled() && self.extension_responses.settled()
    }

    /// Move exact original observers and unknown-outcome tombstones from a
    /// withdrawn owner. No registration, command or payload is reconstructed.
    pub fn inherit_permission_receipts(&mut self, previous: &mut Self) -> Result<(), BackendError> {
        if !previous.observation_withdrawn() {
            return Err(BackendError::new(
                ErrorCode::Busy,
                "previous observation must withdraw before receipt transfer",
            ));
        }
        self.permission_decisions
            .inherit(&mut previous.permission_decisions);
        self.extension_responses
            .inherit(&mut previous.extension_responses);
        // A current full bootstrap may already prove absence before inherited
        // originals arrive; capture that proof before drain advances its cursor.
        self.record_permission_removals();
        Ok(())
    }

    pub fn has_permission_receipts(&self) -> bool {
        !self.permission_decisions.is_empty() || !self.extension_responses.is_empty()
    }
}
