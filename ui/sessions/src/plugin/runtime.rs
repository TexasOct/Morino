//! Worker-side `FeatureRuntime` implementation for Sessions.

#[cfg(feature = "test-support")]
use std::sync::{Mutex, atomic::AtomicUsize};
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc::{Receiver, TryRecvError},
    },
    time::Instant,
};

use octarium_api::{
    BackendHandle, BackendSnapshot, ServiceId, SessionKey, WorkspaceKey, identity::EventCursor,
    snapshots::SessionSnapshot,
};
use octarium_domain::{settings::locale::SupportedLocale, workspace::ProjectId};
#[cfg(feature = "test-support")]
use octarium_sync::PoisonExt;
use octarium_ui_plugin::api::{
    runtime::{FeatureRuntime, PollContext, PrewarmEvent, RuntimeEnv},
    scope::{DetachReason, ScopeAttachment, WorkspaceCatalog},
};
use octarium_ui_runtime::{
    prewarm::{PrewarmEntry, Prewarms},
    scope::ScopeStamp,
};
use octarium_ui_store::{LayoutRecord, Selector};

#[cfg(feature = "test-support")]
use super::handle::TestSessionsSeedSlot;
use super::{
    handle::SessionCommand,
    publication::{SessionsPublication, SessionsSlot},
};
#[cfg(feature = "test-support")]
use crate::controller::closing::CloseAuthority;
use crate::{
    controller::{
        DraftFactory, SessionController, SessionHandle,
        closing::{self},
        creation::{CreationUpdate, Creations},
        details::{DetailProjection, DetailRestore, Details, PrewarmDetails, WarmReadings},
        mailbox::{self, Admission, Outcome, Projection, SessionInbox},
        naming::{self, SessionCapture, SessionTicket},
    },
    history::projection::HistoryProjection,
    row::SessionRow,
    runtime::{
        SessionsWorkspaceOwner,
        projection::{merge_sessions_with, removed_session_keys},
    },
    tab::{SessionTabSnapshot, saved},
    viewport_cache,
};

struct ActiveScope<O> {
    owner: Arc<O>,
    backend: BackendHandle,
    service: ServiceId,
    sessions: SessionController,
    published_cursor: Option<EventCursor>,
    details: Details,
    pending_hints: HashSet<SessionKey>,
    deferred_reveal: Option<(Vec<SessionKey>, Option<LayoutRecord>)>,
}

struct PrewarmedScope<O> {
    owner: Arc<O>,
    service: ServiceId,
    sessions: SessionController,
    details: Details,
    readers: PrewarmDetails,
}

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
}

/// Worker-thread runtime plugin for all session state, observations, details, and history.
pub struct SessionsFeature<O> {
    pub(super) env: RuntimeEnv,
    pub(super) runtime: tokio::runtime::Handle,
    pub(super) inbox: SessionInbox,
    pub(super) reading_demand: crate::controller::details::DemandSlot,
    pub(super) commands: Receiver<SessionCommand>,
    pub(super) publication: Arc<SessionsSlot>,
    active: Option<ActiveScope<O>>,
    prewarms: Prewarms<PrewarmedScope<O>>,
    warm_readings: WarmReadings,
    pub(super) viewport_cache: viewport_cache::Cache,
    pub(super) bookmarks: viewport_cache::Cache,
    viewport_handoffs: viewport_cache::Previews,
    creations: Creations,
    session_renames: naming::Renames,
    session_closes: closing::Closes,
    pub(super) session: SessionHandle,
    pub(super) draft_factory: Option<DraftFactory>,
    snapshots: HashMap<SessionKey, Arc<SessionSnapshot>>,
    retired_sessions: Vec<SessionController>,
    workspace_projects: HashMap<WorkspaceKey, ProjectId>,
    state: SessionsPublication,
    pub(super) active_request: u64,
    selected: Option<WorkspaceKey>,
    published_service: Option<ServiceId>,
    retained_service: Option<ServiceId>,
    retain_content: bool,
    connected: bool,
    locale_dirty: bool,
    #[cfg(feature = "test-support")]
    pub(super) test_close_authorities: Arc<Mutex<Vec<(u64, CloseAuthority)>>>,
    #[cfg(feature = "test-support")]
    pub(super) test_sessions_seed: TestSessionsSeedSlot,
    #[cfg(feature = "test-support")]
    pub(super) pending_closes: Arc<AtomicUsize>,
}

impl<O: SessionsWorkspaceOwner> SessionsFeature<O> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        env: RuntimeEnv,
        runtime: tokio::runtime::Handle,
        inbox: SessionInbox,
        reading_demand: crate::controller::details::DemandSlot,
        commands: Receiver<SessionCommand>,
        publication: Arc<SessionsSlot>,
        viewport_cache: viewport_cache::Cache,
        bookmarks: viewport_cache::Cache,
        draft_factory: DraftFactory,
        #[cfg(feature = "test-support")] test_close_authorities: Arc<
            Mutex<Vec<(u64, CloseAuthority)>>,
        >,
        #[cfg(feature = "test-support")] test_sessions_seed: TestSessionsSeedSlot,
        #[cfg(feature = "test-support")] pending_closes: Arc<AtomicUsize>,
    ) -> Self {
        let active_request = env.request.load(Ordering::Acquire);
        Self {
            env,
            runtime,
            inbox,
            reading_demand,
            commands,
            publication,
            active: None,
            prewarms: Prewarms::default(),
            warm_readings: Default::default(),
            viewport_cache,
            bookmarks,
            viewport_handoffs: Default::default(),
            creations: Default::default(),
            session_renames: Default::default(),
            session_closes: Default::default(),
            session: SessionHandle::default(),
            draft_factory: Some(draft_factory),
            snapshots: HashMap::new(),
            retired_sessions: Vec::new(),
            workspace_projects: HashMap::new(),
            state: SessionsPublication::default(),
            active_request,
            selected: None,
            published_service: None,
            retained_service: None,
            retain_content: false,
            connected: false,
            locale_dirty: false,
            #[cfg(feature = "test-support")]
            test_close_authorities,
            #[cfg(feature = "test-support")]
            test_sessions_seed,
            #[cfg(feature = "test-support")]
            pending_closes,
        }
    }

    fn current_scope(&self, request: u64) -> ScopeStamp {
        ScopeStamp {
            request,
            service: self.published_service.clone(),
            workspace: self.selected.clone(),
        }
    }

    fn publish(&mut self, request: u64) {
        if self.env.stop.load(Ordering::Acquire)
            || self.env.request.load(Ordering::Acquire) != request
        {
            return;
        }
        let scope = self.current_scope(request);
        let published = SessionsPublication {
            watermarks: self.state.watermarks,
            sessions: self.state.sessions.clone(),
            sessions_dirty: std::mem::take(&mut self.state.sessions_dirty),
            sessions_reset: std::mem::take(&mut self.state.sessions_reset),
            history: self.state.history.clone(),
            viewport_previews: self.state.viewport_previews.clone(),
            viewport_handoffs: self.state.viewport_handoffs.clone(),
            session_tabs: self.state.session_tabs.clone(),
            creating: self.state.creating,
            created: self.state.created.clone(),
            creation_settled: self.state.creation_settled,
            error: self.state.error.clone(),
        };
        self.publication.publish(scope, published);
    }

    fn clear_readings_only(&mut self) {
        self.state.viewport_previews.clear();
        self.state.viewport_handoffs.clear();
        self.viewport_handoffs.clear();
        self.inbox.clear_detail_readings();
        self.session.withdraw();
        if let Some(active) = &mut self.active {
            active.details.clear();
            active.sessions.withdraw_workspace_observation();
        }
    }

    fn retire_active(&mut self) {
        self.clear_readings_only();
        if let Some(mut active) = self.active.take() {
            active.sessions.withdraw_workspace_observation();
            if active.sessions.has_permission_receipts() || active.sessions.has_custody() {
                self.retired_sessions.push(active.sessions);
            }
        }
    }

    fn poll_retired_sessions(&mut self) -> bool {
        let mut changed = false;
        for owner in &mut self.retired_sessions {
            let polled = owner.poll();
            for key in polled.dirty_sessions {
                self.inbox.mark_dirty(key);
            }
            changed |= polled.needs_frame;
        }
        // Settled unknown/accepted tombstones still fence a later revisit.
        self.retired_sessions
            .retain(|owner| owner.has_permission_receipts() || owner.has_custody());
        changed
    }

    fn adopt_outcome(&mut self, outcome: Outcome) -> bool {
        let mut changed = outcome.changed;
        if let Some(error) = outcome.error {
            changed |= self.state.error.as_ref() != Some(&error);
            self.state.error = Some(error);
        }
        changed
    }

    fn apply_edits(&mut self) -> bool {
        let outcome = self.inbox.apply_edits(&mut self.session);
        self.adopt_outcome(outcome)
    }

    fn drain_commands(&mut self, request: u64) {
        #[cfg(feature = "test-support")]
        {
            for (req, authority) in self.test_close_authorities.lock_or_recover().drain(..) {
                self.session_closes.register(req, authority);
            }
            if let Some((scope, sessions)) = self.test_sessions_seed.lock_or_recover().take() {
                self.active_request = scope.request;
                self.published_service = scope.service;
                self.selected = scope.workspace;
                self.connected = true;
                self.state.sessions = sessions;
            }
        }
        loop {
            match self.commands.try_recv() {
                Ok(SessionCommand::Close(intent)) => intent.dispatch(&mut self.session_closes),
                Ok(SessionCommand::Rename(mut queued)) => {
                    if let Some((capture, name, ticket)) = queued.0.take() {
                        self.dispatch_session_rename(request, capture, name, ticket);
                    }
                }
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        }
    }

    fn refuse_commands(&mut self) {
        while let Ok(command) = self.commands.try_recv() {
            drop(command);
        }
    }

    fn dispatch_session_rename(
        &mut self,
        request: u64,
        capture: SessionCapture,
        name: String,
        ticket: SessionTicket,
    ) {
        let observed_scope = self
            .published_service
            .as_ref()
            .zip(self.selected.as_ref())
            .filter(|_| self.connected);
        let current = capture.current(request, observed_scope, &self.state.sessions);
        if self.env.stop.load(Ordering::Acquire)
            || self.env.request.load(Ordering::Acquire) != capture.request
            || !current
        {
            ticket.fail_before_dispatch("The captured session observation changed".into());
            return;
        }
        let workspace = capture.session.workspace.clone();
        let service = capture.service.clone();
        let active = &self.active;
        if let Err(error) =
            self.session_renames
                .start(&self.runtime, capture, name, ticket.clone(), || {
                    let active = active.as_ref()?;
                    (active.service == service && active.owner.key() == &workspace).then(|| {
                        let owner: Arc<dyn Send + Sync> = active.owner.clone();
                        (active.backend.clone(), owner)
                    })
                })
        {
            ticket.fail_before_dispatch(error);
        }
    }

    fn create_sessions(&mut self, ctx: &PollContext<'_>) -> bool {
        let Some(mailbox::CreateSession {
            workspace,
            submission,
            first,
        }) = self.inbox.take_creation()
        else {
            return false;
        };
        let observed = self
            .active
            .as_ref()
            .map(|active| (active.owner.key(), &active.backend));
        match self.creations.begin(
            workspace,
            submission,
            first,
            (
                ctx.current_request.load(Ordering::Acquire),
                ctx.active_request,
            ),
            self.selected.as_ref(),
            observed,
        ) {
            Ok(()) => self.state.creating = Some(submission),
            Err(error) => {
                self.state.creation_settled = self.state.creation_settled.max(submission);
                self.state.error = Some(error);
            }
        }
        true
    }

    fn dispatch_reading(&mut self, ctx: &PollContext<'_>) -> bool {
        let projects = &self.workspace_projects;
        let project = |workspace: &WorkspaceKey| projects.get(workspace).cloned();
        let (backend, owner) = match self.active.as_mut() {
            Some(active) => (Some(&active.backend), Some(&mut active.sessions)),
            None => (None, None),
        };
        let request = ctx.current_request.load(Ordering::Acquire);
        let outcome = self.inbox.dispatch_reading(
            &mut self.session,
            Admission {
                request,
                published: ctx.active_request,
                backend,
                owner,
                snapshots: &self.snapshots,
                project: &project,
            },
            self.published_service.as_ref(),
            &self.reading_demand,
            &mut self.bookmarks,
            &mut self.viewport_cache,
        );
        self.adopt_outcome(outcome)
    }

    fn poll_creation(&mut self, request: u64) -> bool {
        let state = &mut self.state;
        self.creations
            .poll_registered(request, |update| match update {
                CreationUpdate::Settled(submission) => {
                    state.creating = None;
                    state.creation_settled = state.creation_settled.max(submission);
                }
                CreationUpdate::Created(submission, session) => {
                    state.created = Some((submission, session));
                }
                CreationUpdate::Failed(error) => state.error = Some(error),
            })
    }

    fn poll_first_prompts(&mut self, request: u64) -> bool {
        if let Some(error) = self.creations.poll_first_prompts(request) {
            self.state.error = Some(error);
            return true;
        }
        false
    }

    fn poll_closes(&mut self) {
        let active = &mut self.active;
        self.session_closes.poll(|workspace, service| {
            if let Some(active) = active.as_mut() {
                let state = active.sessions.workspace_observation();
                if state.workspace == workspace && state.service == service {
                    active.sessions.refresh_workspace_observation();
                    active.published_cursor = None;
                }
            }
        });
        #[cfg(feature = "test-support")]
        self.pending_closes
            .store(self.session_closes.pending_count(), Ordering::Release);
    }

    fn poll_details(&mut self, ctx: &PollContext<'_>) -> bool {
        let Some(active) = &mut self.active else {
            return false;
        };
        self.inbox.poll_details(
            &mut active.details,
            &active.owner.detail_workspace(),
            ctx.tasks.waker(),
            DetailProjection {
                current_request: ctx.current_request,
                published_request: ctx.active_request,
                published_service: self.published_service.as_ref(),
                demand_slot: &self.reading_demand,
                pending_hints: &mut active.pending_hints,
                observation_service: &active.service,
                session: &self.session,
                snapshots: &self.snapshots,
                rows: &self.state.sessions,
                published_handoffs: &mut self.state.viewport_handoffs,
                published_previews: &mut self.state.viewport_previews,
                pending_handoffs: &mut self.viewport_handoffs,
                warm_readings: &mut self.warm_readings,
                viewport_cache: &self.viewport_cache,
                bookmarks: &self.bookmarks,
            },
        )
    }

    fn prepare_workspace_details(
        &mut self,
        request: u64,
        current_request: &AtomicU64,
        hints: Vec<SessionKey>,
    ) {
        let Some(active) = &mut self.active else {
            return;
        };
        let projects = &self.workspace_projects;
        let project = |workspace: &WorkspaceKey| projects.get(workspace).cloned();
        if let Some(error) = self.inbox.restore_detail_hints(
            &mut self.session,
            hints,
            &mut active.pending_hints,
            DetailRestore {
                request,
                current_request,
                published_request: request,
                workspace: active.owner.key(),
                service: &active.service,
                backend: &active.backend,
                snapshots: &self.snapshots,
                project: &project,
            },
        ) {
            self.state.error = Some(error);
        }
    }

    fn project_sessions(&mut self, request: u64) {
        self.state.watermarks = self.inbox.watermarks();
        // A link failure keeps the previous service identity but has no
        // observation owner to project against.
        if self.active.is_none() && self.published_service.is_some() {
            return;
        }
        let projects = &self.workspace_projects;
        let project = |workspace: &WorkspaceKey| projects.get(workspace).cloned();
        let dirty: HashSet<SessionKey> = self.state.sessions_dirty.iter().cloned().collect();
        let rebuilt = self.inbox.project(
            &self.session,
            &mut self.state.sessions,
            Projection {
                request,
                service: self.published_service.as_ref(),
                owner: self.active.as_ref().map(|active| &active.sessions),
                snapshots: &self.snapshots,
                project: &project,
                dirty: &dirty,
                all: self.state.sessions_reset,
            },
        );
        self.state.sessions_dirty.extend(rebuilt);
    }

    fn project_history(&mut self, request: u64) -> bool {
        let Some(active) = &self.active else {
            return false;
        };
        self.inbox.project_history(
            &active.sessions,
            || active.owner.is_invalidated(),
            HistoryProjection {
                request,
                service: &active.service,
                demand: &self.reading_demand,
                pending_hints: &active.pending_hints,
                has_snapshot: &|key| self.snapshots.contains_key(key),
                bookmarks: &self.bookmarks,
                viewport_cache: &self.viewport_cache,
                viewport_handoffs: &mut self.viewport_handoffs,
                published_handoffs: &mut self.state.viewport_handoffs,
                rows: &mut self.state.sessions,
                history: &mut self.state.history,
                dirty: &mut self.state.sessions_dirty,
            },
        )
    }

    fn apply_snapshot(
        &mut self,
        snapshot: &BackendSnapshot,
        service: &ServiceId,
        reset: bool,
        preserve_transcripts: bool,
    ) {
        self.session.discover_recoveries(&snapshot.queue_recoveries);
        let previous_snapshots = std::mem::take(&mut self.snapshots);
        let mut previous_rows = std::mem::take(&mut self.state.sessions)
            .into_iter()
            .map(|row| (row.key.clone(), row))
            .collect::<HashMap<_, _>>();
        let mut previous_tabs = std::mem::take(&mut self.state.session_tabs);
        let merged = merge_sessions_with(
            &previous_snapshots,
            &mut previous_rows,
            &mut previous_tabs,
            &snapshot.sessions,
            service,
            reset,
            preserve_transcripts,
        );
        let mut dirty = merged.dirty;
        dirty.extend(removed_session_keys(
            &previous_rows,
            &previous_tabs,
            &merged.snapshots,
        ));
        self.snapshots = merged.snapshots;
        self.state.sessions = merged.sessions;
        self.state.session_tabs = merged.tabs;
        self.state
            .history
            .retain(|key, _| self.snapshots.contains_key(key));
        if reset {
            self.state.sessions_reset = true;
        }
        self.state.sessions_dirty.extend(dirty);
    }

    fn poll_active_observation(&mut self, ctx: &mut PollContext<'_>) -> bool {
        let Some(active) = &mut self.active else {
            return false;
        };
        let polled = active.sessions.poll();
        for key in polled.dirty_sessions {
            self.inbox.mark_dirty(key);
        }
        let changed = polled.needs_frame;
        let (released, closed, refreshing, service, cursor, snapshot_clone) = {
            let state = active.sessions.workspace_observation();
            (
                state.released,
                state.closed,
                state.refreshing,
                active.service.clone(),
                state.snapshot.map(|s| s.cursor.clone()),
                state
                    .snapshot
                    .filter(|s| active.published_cursor.as_ref() != Some(&s.cursor))
                    .cloned(),
            )
        };
        if released || closed || refreshing {
            return changed;
        }
        let Some(snapshot) = snapshot_clone else {
            return changed;
        };
        let cursor = cursor.expect("snapshot has cursor");
        self.apply_snapshot(&snapshot, &service, false, true);
        if let Some(active) = &mut self.active {
            active.published_cursor = Some(cursor);
            if let Some((hints, layout)) = active.deferred_reveal.take() {
                self.complete_reveal_with_snapshot(ctx, hints, layout);
            }
        }
        let _ = changed;
        true
    }

    fn complete_reveal_with_snapshot(
        &mut self,
        ctx: &mut PollContext<'_>,
        mut hints: Vec<SessionKey>,
        layout: Option<LayoutRecord>,
    ) {
        let Some(active) = &mut self.active else {
            return;
        };
        if let Some(record) = layout.as_ref() {
            for session_key in saved::readers(active.owner.key(), record, true) {
                if !hints.contains(&session_key) {
                    hints.push(session_key);
                }
            }
            if hints.is_empty()
                && let Some(key) = saved::first_in_empty_dock(
                    active.owner.key(),
                    record,
                    self.state.sessions.iter().map(|row| &row.key),
                )
            {
                hints.push(key.clone());
            }
        }
        let snapshot_opt = active.sessions.workspace_observation().snapshot;
        active.details.admit_prewarmed_details(
            snapshot_opt,
            &active.service,
            &hints,
            &mut self.inbox,
            &mut self.warm_readings,
        );
        self.prepare_workspace_details(ctx.active_request, ctx.current_request, hints);
    }
}

impl<O: SessionsWorkspaceOwner> FeatureRuntime for SessionsFeature<O> {
    fn on_select_started(
        &mut self,
        request: u64,
        workspace: &WorkspaceKey,
        _control: &dyn std::any::Any,
        _ctx: &mut PollContext<'_>,
    ) {
        self.active_request = request;
        self.selected = Some(workspace.clone());
        self.state.error = None;
        self.publish(request);
    }

    fn on_scope_attached(
        &mut self,
        scope: &ScopeAttachment<'_>,
        _ctx: &mut PollContext<'_>,
    ) -> Result<(), String> {
        let owner = scope
            .owner
            .clone()
            .downcast::<O>()
            .map_err(|_| "Sessions workspace owner mismatch".to_owned())?;
        if self.active.is_some() {
            self.retire_active();
        }
        let backend = owner.backend();
        let (mut sessions, details) = match self
            .prewarms
            .take(scope.workspace, scope.service)
            .filter(|entry| !entry.is_settled())
        {
            Some(entry) => (entry.sessions, entry.details),
            None => (
                SessionController::observe_workspace(
                    backend.clone(),
                    scope.workspace.clone(),
                    None,
                )
                .map_err(|error| error.to_string())?,
                Details::default(),
            ),
        };
        let keep: Arc<dyn Send + Sync> = owner.clone();
        self.session_closes.register(
            scope.request,
            closing::CloseAuthority {
                workspace: scope.workspace.clone(),
                service: scope.service.clone(),
                backend: backend.clone(),
                owner: Some(keep),
            },
        );
        self.session = sessions
            .inherit_custody(&mut self.retired_sessions, &mut self.draft_factory)
            .map_err(|error| error.to_string())?;
        self.session.attach_recovery(&backend, scope.workspace);
        self.retired_sessions
            .retain(|owner| owner.has_permission_receipts() || owner.has_custody());

        let retain = scope.reconnecting || std::mem::take(&mut self.retain_content);
        let service_changed = self
            .retained_service
            .as_ref()
            .is_some_and(|previous| previous != scope.service);
        let mut initial_cursor = None;
        let bootstrap_snapshot = sessions.workspace_observation().snapshot.cloned();
        if let Some(snapshot) = bootstrap_snapshot.as_ref() {
            initial_cursor = Some(snapshot.cursor.clone());
            self.session.discover_recoveries(&snapshot.queue_recoveries);
        }
        if retain {
            if let Some(snapshot) = bootstrap_snapshot.as_ref() {
                self.apply_snapshot(snapshot, scope.service, service_changed, true);
            }
            self.state.sessions_reset |= service_changed;
        } else {
            self.snapshots = bootstrap_snapshot
                .as_ref()
                .map(|snapshot| {
                    snapshot
                        .sessions
                        .iter()
                        .map(|s| (s.key.clone(), s.clone()))
                        .collect()
                })
                .unwrap_or_default();
            self.state.sessions = bootstrap_snapshot
                .as_ref()
                .map(|snapshot| {
                    snapshot
                        .sessions
                        .iter()
                        .map(|s| SessionRow::from_snapshot(s, Arc::default(), 0))
                        .collect()
                })
                .unwrap_or_default();
            self.state.session_tabs = self
                .snapshots
                .values()
                .map(|s| (s.key.clone(), SessionTabSnapshot::from_snapshot(s)))
                .collect();
            self.state.history.clear();
            self.state.sessions_reset = true;
        }
        self.active_request = scope.request;
        self.selected = Some(scope.workspace.clone());
        self.published_service = Some(scope.service.clone());
        self.retained_service = None;
        self.connected = true;
        self.state.error = None;
        self.state
            .sessions_dirty
            .extend(self.state.sessions.iter().map(|row| row.key.clone()));
        self.active = Some(ActiveScope {
            owner,
            backend,
            service: scope.service.clone(),
            sessions,
            published_cursor: initial_cursor,
            details,
            pending_hints: HashSet::new(),
            deferred_reveal: None,
        });
        self.project_sessions(scope.request);
        self.publish(scope.request);
        Ok(())
    }

    fn on_scope_revealed(&mut self, scope: &ScopeAttachment<'_>, ctx: &mut PollContext<'_>) {
        let layout = scope
            .store
            .map(|store| store.read(&Selector::layout(scope.workspace.clone())).value);
        let hints = scope
            .hints
            .downcast_ref::<Vec<SessionKey>>()
            .cloned()
            .unwrap_or_default();
        if let Some(active) = &mut self.active {
            if active.sessions.workspace_observation().snapshot.is_none() {
                let polled = active.sessions.poll();
                for key in polled.dirty_sessions {
                    self.inbox.mark_dirty(key);
                }
                if let Some(snapshot) = active.sessions.workspace_observation().snapshot.cloned() {
                    let cursor = snapshot.cursor.clone();
                    let service = active.service.clone();
                    self.apply_snapshot(&snapshot, &service, false, true);
                    if let Some(active) = &mut self.active {
                        active.published_cursor = Some(cursor);
                    }
                }
            }
            if let Some(active) = &mut self.active {
                if active.sessions.workspace_observation().snapshot.is_some() {
                    self.complete_reveal_with_snapshot(ctx, hints, layout);
                } else {
                    active.deferred_reveal = Some((hints, layout));
                }
            }
        }
        self.project_sessions(scope.request);
        self.project_history(scope.request);
        self.publish(scope.request);
    }

    fn on_scope_detached(
        &mut self,
        reason: DetachReason,
        ctx: &mut PollContext<'_>,
    ) -> Result<(), String> {
        self.active_request = ctx.active_request;
        match reason {
            DetachReason::Shutdown => {
                self.clear_readings_only();
                self.refuse_commands();
                return Ok(());
            }
            DetachReason::LinkLost => {
                if self.retained_service.is_none() {
                    self.retained_service = self.published_service.clone();
                }
                self.warm_readings.clear();
                self.retain_content = false;
                self.session_closes.revoke_authorities();
                self.retire_active();
                self.connected = false;
                self.publish(ctx.active_request);
                if self.retired_sessions.len() >= 32 {
                    return Err("Original permission observers are retained; reconnect deferred until receipt custody can be transferred.".into());
                }
            }
            DetachReason::Reconnect => {
                if self.retained_service.is_none() {
                    self.retained_service = self.published_service.clone();
                }
                self.retain_content = true;
                self.session_closes.revoke_authorities();
                self.retire_active();
                if self.retired_sessions.len() >= 32 {
                    return Err("Original permission observers are still pending; workspace replacement deferred.".into());
                }
                self.published_service = None;
                self.publish(ctx.active_request);
            }
            DetachReason::Navigate => {
                self.retained_service = None;
                self.retain_content = false;
                self.session_closes.revoke_authorities();
                self.retire_active();
                if self.retired_sessions.len() >= 32 {
                    return Err("Original permission observers are still pending; workspace replacement deferred.".into());
                }
                self.snapshots.clear();
                self.state.sessions.clear();
                self.state.session_tabs.clear();
                self.state.history.clear();
                self.published_service = None;
                self.state.sessions_reset = true;
                self.publish(ctx.active_request);
            }
            DetachReason::Reset => {
                let publish_request = ctx.current_request.load(Ordering::Acquire);
                self.active_request = publish_request;
                self.warm_readings.clear();
                self.retained_service = None;
                self.retain_content = false;
                self.session_closes.revoke_authorities();
                self.retire_active();
                if self.retired_sessions.len() >= 32 {
                    return Err("Original permission observers are retained; reconnect deferred until receipt custody can be transferred.".into());
                }
                self.snapshots.clear();
                self.state.sessions.clear();
                self.state.session_tabs.clear();
                self.state.history.clear();
                self.state.error = None;
                self.selected = None;
                self.published_service = None;
                self.connected = false;
                self.state.sessions_reset = true;
                self.publish(publish_request);
            }
            DetachReason::Released => {
                self.warm_readings.clear();
                self.retained_service = None;
                self.retain_content = false;
                self.session_closes.revoke_authorities();
                self.retire_active();
                self.state.history.clear();
                for row in &mut self.state.sessions {
                    row.withdraw();
                    row.transcript = Default::default();
                    row.reading_namespace = 0;
                }
                self.published_service = None;
                self.state.sessions_reset = true;
                self.publish(ctx.active_request);
            }
        }
        Ok(())
    }

    fn on_prewarm(&mut self, event: PrewarmEvent<'_>, ctx: &mut PollContext<'_>) -> bool {
        match event {
            PrewarmEvent::Start(target) => {
                let Some(owner) = target.owner.clone().downcast::<O>().ok() else {
                    return true;
                };
                let Some(store) = target.store else {
                    return true;
                };
                let Ok(sessions) = SessionController::observe_workspace(
                    owner.backend(),
                    target.workspace.clone(),
                    None,
                ) else {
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
                self.prewarms.insert(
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
            PrewarmEvent::Poll { workspace, service } => {
                let Some(mut entry) = self.prewarms.take(workspace, service) else {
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
                self.prewarms
                    .insert(workspace.clone(), service.clone(), entry);
                settled
            }
            PrewarmEvent::Cancel { workspace, service } => {
                if let Some(mut entry) = self.prewarms.take(workspace, service) {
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
    }

    fn on_catalog_updated(&mut self, catalog: &WorkspaceCatalog, _ctx: &mut PollContext<'_>) {
        self.connected = catalog.connected;
        self.workspace_projects = catalog
            .workspaces
            .iter()
            .map(|row| (row.key.clone(), row.project_id.clone()))
            .collect();
    }

    fn on_workspace_archived(&mut self, key: &WorkspaceKey, ctx: &mut PollContext<'_>) {
        self.session_closes.retire_close_workspace(key);
        self.prewarms.retain_workspace(key);
        if self.selected.as_ref() == Some(key) {
            self.retire_active();
            self.snapshots.clear();
            self.selected = None;
            self.published_service = None;
            self.state.sessions.clear();
            self.state.session_tabs.clear();
            self.state.history.clear();
            self.state.sessions_reset = true;
            self.publish(ctx.active_request);
        }
    }

    fn on_locale_changed(&mut self, locale: SupportedLocale) {
        self.inbox.mark_all_dirty();
        let mut changed = self.inbox.set_history_locale(locale);
        changed |= self.session.set_reading_locale(locale);
        self.locale_dirty |= changed;
    }

    fn poll(&mut self, ctx: &mut PollContext<'_>) -> bool {
        self.active_request = ctx.active_request;
        let mut changed = self.apply_edits();
        changed |= self.poll_retired_sessions();
        if std::mem::take(&mut self.locale_dirty) {
            changed = true;
        }
        if ctx.stopping {
            self.refuse_commands();
            self.clear_readings_only();
            if let Some(active) = &mut self.active {
                changed |= active.sessions.poll().needs_frame;
            }
        } else {
            changed |= self.poll_active_observation(ctx);
            for snapshot in self.snapshots.values() {
                if self
                    .session
                    .fence_context(snapshot, self.published_service.as_ref())
                {
                    changed = true;
                    self.inbox.mark_dirty(snapshot.key.clone());
                }
            }
            changed |= self.inbox.reconcile_command_discovery(
                &mut self.session,
                ctx.active_request,
                self.published_service.as_ref(),
                &self.snapshots,
            );
            changed |= self.poll_details(ctx);
            self.drain_commands(ctx.active_request);
            changed |= self.create_sessions(ctx);
            changed |= self.dispatch_reading(ctx);
        }
        changed |= self.poll_creation(ctx.active_request);
        changed |= self.poll_first_prompts(ctx.active_request);
        self.poll_closes();
        changed |= self.apply_edits();
        for snapshot in self.snapshots.values() {
            if self.session.reconcile(
                snapshot,
                self.published_service.as_ref(),
                self.inbox.pinned(&snapshot.key),
            ) {
                changed = true;
                self.inbox.mark_dirty(snapshot.key.clone());
            }
        }
        if self.inbox.poll_inspections(
            &mut self.session,
            ctx.active_request,
            self.published_service.as_ref(),
            &self.snapshots,
        ) {
            changed = true;
            self.inbox.mark_all_dirty();
        }
        changed |= self.inbox.poll_command_discovery(&mut self.session);
        changed |= self.inbox.deliver_created(&mut self.session);
        if self
            .session
            .poll_queue(&self.snapshots, &|key| self.inbox.pinned(key), ctx.stopping)
        {
            changed = true;
            self.inbox.mark_all_dirty();
        }
        changed |= self
            .inbox
            .poll_history(ctx.current_request.load(Ordering::Acquire));
        if changed {
            self.project_sessions(ctx.active_request);
        }
        changed |= self.project_history(ctx.active_request);
        if changed {
            self.publish(ctx.active_request);
        }
        self.viewport_cache.flush(&self.runtime, ctx.now);
        self.bookmarks.flush(&self.runtime, ctx.now);
        changed
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.active
            .as_ref()
            .and_then(|active| active.details.next_deadline())
    }

    fn on_shutdown(&mut self, _ctx: &mut PollContext<'_>) {
        self.refuse_commands();
        self.clear_readings_only();
    }

    fn is_settled(&self) -> bool {
        self.inbox.settled()
            && self.session_closes.is_empty()
            && self.session.is_settled()
            && self
                .retired_sessions
                .iter()
                .all(|owner| owner.permission_receipts_settled())
            && self
                .active
                .as_ref()
                .is_none_or(|active| active.sessions.permission_receipts_settled())
    }

    fn on_finished(&mut self) {
        self.refuse_commands();
        self.retire_active();
        self.retired_sessions.clear();
        self.viewport_cache.finish(&self.runtime);
        self.bookmarks.finish(&self.runtime);
    }
}
