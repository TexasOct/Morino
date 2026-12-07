//! Runtime plugin owning session custody, observations, details, history, and lifecycle.
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender, TryRecvError},
    },
    time::Instant,
};

#[cfg(feature = "test-support")]
use std::sync::atomic::AtomicUsize;

use octarium_api::{
    BackendHandle, BackendSnapshot, ServiceId, SessionKey, WorkspaceKey, identity::EventCursor,
    snapshots::SessionSnapshot,
};
use octarium_domain::{settings::locale::SupportedLocale, workspace::ProjectId};
use octarium_logging::Logger;
use octarium_sync::PoisonExt;
use octarium_ui_runtime::{
    feature::{
        FeatureHandles, FeatureRegistry, FeatureRuntime, PollContext, RequestGate, RuntimeEnv,
    },
    scope::{DetachReason, PrewarmTarget, ScopeAttachment, ScopeStamp, Scoped, WorkspaceCatalog},
};
use octarium_ui_store::{LayoutRecord, Selector};
use tokio::sync::Notify;

#[cfg(feature = "test-support")]
use crate::controller::closing::CloseAuthority;
use crate::{
    controller::{
        DraftFactory, SessionController, SessionDraftStore, SessionHandle,
        closing::{self, CloseIntent},
        creation::{CreationUpdate, Creations},
        details::{
            DetailProjection, DetailRestore, DetailWorkspace, Details, MountedDemand,
            PrewarmDetails, WarmReadings,
        },
        mailbox::{self, Admission, Outcome, Projection, SessionInbox, SessionMailbox, Watermarks},
        naming::{self, SessionCapture, SessionTicket},
    },
    history::projection::{HistoryProjection, HistoryView},
    publication::{self, Invalidations},
    row::SessionRow,
    tab::{SessionTabSnapshot, saved},
    viewport_cache,
};

mod projection;
use projection::{merge_sessions_with, removed_session_keys};

/// Host-injected workspace lease capabilities needed by the Sessions runtime plugin.
pub trait SessionsWorkspaceOwner: Send + Sync + 'static {
    fn key(&self) -> &WorkspaceKey;
    fn backend(&self) -> BackendHandle;
    fn detail_workspace(&self) -> DetailWorkspace<'_>;
    fn is_invalidated(&self) -> bool;
}

/// Session publication slice consumed by the window model.
#[derive(Clone, Default, PartialEq)]
pub struct SessionsPublication {
    pub watermarks: Watermarks,
    pub sessions: Vec<SessionRow>,
    pub sessions_dirty: Vec<SessionKey>,
    pub sessions_reset: bool,
    pub history: HashMap<SessionKey, HistoryView>,
    pub viewport_previews: viewport_cache::Previews,
    pub viewport_handoffs: viewport_cache::Handoffs,
    pub session_tabs: HashMap<SessionKey, SessionTabSnapshot>,
    pub creating: Option<u64>,
    pub created: Option<(u64, SessionKey)>,
    pub creation_settled: u64,
    pub error: Option<String>,
}

/// Coalescing latest-wins slot that unions dirty session keys across unconsumed publications.
pub struct SessionsSlot {
    inner: Mutex<SessionsSlotInner>,
    ui_wake: Arc<Notify>,
}

#[derive(Default)]
struct SessionsSlotInner {
    scope: ScopeStamp,
    latest: SessionsPublication,
    invalidations: Invalidations,
    pending: bool,
}

impl SessionsSlot {
    pub fn new(ui_wake: Arc<Notify>) -> Self {
        Self {
            inner: Mutex::new(SessionsSlotInner::default()),
            ui_wake,
        }
    }

    pub fn publish(&self, scope: ScopeStamp, mut value: SessionsPublication) {
        let dirty = std::mem::take(&mut value.sessions_dirty);
        let reset = std::mem::take(&mut value.sessions_reset);
        let mut inner = self.inner.lock_or_recover();
        inner.invalidations.record(
            publication::Scope {
                request: scope.request,
                service: scope.service.clone(),
                workspace: scope.workspace.clone(),
            },
            dirty,
            reset,
        );
        inner.scope = scope;
        inner.latest = value;
        inner.pending = true;
        drop(inner);
        self.ui_wake.notify_one();
    }

    pub fn try_take(&self) -> Option<Scoped<SessionsPublication>> {
        let mut inner = self.inner.try_lock().ok()?;
        if !inner.pending {
            return None;
        }
        inner.pending = false;
        let (dirty, reset) = inner.invalidations.drain();
        let mut value = inner.latest.clone();
        value.sessions_dirty = dirty;
        value.sessions_reset = reset;
        Some(Scoped {
            scope: inner.scope.clone(),
            value,
        })
    }

    pub fn take_for_snapshot(&self) -> Scoped<SessionsPublication> {
        let mut inner = self.inner.lock_or_recover();
        inner.pending = false;
        let (dirty, reset) = inner.invalidations.drain();
        let mut value = inner.latest.clone();
        value.sessions_dirty = dirty;
        value.sessions_reset = reset;
        Scoped {
            scope: inner.scope.clone(),
            value,
        }
    }

    pub fn snapshot(&self) -> Scoped<SessionsPublication> {
        let inner = self.inner.lock_or_recover();
        Scoped {
            scope: inner.scope.clone(),
            value: inner.latest.clone(),
        }
    }
}

struct SessionRenameQueued(Option<(SessionCapture, String, SessionTicket)>);

impl Drop for SessionRenameQueued {
    fn drop(&mut self) {
        if let Some((_, _, ticket)) = self.0.take() {
            ticket.fail_before_dispatch("The connection closed before the rename was sent".into());
        }
    }
}

enum SessionCommand {
    Close(CloseIntent),
    Rename(SessionRenameQueued),
}

#[cfg(feature = "test-support")]
type TestSessionsSeedSlot = Arc<Mutex<Option<(ScopeStamp, Vec<SessionRow>)>>>;

/// Non-blocking UI handle to the Sessions runtime plugin.
#[derive(Clone)]
pub struct SessionsHandle {
    mailbox: Arc<SessionMailbox>,
    reading_demand: octarium_ui_sessions_demand::DemandSlotAlias,
    request: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    worker_notify: Arc<Notify>,
    commands: SyncSender<SessionCommand>,
    publication: Arc<SessionsSlot>,
    #[cfg(feature = "test-support")]
    test_close_authorities: Arc<Mutex<Vec<(u64, CloseAuthority)>>>,
    #[cfg(feature = "test-support")]
    test_sessions_seed: TestSessionsSeedSlot,
    #[cfg(feature = "test-support")]
    pending_closes: Arc<AtomicUsize>,
}

// Keep alias local so struct signature stays concise.
mod octarium_ui_sessions_demand {
    pub(super) type DemandSlotAlias = crate::controller::details::DemandSlot;
}

impl SessionsHandle {
    pub fn mailbox(&self) -> &Arc<SessionMailbox> {
        &self.mailbox
    }

    pub fn close_session(&self, intent: CloseIntent) -> Result<(), String> {
        self.commands
            .try_send(SessionCommand::Close(intent))
            .map_err(|e| format!("Session close not admitted: {e}"))?;
        self.worker_notify.notify_one();
        Ok(())
    }

    pub fn rename_session(
        &self,
        capture: SessionCapture,
        name: String,
    ) -> Result<SessionTicket, String> {
        if self.stop.load(Ordering::Acquire)
            || self.request.load(Ordering::Acquire) != capture.request
        {
            return Err("The captured session observation changed".into());
        }
        let ticket = SessionTicket::default();
        self.commands
            .try_send(SessionCommand::Rename(SessionRenameQueued(Some((
                capture,
                name,
                ticket.clone(),
            )))))
            .map_err(|_| "The rename command mailbox is busy or unavailable".to_owned())?;
        self.worker_notify.notify_one();
        Ok(ticket)
    }

    fn register_reading_demand(&self) -> MountedDemand<'_> {
        MountedDemand::register(&self.reading_demand, &self.request, &self.stop)
    }

    pub fn preview_is_current(
        &self,
        request: u64,
        key: &SessionKey,
        preview: &viewport_cache::Preview,
    ) -> bool {
        self.register_reading_demand()
            .preview_is_current(request, key, preview)
    }

    pub fn set_reading_demand(
        &self,
        request: u64,
        service: Option<ServiceId>,
        visible: HashSet<SessionKey>,
        inspector: Option<SessionKey>,
    ) {
        if self
            .register_reading_demand()
            .publish(request, service, visible, inspector)
        {
            self.worker_notify.notify_one();
        }
    }

    pub fn try_take(&self) -> Option<Scoped<SessionsPublication>> {
        self.publication.try_take()
    }

    pub fn take_for_snapshot(&self) -> Scoped<SessionsPublication> {
        self.publication.take_for_snapshot()
    }

    pub fn snapshot(&self) -> Scoped<SessionsPublication> {
        self.publication.snapshot()
    }

    #[cfg(feature = "test-support")]
    pub fn set_fixture_visible(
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

    #[cfg(feature = "test-support")]
    pub fn register_close_authority_for_test(&self, request: u64, authority: CloseAuthority) {
        self.test_close_authorities
            .lock_or_recover()
            .push((request, authority));
    }

    #[cfg(feature = "test-support")]
    pub fn pending_closes_for_test(&self) -> usize {
        self.pending_closes.load(Ordering::Acquire)
    }

    #[cfg(feature = "test-support")]
    pub fn seed_sessions_for_test(&self, scope: ScopeStamp, sessions: Vec<SessionRow>) {
        *self.test_sessions_seed.lock_or_recover() = Some((scope, sessions));
    }
}

struct SessionsStopGate(Arc<SessionMailbox>);

impl RequestGate for SessionsStopGate {
    fn advance(
        &self,
        _request: &AtomicU64,
        _stop: &AtomicBool,
        _next: u64,
        commit: &mut dyn FnMut() -> Result<(), String>,
    ) -> Result<(), String> {
        commit()
    }

    fn on_stop(&self, _stop: &AtomicBool) {
        self.0.close();
    }
}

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

/// Worker-thread runtime plugin for all session state, observations, details, and history.
pub struct SessionsFeature<O> {
    env: RuntimeEnv,
    runtime: tokio::runtime::Handle,
    inbox: SessionInbox,
    reading_demand: crate::controller::details::DemandSlot,
    commands: Receiver<SessionCommand>,
    publication: Arc<SessionsSlot>,
    active: Option<ActiveScope<O>>,
    prewarms: HashMap<(WorkspaceKey, ServiceId), PrewarmedScope<O>>,
    warm_readings: WarmReadings,
    viewport_cache: viewport_cache::Cache,
    bookmarks: viewport_cache::Cache,
    viewport_handoffs: viewport_cache::Previews,
    creations: Creations,
    session_renames: naming::Renames,
    session_closes: closing::Closes,
    session: SessionHandle,
    draft_factory: Option<DraftFactory>,
    snapshots: HashMap<SessionKey, Arc<SessionSnapshot>>,
    retired_sessions: Vec<SessionController>,
    workspace_projects: HashMap<WorkspaceKey, ProjectId>,
    state: SessionsPublication,
    active_request: u64,
    selected: Option<WorkspaceKey>,
    published_service: Option<ServiceId>,
    retained_service: Option<ServiceId>,
    retain_content: bool,
    connected: bool,
    locale_dirty: bool,
    #[cfg(feature = "test-support")]
    test_close_authorities: Arc<Mutex<Vec<(u64, CloseAuthority)>>>,
    #[cfg(feature = "test-support")]
    test_sessions_seed: TestSessionsSeedSlot,
    #[cfg(feature = "test-support")]
    pending_closes: Arc<AtomicUsize>,
}

impl<O: SessionsWorkspaceOwner> SessionsFeature<O> {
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
        ctx: &PollContext<'_>,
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
    fn id(&self) -> &'static str {
        "sessions"
    }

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
            .remove(&(scope.workspace.clone(), scope.service.clone()))
            .filter(|entry| {
                let state = entry.sessions.workspace_observation();
                !state.closed && !state.released && !entry.owner.is_invalidated()
            }) {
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
        let hints = scope.restore_hints.to_vec();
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

    fn on_prewarm_start(&mut self, target: &PrewarmTarget<'_>, ctx: &mut PollContext<'_>) {
        let Some(owner) = target.owner.clone().downcast::<O>().ok() else {
            return;
        };
        let Some(store) = target.store else {
            return;
        };
        let Ok(sessions) =
            SessionController::observe_workspace(owner.backend(), target.workspace.clone(), None)
        else {
            return;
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
            (target.workspace.clone(), target.service.clone()),
            PrewarmedScope {
                owner,
                service: target.service.clone(),
                sessions,
                details,
                readers,
            },
        );
    }

    fn on_prewarm_poll(
        &mut self,
        workspace: &WorkspaceKey,
        service: &ServiceId,
        ctx: &mut PollContext<'_>,
    ) -> bool {
        let Some(entry) = self.prewarms.get_mut(&(workspace.clone(), service.clone())) else {
            return true;
        };
        if entry.owner.is_invalidated() {
            return true;
        }
        entry.sessions.poll();
        let state = entry.sessions.workspace_observation();
        if state.closed || state.released {
            return true;
        }
        entry.readers.poll(
            state.snapshot,
            &entry.owner.detail_workspace(),
            &mut entry.details,
            ctx.tasks.waker(),
        )
    }

    fn on_prewarm_cancel(&mut self, workspace: &WorkspaceKey, service: &ServiceId) {
        if let Some(mut entry) = self.prewarms.remove(&(workspace.clone(), service.clone())) {
            entry.details.cache_prewarmed_details(
                entry.sessions.workspace_observation().snapshot,
                &entry.service,
                &mut self.warm_readings,
            );
            entry.sessions.withdraw_workspace_observation();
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
        let matching: Vec<_> = self
            .prewarms
            .keys()
            .filter(|(ws, _)| ws == key)
            .cloned()
            .collect();
        for entry_key in matching {
            if let Some(mut entry) = self.prewarms.remove(&entry_key) {
                entry.sessions.withdraw_workspace_observation();
            }
        }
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

/// Install the Sessions runtime plugin, its non-blocking UI handle, and its shutdown gate.
pub fn install<O: SessionsWorkspaceOwner>(
    env: &RuntimeEnv,
    handles: &mut FeatureHandles,
    registry: &mut FeatureRegistry,
    runtime: tokio::runtime::Handle,
    logger: Option<Logger>,
) {
    let (mailbox, mut init) = mailbox::channel_init();
    if let Some(logger) = logger {
        init = init.with_logger(logger);
    }
    let wake_notify = env.worker_notify.clone();
    init = init.with_wake(Arc::new(move || wake_notify.notify_one()));
    let inbox = init.into_inbox();
    let draft_root = env.client_directory.join("session-drafts-v1");
    let draft_runtime = runtime.clone();
    let draft_factory = DraftFactory::new(move |key| {
        SessionDraftStore::new(
            draft_root.clone(),
            octarium_store::persistence::DraftScope::new(
                key.workspace.backend.clone(),
                key.workspace.workspace.clone(),
            ),
        )
        .start_on(&draft_runtime)
    });
    let reading_demand = crate::controller::details::DemandSlot::default();
    let publication = Arc::new(SessionsSlot::new(env.ui_wake.clone()));
    let mailbox = Arc::new(mailbox);
    let (cmd_tx, cmd_rx) = mpsc::sync_channel(16);
    #[cfg(feature = "test-support")]
    let test_close_authorities = Arc::new(Mutex::new(Vec::new()));
    #[cfg(feature = "test-support")]
    let test_sessions_seed = Arc::new(Mutex::new(None));
    #[cfg(feature = "test-support")]
    let pending_closes = Arc::new(AtomicUsize::new(0));

    let handle = SessionsHandle {
        mailbox: mailbox.clone(),
        reading_demand: reading_demand.clone(),
        request: env.request.clone(),
        stop: env.stop.clone(),
        worker_notify: env.worker_notify.clone(),
        commands: cmd_tx,
        publication: publication.clone(),
        #[cfg(feature = "test-support")]
        test_close_authorities: test_close_authorities.clone(),
        #[cfg(feature = "test-support")]
        test_sessions_seed: test_sessions_seed.clone(),
        #[cfg(feature = "test-support")]
        pending_closes: pending_closes.clone(),
    };
    handles.insert(handle);
    handles.register_gate(Box::new(SessionsStopGate(mailbox)));

    viewport_cache::remove_legacy_excerpt_cache(&env.client_directory);
    let viewport_cache = viewport_cache::Cache::memory();
    let bookmarks = viewport_cache::Cache::open_bookmarks(env.client_directory.clone());

    registry.register(Box::new(SessionsFeature::<O> {
        env: env.clone(),
        runtime,
        inbox,
        reading_demand,
        commands: cmd_rx,
        publication,
        active: None,
        prewarms: HashMap::new(),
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
        active_request: env.request.load(Ordering::Acquire),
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
    }));
}

#[cfg(test)]
mod tests {
    use octarium_api::{BackendId, SessionKey};
    use octarium_domain::{SessionId, workspace::WorkspaceId};

    use super::*;

    fn key(name: &str) -> SessionKey {
        SessionKey {
            workspace: WorkspaceKey {
                backend: BackendId::parse("latest").unwrap(),
                workspace: WorkspaceId::parse("workspace").unwrap(),
            },
            session: SessionId::new(name),
        }
    }

    fn pub_with(dirty: impl IntoIterator<Item = SessionKey>, reset: bool) -> SessionsPublication {
        SessionsPublication {
            sessions_dirty: dirty.into_iter().collect(),
            sessions_reset: reset,
            ..Default::default()
        }
    }

    fn scope(request: u64, backend: &str, epoch: u128) -> ScopeStamp {
        let backend = BackendId::parse(backend).unwrap();
        ScopeStamp {
            request,
            service: Some(ServiceId {
                backend: backend.clone(),
                epoch,
            }),
            workspace: Some(WorkspaceKey {
                backend,
                workspace: WorkspaceId::parse(backend_name(epoch)).unwrap(),
            }),
        }
    }

    fn backend_name(epoch: u128) -> &'static str {
        if epoch == 1 { "first" } else { "second" }
    }

    #[test]
    fn coalesced_publications_union_dirty_keys_until_taken() {
        let slot = SessionsSlot::new(Arc::new(Notify::new()));
        let s = ScopeStamp {
            request: 1,
            service: None,
            workspace: None,
        };
        slot.publish(s.clone(), pub_with([key("a")], false));
        slot.publish(s, pub_with([key("b")], false));
        let taken = slot.try_take().expect("published model");
        let mut dirty = taken.value.sessions_dirty;
        dirty.sort_by_key(|key| key.session.to_string());
        assert_eq!(dirty, vec![key("a"), key("b")]);
        assert!(!taken.value.sessions_reset);
        assert!(slot.try_take().is_none());
    }

    #[test]
    fn a_new_request_clears_dirty_keys_even_without_a_callers_reset() {
        let slot = SessionsSlot::new(Arc::new(Notify::new()));
        slot.publish(
            ScopeStamp {
                request: 1,
                service: None,
                workspace: None,
            },
            pub_with([key("old")], false),
        );
        slot.publish(
            ScopeStamp {
                request: 2,
                service: None,
                workspace: None,
            },
            pub_with([key("new")], false),
        );
        let taken = slot.try_take().expect("published model");
        assert_eq!(taken.value.sessions_dirty, vec![key("new")]);
        assert!(taken.value.sessions_reset);
    }

    #[test]
    fn service_or_workspace_replacement_clears_dirty_keys() {
        let slot = SessionsSlot::new(Arc::new(Notify::new()));
        slot.publish(scope(1, "first", 1), pub_with([key("old")], false));
        slot.publish(scope(1, "second", 2), pub_with([key("new")], false));
        let taken = slot.try_take().expect("published model");
        assert_eq!(taken.value.sessions_dirty, vec![key("new")]);
        assert!(taken.value.sessions_reset);
    }

    #[test]
    fn replacement_scope_discards_keys_from_the_previous_scope() {
        let slot = SessionsSlot::new(Arc::new(Notify::new()));
        slot.publish(
            ScopeStamp {
                request: 1,
                service: None,
                workspace: None,
            },
            pub_with([key("old")], false),
        );
        slot.publish(
            ScopeStamp {
                request: 2,
                service: None,
                workspace: None,
            },
            pub_with([key("new")], true),
        );
        let taken = slot.try_take().expect("published model");
        assert_eq!(taken.value.sessions_dirty, vec![key("new")]);
        assert!(taken.value.sessions_reset);
    }
}
