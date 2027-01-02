//! Worker-side `FeatureRuntime` implementation for Sessions.

#[cfg(feature = "test-support")]
use std::sync::{Mutex, atomic::AtomicUsize};
use std::{
    any::Any,
    collections::{HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc::{Receiver, TryRecvError},
    },
    time::{Duration, Instant},
};

use morino_api::{
    BackendHandle, BackendSnapshot, Command, CommandResult, MessageKey, Query, QueryResult,
    RequestHandle, RequestPoll, ServiceId, SessionKey, WorkspaceKey, identity::EventCursor,
    snapshots::SessionSnapshot,
};
use morino_domain::{settings::locale::SupportedLocale, workspace::ProjectId};
use morino_sync::PoisonExt;
use morino_ui_core::{
    self as ui_core,
    runtime::{
        activity::ClientActivityMode,
        scope::{DetachReason, ScopeStamp, WorkspaceCatalog},
        tasks::FeatureTasks,
        worker::{RuntimeEnv, WorkerEvent, WorkerHost, WorkerPlugin},
    },
    store::{ClientStore, LayoutRecord, Selector},
};
use tokio::runtime::Handle;

use super::{
    SessionsWorkspaceOwner,
    handle::{ReadingSessionsSlot, SessionCommand},
    prewarm::{PrewarmEvent, SessionsPrewarms},
    projection::{merge_sessions_with, removed_session_keys},
    publication::{SessionsPublication, SessionsSlot},
};
use crate::{
    composer::port::FileSearchTicket,
    controller::{
        DraftFactory, SessionController, SessionHandle, closing,
        creation::{CreationUpdate, Creations},
        details::{DemandSlot, DetailProjection, DetailRestore, Details, ResumeBases},
        mailbox::{self, Admission, Outcome, Projection, SessionInbox},
        naming::{self, SessionCapture, SessionTicket},
    },
    reading::{history::projection::HistoryProjection, row::SessionRow, viewport_cache},
    window::tab::SessionTabSnapshot,
};

/// One worker turn's facts and services.
///
/// This is the narrow replacement for the runtime's old poll context: the
/// plugin sees the request sequence, whether it is stopping, its task scope and
/// the clock, never the runtime itself.
pub(super) struct WorkerCx<'a> {
    pub now: Instant,
    pub stopping: bool,
    pub active_request: u64,
    pub current_request: Arc<AtomicU64>,
    pub tasks: &'a mut dyn FeatureTasks,
}

#[cfg(feature = "test-support")]
use super::handle::TestSessionsSeedSlot;
#[cfg(feature = "test-support")]
use crate::controller::closing::CloseAuthority;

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

/// Worker-thread runtime plugin for all session state, observations, details, and history.
/// The projection deltas the assembler keeps while building one publication.
///
/// A dirty key decides which rows to rebuild, and a replay rebuilds all of
/// them. Both are projection bookkeeping, so they never leave this module: the
/// window derives what changed per key from the snapshot it receives.
#[derive(Default)]
struct Assembly {
    dirty: Vec<SessionKey>,
    reset: bool,
}

pub struct SessionsFeature<O> {
    pub(super) env: RuntimeEnv,
    pub(super) mailbox: Arc<mailbox::SessionMailbox>,
    pub(super) runtime: Handle,
    pub(super) inbox: SessionInbox,
    pub(super) reading_demand: DemandSlot,
    pub(super) reading_sessions: ReadingSessionsSlot,
    pub(super) commands: Receiver<SessionCommand>,
    pub(super) publication: Arc<SessionsSlot>,
    active: Option<ActiveScope<O>>,
    prewarms: SessionsPrewarms<O>,
    pub(super) viewport_cache: viewport_cache::Cache,
    pub(super) bookmarks: viewport_cache::Cache,
    viewport_handoffs: viewport_cache::Previews,
    resume_bases: ResumeBases,
    creations: Creations,
    session_renames: naming::Renames,
    session_closes: closing::Closes,
    pub(super) session: SessionHandle,
    pub(super) draft_factory: Option<DraftFactory>,
    snapshots: HashMap<SessionKey, Arc<SessionSnapshot>>,
    retired_sessions: Vec<SessionController>,
    workspace_projects: HashMap<WorkspaceKey, ProjectId>,
    state: SessionsPublication,
    assembly: Assembly,
    pub(super) active_request: u64,
    selected: Option<WorkspaceKey>,
    published_service: Option<ServiceId>,
    retained_service: Option<ServiceId>,
    retain_content: bool,
    connected: bool,
    locale: SupportedLocale,
    locale_dirty: bool,
    activity_mode: ClientActivityMode,
    background_readonly: bool,
    pub(super) mark_reads:
        HashMap<SessionKey, (ServiceId, MessageKey, RequestHandle<CommandResult>)>,
    pub(super) marked_read: HashMap<SessionKey, (ServiceId, MessageKey)>,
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
        mailbox: Arc<mailbox::SessionMailbox>,
        runtime: Handle,
        inbox: SessionInbox,
        reading_demand: DemandSlot,
        reading_sessions: ReadingSessionsSlot,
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
            mailbox,
            runtime,
            inbox,
            reading_demand,
            reading_sessions,
            commands,
            publication,
            active: None,
            prewarms: SessionsPrewarms::default(),
            viewport_cache,
            bookmarks,
            viewport_handoffs: Default::default(),
            resume_bases: ResumeBases::default(),
            creations: Default::default(),
            session_renames: Default::default(),
            session_closes: Default::default(),
            session: SessionHandle::default(),
            draft_factory: Some(draft_factory),
            snapshots: HashMap::new(),
            retired_sessions: Vec::new(),
            workspace_projects: HashMap::new(),
            state: SessionsPublication::default(),
            assembly: Assembly::default(),
            active_request,
            selected: None,
            published_service: None,
            retained_service: None,
            retain_content: false,
            connected: false,
            locale: SupportedLocale::default(),
            locale_dirty: false,
            activity_mode: ClientActivityMode::ForegroundActive,
            background_readonly: false,
            mark_reads: HashMap::new(),
            marked_read: HashMap::new(),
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
        let snapshot_ready = self.connected
            && self.active.as_ref().is_some_and(|active| {
                let observation = active.sessions.workspace_observation();
                self.selected.as_ref() == Some(active.owner.key())
                    && self.published_service.as_ref() == Some(&active.service)
                    && active.published_cursor.is_some()
                    && !observation.refreshing
                    && !observation.released
                    && !observation.closed
            });
        let published = SessionsPublication {
            snapshot_ready,
            watermarks: self.state.watermarks,
            sessions: self.state.sessions.clone(),
            history: self.state.history.clone(),
            viewport_previews: self.state.viewport_previews.clone(),
            viewport_handoffs: self.state.viewport_handoffs.clone(),
            session_tabs: self.state.session_tabs.clone(),
            creating: self.state.creating,
            created: self.state.created.clone(),
            creation_settled: self.state.creation_settled,
            error: self.state.error.clone(),
        };
        // The projection deltas are the assembler's own ledger: they decide
        // which rows to rebuild, not which rows the window has seen.
        self.assembly.dirty.clear();
        self.assembly.reset = false;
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
        self.marked_read.clear();
        if let Some(mut active) = self.active.take() {
            active.sessions.withdraw_workspace_observation();
            if active.sessions.has_permission_receipts() || active.sessions.has_custody() {
                self.retired_sessions.push(active.sessions);
            }
        }
    }

    fn sync_mark_read(&mut self, request: u64) -> bool {
        let mut settled = Vec::new();
        for (key, (_, _, handle)) in &self.mark_reads {
            match handle.try_poll() {
                Ok(RequestPoll::Pending) => {}
                Ok(RequestPoll::Ready(_)) | Err(_) => {
                    settled.push(key.clone());
                }
            }
        }
        let changed = !settled.is_empty();
        for key in settled {
            self.mark_reads.remove(&key);
        }
        let (req, svc, sessions) = self
            .reading_sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if req != request {
            return changed;
        }
        let Some(active) = &self.active else {
            return changed;
        };
        if svc.as_ref() != Some(&active.service) {
            return changed;
        }
        self.marked_read.retain(|k, _| sessions.contains(k));
        for key in sessions {
            let Some(snapshot) = self
                .snapshots
                .get(&key)
                .or_else(|| self.inbox.reading_detail(&key))
            else {
                continue;
            };
            let Some(latest) = snapshot.read_state.latest.as_ref() else {
                continue;
            };
            if latest.session != key {
                continue;
            }
            let needs_mark = snapshot.read_state.read_through.as_ref() != Some(latest)
                || snapshot.summary.unread_activity;
            if !needs_mark {
                continue;
            }
            let target = (active.service.clone(), latest.clone());
            if self
                .mark_reads
                .get(&key)
                .is_some_and(|(s, m, _)| s == &target.0 && m == &target.1)
                || self.marked_read.get(&key) == Some(&target)
            {
                continue;
            }
            match active.backend.command(Command::MarkRead {
                service: active.service.clone(),
                through: latest.clone(),
            }) {
                Ok(handle) => {
                    self.mark_reads
                        .insert(key.clone(), (target.0.clone(), target.1.clone(), handle));
                    self.marked_read.insert(key, target);
                }
                Err(_) => {
                    self.marked_read.insert(key, target);
                }
            }
        }
        changed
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
                Ok(SessionCommand::SearchWorkspaceFiles(mut queued)) => {
                    if let Some((captured_request, workspace, query, limit, ticket)) =
                        queued.0.take()
                    {
                        self.dispatch_workspace_file_search(
                            request,
                            captured_request,
                            workspace,
                            query,
                            limit,
                            ticket,
                        );
                    }
                }
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        }
    }

    fn dispatch_workspace_file_search(
        &mut self,
        active_request: u64,
        captured_request: u64,
        workspace: WorkspaceKey,
        query: String,
        limit: u16,
        ticket: FileSearchTicket,
    ) {
        if self.env.stop.load(Ordering::Acquire)
            || self.env.request.load(Ordering::Acquire) != captured_request
            || active_request != captured_request
        {
            ticket.resolve(Err("The workspace scope changed".into()));
            return;
        }
        let Some((backend, owner)) = self.active.as_ref().and_then(|active| {
            (active.owner.key() == &workspace).then(|| {
                let owner: Arc<dyn Send + Sync> = active.owner.clone();
                (active.backend.clone(), owner)
            })
        }) else {
            ticket.resolve(Err("The active workspace is unavailable".into()));
            return;
        };
        let query_cmd = Query::SearchWorkspaceFiles {
            workspace,
            query,
            limit,
        };
        self.runtime.spawn(async move {
            let _owner = owner;
            let handle = match backend.query(query_cmd) {
                Ok(handle) => handle,
                Err(error) => {
                    ticket.resolve(Err(error.to_string()));
                    return;
                }
            };
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            loop {
                match handle.try_poll() {
                    Ok(RequestPoll::Pending) => {
                        if tokio::time::Instant::now() >= deadline {
                            ticket.resolve(Err("Workspace file search timed out".into()));
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                    Ok(RequestPoll::Ready(Ok(QueryResult::WorkspaceFiles(matches)))) => {
                        ticket.resolve(Ok(matches));
                        break;
                    }
                    Ok(RequestPoll::Ready(Ok(_))) => {
                        ticket.resolve(Err(
                            "Unexpected query result for workspace file search".into()
                        ));
                        break;
                    }
                    Ok(RequestPoll::Ready(Err(error))) | Err(error) => {
                        ticket.resolve(Err(error.to_string()));
                        break;
                    }
                }
            }
        });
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

    fn create_sessions(&mut self, ctx: &WorkerCx<'_>) -> bool {
        let Some(mailbox::CreateSession {
            workspace,
            submission,
            first,
            initial,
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
            initial,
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

    fn dispatch_reading(&mut self, ctx: &WorkerCx<'_>) -> bool {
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
        let session_handle = &mut self.session;
        let dirty = &mut self.assembly.dirty;
        self.creations
            .poll_registered(request, |update| match update {
                CreationUpdate::Settled(submission) => {
                    state.creating = None;
                    state.creation_settled = state.creation_settled.max(submission);
                }
                CreationUpdate::Created(submission, session) => {
                    state.created = Some((submission, session));
                }
                CreationUpdate::FirstPromptStarted(dispatched) => {
                    let key = dispatched.session.clone();
                    let _ = session_handle.seed_local_message(
                        &dispatched.session,
                        dispatched.service,
                        dispatched.client_message_id,
                        dispatched.text,
                        dispatched.images,
                        dispatched.handle,
                        dispatched.receipt,
                    );
                    dirty.push(key);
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

    fn poll_details(&mut self, ctx: &WorkerCx<'_>) -> bool {
        let Some(active) = &mut self.active else {
            return false;
        };
        self.inbox.poll_details(
            &mut active.details,
            &active.owner.detail_workspace(),
            ctx.tasks.waker(),
            DetailProjection {
                current_request: &ctx.current_request,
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
                warm_readings: self.prewarms.warm_readings_mut(),
                resume_bases: &mut self.resume_bases,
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
        // A link failure keeps retained readings without an observation owner
        // to project against; never overwrite them with empty defaults.
        if self.active.is_none() && (self.published_service.is_some() || self.retain_content) {
            return;
        }
        let projects = &self.workspace_projects;
        let project = |workspace: &WorkspaceKey| projects.get(workspace).cloned();
        let dirty: HashSet<SessionKey> = self.assembly.dirty.iter().cloned().collect();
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
                all: self.assembly.reset,
            },
        );
        self.assembly.dirty.extend(rebuilt);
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
                dirty: &mut self.assembly.dirty,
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
            self.assembly.reset = true;
        }
        self.assembly.dirty.extend(dirty);
    }

    fn poll_active_observation(&mut self, ctx: &mut WorkerCx<'_>) -> bool {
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
        ctx: &mut WorkerCx<'_>,
        mut hints: Vec<SessionKey>,
        layout: Option<LayoutRecord>,
    ) {
        let Some(active) = &mut self.active else {
            return;
        };
        if let Some(record) = layout.as_ref()
            && !record.cleared
            && hints.is_empty()
            && let Some(row) = self
                .state
                .sessions
                .iter()
                .find(|row| &row.key.workspace == active.owner.key())
        {
            hints.push(row.key.clone());
        }
        let snapshot_opt = active.sessions.workspace_observation().snapshot;
        active.details.admit_prewarmed_details(
            snapshot_opt,
            &active.service,
            &hints,
            &mut self.inbox,
            self.prewarms.warm_readings_mut(),
        );
        self.prepare_workspace_details(ctx.active_request, &ctx.current_request, hints);
    }
}

impl<O: SessionsWorkspaceOwner> SessionsFeature<O> {
    fn on_select_started(
        &mut self,
        request: u64,
        workspace: &WorkspaceKey,
        _control: &dyn Any,
        _ctx: &mut WorkerCx<'_>,
    ) {
        self.active_request = request;
        self.selected = Some(workspace.clone());
        self.state.error = None;
        self.publish(request);
    }

    #[allow(clippy::too_many_arguments)]
    fn on_scope_attached(
        &mut self,
        request: u64,
        workspace: &WorkspaceKey,
        service: &ServiceId,
        owner: Arc<O>,
        reconnecting: bool,
        _ctx: &mut WorkerCx<'_>,
    ) -> Result<(), String> {
        if self.active.is_some() {
            self.retire_active();
        }
        let backend = owner.backend();
        let (mut sessions, details) = match self.prewarms.take_for_attach(workspace, service) {
            Some((sessions, details)) => (sessions, details),
            None => (
                if self.background_readonly {
                    SessionController::observe_workspace_readonly(
                        backend.clone(),
                        workspace.clone(),
                        None,
                    )
                } else {
                    SessionController::observe_workspace(backend.clone(), workspace.clone(), None)
                }
                .map_err(|error| error.to_string())?,
                Details::default(),
            ),
        };
        sessions.set_response_mode(self.background_readonly);
        let keep: Arc<dyn Send + Sync> = owner.clone();
        self.session_closes.register(
            request,
            closing::CloseAuthority {
                workspace: workspace.clone(),
                service: service.clone(),
                backend: backend.clone(),
                owner: Some(keep),
            },
        );
        self.session = sessions
            .inherit_custody(&mut self.retired_sessions, &mut self.draft_factory)
            .map_err(|error| error.to_string())?;
        let _ = self.session.set_reading_locale(self.locale);
        self.session.set_recovery_readonly(
            self.background_readonly,
            (!self.background_readonly).then_some(&backend),
            Some(workspace),
        );
        self.session.attach_recovery(&backend, workspace);
        self.retired_sessions
            .retain(|owner| owner.has_permission_receipts() || owner.has_custody());

        let retain = reconnecting || std::mem::take(&mut self.retain_content);
        let service_changed = self
            .retained_service
            .as_ref()
            .is_some_and(|previous| previous != service);
        let mut initial_cursor = None;
        let bootstrap_snapshot = sessions.workspace_observation().snapshot.cloned();
        if let Some(snapshot) = bootstrap_snapshot.as_ref() {
            initial_cursor = Some(snapshot.cursor.clone());
            self.session.discover_recoveries(&snapshot.queue_recoveries);
        }
        if retain {
            if let Some(snapshot) = bootstrap_snapshot.as_ref() {
                self.apply_snapshot(snapshot, service, service_changed, true);
            }
            self.assembly.reset |= service_changed;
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
            self.assembly.reset = true;
        }
        self.active_request = request;
        self.selected = Some(workspace.clone());
        self.published_service = Some(service.clone());
        self.retained_service = None;
        self.connected = true;
        self.state.error = None;
        self.assembly
            .dirty
            .extend(self.state.sessions.iter().map(|row| row.key.clone()));
        self.active = Some(ActiveScope {
            owner,
            backend,
            service: service.clone(),
            sessions,
            published_cursor: initial_cursor,
            details,
            pending_hints: HashSet::new(),
            deferred_reveal: None,
        });
        self.project_sessions(request);
        self.publish(request);
        Ok(())
    }

    fn on_scope_revealed(
        &mut self,
        request: u64,
        workspace: &WorkspaceKey,
        store: Option<&ClientStore>,
        hints: &dyn Any,
        ctx: &mut WorkerCx<'_>,
    ) {
        let layout = store.map(|store| store.read(&Selector::layout(workspace.clone())).value);
        let hints = hints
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
        self.project_sessions(request);
        self.project_history(request);
        self.publish(request);
    }

    fn on_scope_detached(
        &mut self,
        reason: DetachReason,
        ctx: &mut WorkerCx<'_>,
    ) -> Result<(), String> {
        self.active_request = ctx.active_request;
        match reason {
            DetachReason::Shutdown => {
                self.clear_readings_only();
                self.refuse_commands();
                return Ok(());
            }
            DetachReason::LinkLost | DetachReason::Parked => {
                if matches!(reason, DetachReason::Parked) {
                    self.bookmarks.flush_now(&self.runtime);
                }
                if self.retained_service.is_none() {
                    self.retained_service = self.published_service.clone();
                }
                if matches!(reason, DetachReason::LinkLost) {
                    self.prewarms.clear_warm_readings();
                }
                self.retain_content = true;
                self.session_closes.revoke_authorities();
                self.retire_active();
                for row in &mut self.state.sessions {
                    row.mark_disconnected();
                }
                self.published_service = None;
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
                for row in &mut self.state.sessions {
                    row.mark_disconnected();
                }
                if self.retired_sessions.len() >= 32 {
                    return Err("Original permission observers are still pending; workspace replacement deferred.".into());
                }
                self.published_service = None;
                self.publish(ctx.active_request);
            }
            DetachReason::Navigate => {
                self.resume_bases.clear();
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
                self.assembly.reset = true;
                self.publish(ctx.active_request);
            }
            DetachReason::Reset => {
                let publish_request = ctx.current_request.load(Ordering::Acquire);
                self.active_request = publish_request;
                self.prewarms.clear_warm_readings();
                self.resume_bases.clear();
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
                self.assembly.reset = true;
                self.publish(publish_request);
            }
            DetachReason::Released => {
                self.prewarms.clear_warm_readings();
                self.resume_bases.clear();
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
                self.assembly.reset = true;
                self.publish(ctx.active_request);
            }
        }
        Ok(())
    }

    fn on_prewarm(&mut self, event: PrewarmEvent<'_>, ctx: &mut WorkerCx<'_>) -> bool {
        self.prewarms.handle(event, ctx)
    }

    fn on_catalog_updated(&mut self, catalog: &WorkspaceCatalog, _ctx: &mut WorkerCx<'_>) {
        self.connected = catalog.connected;
        self.workspace_projects = catalog
            .workspaces
            .iter()
            .map(|row| (row.key.clone(), row.project_id.clone()))
            .collect();
    }

    fn on_workspace_archived(&mut self, key: &WorkspaceKey, ctx: &mut WorkerCx<'_>) {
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
            self.assembly.reset = true;
            self.publish(ctx.active_request);
        }
    }

    fn on_locale_changed(&mut self, locale: SupportedLocale) {
        self.locale = locale;
        self.inbox.mark_all_dirty();
        let mut changed = self.inbox.set_history_locale(locale);
        changed |= self.session.set_reading_locale(locale);
        self.locale_dirty |= changed;
    }

    fn poll_inner(&mut self, ctx: &mut WorkerCx<'_>) -> bool {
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
        ) | self.inbox.poll_steerings(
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
        if !ctx.stopping {
            changed |= self.sync_mark_read(ctx.active_request);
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

    fn next_deadline_inner(&self) -> Option<Instant> {
        self.active
            .as_ref()
            .and_then(|active| active.details.next_deadline())
    }

    fn shutdown(&mut self, _ctx: &mut WorkerCx<'_>) {
        self.mailbox.close();
        self.refuse_commands();
        self.clear_readings_only();
    }

    fn settled_inner(&self) -> bool {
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

    fn finished_inner(&mut self) {
        self.mailbox.close();
        self.refuse_commands();
        self.retire_active();
        self.retired_sessions.clear();
        self.viewport_cache.finish(&self.runtime);
        self.bookmarks.finish(&self.runtime);
    }
}

/// Build one worker turn's context from the host and the runtime's request epoch.
fn worker_cx<'a>(
    host: &'a mut dyn WorkerHost,
    current_request: Arc<AtomicU64>,
    now: Instant,
) -> WorkerCx<'a> {
    let stopping = host.stopping();
    let active_request = host.request();
    WorkerCx {
        now,
        stopping,
        active_request,
        current_request,
        tasks: host.tasks(),
    }
}

impl<O: SessionsWorkspaceOwner> WorkerPlugin for SessionsFeature<O> {
    fn id(&self) -> &'static str {
        "morino.sessions"
    }

    fn event(&mut self, event: WorkerEvent<'_>, host: &mut dyn WorkerHost) {
        let now = Instant::now();
        match event {
            WorkerEvent::Connected => self.connected = true,
            WorkerEvent::SelectStarted {
                request, workspace, ..
            } => {
                let mut cx = worker_cx(host, self.env.request.clone(), now);
                self.on_select_started(request, workspace, &(), &mut cx);
            }
            WorkerEvent::ScopeAttached { scope } => {
                let mut cx = worker_cx(host, self.env.request.clone(), now);
                let owner = scope.owner.clone().downcast::<O>().map_err(|_| {
                    "workspace owner type mismatch for the Sessions plugin".to_owned()
                });
                let attached = owner.and_then(|owner| {
                    self.on_scope_attached(
                        scope.request,
                        scope.workspace,
                        scope.service,
                        owner,
                        scope.reconnecting,
                        &mut cx,
                    )
                });
                if let Err(error) = attached {
                    self.state.error = Some(error);
                    self.publish(scope.request);
                }
            }
            WorkerEvent::ScopeRevealed { scope } => {
                let mut cx = worker_cx(host, self.env.request.clone(), now);
                self.on_scope_revealed(
                    scope.request,
                    scope.workspace,
                    scope.store,
                    scope.hints,
                    &mut cx,
                );
            }
            WorkerEvent::ScopeDetached { scope, reason } => {
                let mut cx = worker_cx(host, self.env.request.clone(), now);
                let mapped = match reason {
                    ui_core::runtime::worker::DetachReason::Archived => {
                        self.on_workspace_archived(scope.workspace, &mut cx);
                        None
                    }
                    ui_core::runtime::worker::DetachReason::Unselected => {
                        Some(if scope.reconnecting {
                            DetachReason::Reconnect
                        } else {
                            DetachReason::Navigate
                        })
                    }
                    ui_core::runtime::worker::DetachReason::LinkLost => {
                        Some(DetachReason::LinkLost)
                    }
                    ui_core::runtime::worker::DetachReason::Parked => Some(DetachReason::Parked),
                    ui_core::runtime::worker::DetachReason::Reconnect => {
                        Some(DetachReason::Reconnect)
                    }
                    ui_core::runtime::worker::DetachReason::Released => {
                        Some(DetachReason::Released)
                    }
                    ui_core::runtime::worker::DetachReason::Reset => Some(DetachReason::Reset),
                    ui_core::runtime::worker::DetachReason::Stopped => Some(DetachReason::Shutdown),
                };
                if let Some(reason) = mapped
                    && let Err(error) = self.on_scope_detached(reason, &mut cx)
                {
                    self.state.error = Some(error);
                }
            }
            WorkerEvent::PrewarmStart { target } => {
                if self.activity_mode.is_background_or_suspended() {
                    return;
                }
                let mut cx = worker_cx(host, self.env.request.clone(), now);
                self.on_prewarm(PrewarmEvent::Start(target), &mut cx);
            }
            WorkerEvent::ActivityChanged(mode) => {
                self.activity_mode = mode;
                if mode.is_background_or_suspended() {
                    self.bookmarks.flush_now(&self.runtime);
                }
            }
            WorkerEvent::BackgroundReadOnlyChanged(readonly) => {
                self.background_readonly = readonly;
                if let Some(active) = &mut self.active {
                    let workspace = active.sessions.workspace_observation().workspace.clone();
                    let backend = active.backend.clone();
                    active.sessions.set_response_mode(readonly);
                    self.session.set_recovery_readonly(
                        readonly,
                        (!readonly).then_some(&backend),
                        Some(&workspace),
                    );
                } else {
                    self.session.set_recovery_readonly(readonly, None, None);
                }
                host.wake_ui();
            }
            WorkerEvent::Revalidate { .. } => {
                if let Some(active) = &mut self.active {
                    active.details.clear_retry_backoffs();
                }
                host.wake_ui();
            }
            WorkerEvent::MemoryWarning => {
                self.prewarms.clear_warm_readings();
                let visible: HashSet<SessionKey> = self
                    .reading_demand
                    .lock_or_recover()
                    .as_ref()
                    .zip(self.published_service.as_ref())
                    .map(|(demand, service)| {
                        demand
                            .visible_keys(self.active_request, Some(service))
                            .into_iter()
                            .collect()
                    })
                    .unwrap_or_default();
                self.resume_bases.retain_sessions(&visible);
            }
            WorkerEvent::PrewarmPoll { workspace, service } => {
                let mut cx = worker_cx(host, self.env.request.clone(), now);
                self.on_prewarm(PrewarmEvent::Poll { workspace, service }, &mut cx);
            }
            WorkerEvent::PrewarmCancel { workspace, service } => {
                let mut cx = worker_cx(host, self.env.request.clone(), now);
                self.on_prewarm(PrewarmEvent::Cancel { workspace, service }, &mut cx);
            }
            WorkerEvent::CatalogUpdated { catalog } => {
                let mut cx = worker_cx(host, self.env.request.clone(), now);
                self.on_catalog_updated(catalog, &mut cx);
            }
            WorkerEvent::Archived { key } => {
                let mut cx = worker_cx(host, self.env.request.clone(), now);
                self.on_workspace_archived(key, &mut cx);
            }
            WorkerEvent::LocaleChanged(locale) => self.on_locale_changed(locale),
            WorkerEvent::Shutdown => {
                let mut cx = worker_cx(host, self.env.request.clone(), now);
                self.shutdown(&mut cx);
            }
        }
    }

    fn poll(&mut self, host: &mut dyn WorkerHost) -> bool {
        let changed = {
            let mut cx = worker_cx(host, self.env.request.clone(), Instant::now());
            self.poll_inner(&mut cx)
        };
        if changed {
            host.wake_ui();
        }
        changed
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.next_deadline_inner()
    }

    fn settled(&self) -> bool {
        self.settled_inner()
    }

    fn finished(&mut self) {
        self.finished_inner();
    }
}

#[cfg(test)]
impl<O: SessionsWorkspaceOwner> SessionsFeature<O> {
    pub(super) fn test_update_snapshot(
        &mut self,
        key: &SessionKey,
        update: impl FnOnce(&mut SessionSnapshot),
    ) {
        let mut next = (*self.snapshots[key]).clone();
        update(&mut next);
        self.snapshots.insert(key.clone(), Arc::new(next));
    }

    pub(super) fn test_retain_content(&self) -> bool {
        self.retain_content
    }

    pub(super) fn test_has_session(&self, key: &SessionKey) -> bool {
        self.state.sessions.iter().any(|row| &row.key == key)
    }

    pub(super) fn test_reading_locale(&self) -> SupportedLocale {
        self.session.reading_locale()
    }
}
