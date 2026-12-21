//! Worker-side [`WorkerPlugin`] implementation for Files.

use std::{
    any::Any,
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::Ordering,
        mpsc::{Receiver, TryRecvError},
    },
};

use octarium_api::{BackendError, ErrorCode, ServiceId, WorkspaceKey};
use octarium_domain::{files::FileOperationError, workspace::WorkspaceTabKey};
use octarium_sync::PoisonExt;
use octarium_ui_core::runtime::{
    prewarm::{PrewarmEntry, Prewarms},
    scope::{ScopeAttachment, ScopeStamp},
    tasks::TaskKey,
    worker::{RuntimeEnv, WorkerEvent, WorkerHost, WorkerPlugin},
};
use octarium_ui_core::store::{ClientStore, LayoutRecord, PaneTree, Selector, TabContent};

#[cfg(any(test, feature = "test-support"))]
use super::handle::TestCreateState;
use super::{
    archive,
    handle::FilesCommand,
    publication::{FilesPublication, Publisher},
};
use crate::{
    browser::{
        DirectoryLane, FilesScope, FilesView,
        workspace::{
            Foreground, Prewarm as FilesPrewarm, Projection, Runtime as FilesRuntime, TreeCacheKey,
        },
    },
    create::coordinator::{AcquiredDirectory, Coordinator},
    editor::{
        DraftReaders, Editor, WorkspaceRegistration,
        source::{CapturedSource, SourceFiles},
    },
    runtime::{
        DraftPersistenceHost, FileCreateCapture, FileTreePreferencesStore, FilesWorkspaceOwner,
    },
};

const SEED_TASK_OWNER: &str = "files:pref-seed";

struct Attached<O: FilesWorkspaceOwner> {
    service: ServiceId,
    owner: Arc<O>,
    store: Option<ClientStore>,
}

struct PendingEditor<O: FilesWorkspaceOwner, C> {
    request: u64,
    control: C,
    scope: FilesScope,
    workspace: Arc<O>,
}

type SeedOutcome<S> = (u64, WorkspaceKey, Result<Option<S>, String>);

pub struct FilesFeature<O: FilesWorkspaceOwner, H: DraftPersistenceHost<O>> {
    pub(super) env: RuntimeEnv,
    pub(super) host: H,
    pub(super) commands: Receiver<FilesCommand<O>>,
    pub(super) files: FilesRuntime,
    pub(super) file_creates: Coordinator,
    pub(super) editors: Arc<Mutex<HashMap<WorkspaceKey, Editor>>>,
    pub(super) requests:
        Arc<Mutex<HashMap<WorkspaceKey, Arc<octarium_ui_core::ipc::request::Requests>>>>,
    pub(super) preferences: Arc<Mutex<Option<Arc<dyn FileTreePreferencesStore>>>>,
    pub(super) publisher: Publisher,
    pub(super) view: FilesView,
    pub(super) editor_error: Option<String>,
    attached: Option<Attached<O>>,
    pending_control: Option<(u64, H::Control)>,
    /// The request whose selection started, so an attachment knows to use the
    /// restore hints it carries.
    pending_select: Option<u64>,
    pending_editor: Option<PendingEditor<O, H::Control>>,
    pending_seed: Option<SeedOutcome<H::Seed>>,
    seed_outcomes: Arc<Mutex<VecDeque<SeedOutcome<H::Seed>>>>,
    prewarms: Prewarms<FilesPrewarm>,
}

impl PrewarmEntry for FilesPrewarm {
    fn is_settled(&self) -> bool {
        FilesPrewarm::is_settled(self)
    }

    fn cancel(&mut self) {
        FilesPrewarm::cancel(self);
    }
}

impl<O: FilesWorkspaceOwner, H: DraftPersistenceHost<O>> FilesFeature<O, H> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        env: RuntimeEnv,
        host: H,
        commands: Receiver<FilesCommand<O>>,
        file_creates: Coordinator,
        editors: Arc<Mutex<HashMap<WorkspaceKey, Editor>>>,
        requests: Arc<Mutex<HashMap<WorkspaceKey, Arc<octarium_ui_core::ipc::request::Requests>>>>,
        preferences: Arc<Mutex<Option<Arc<dyn FileTreePreferencesStore>>>>,
        publisher: Publisher,
    ) -> Self {
        Self {
            env,
            host,
            commands,
            files: FilesRuntime::default(),
            file_creates,
            editors,
            requests,
            preferences,
            publisher,
            view: FilesView::default(),
            editor_error: None,
            attached: None,
            pending_control: None,
            pending_select: None,
            pending_editor: None,
            pending_seed: None,
            seed_outcomes: Arc::default(),
            prewarms: Prewarms::default(),
        }
    }

    fn current_scope(&self, active_request: u64) -> ScopeStamp {
        ScopeStamp {
            request: active_request,
            service: self.attached.as_ref().map(|a| a.service.clone()),
            workspace: self
                .view
                .scope
                .as_ref()
                .map(|scope| scope.workspace.clone()),
        }
    }

    fn publish_state(&self, active_request: u64) -> bool {
        let next = FilesPublication {
            view: self.view.clone(),
            editor_error: self.editor_error.clone(),
        };
        let scope = self.current_scope(active_request);
        self.publisher.publish(scope, next)
    }

    fn attach_editor_with_seed(
        &mut self,
        control: &H::Control,
        scope: FilesScope,
        workspace: Arc<O>,
        store: Option<&ClientStore>,
        seed_result: Result<Option<H::Seed>, String>,
    ) {
        let sessions = workspace.cached_session_keys();
        let layout = store.map(|store| store.read(&Selector::layout(workspace.key().clone())));
        let first_in_empty_dock = layout.as_ref().and_then(|record| {
            first_session_in_empty_dock(workspace.key(), &record.value, sessions.iter())
        });
        let saved_open = layout
            .as_ref()
            .map(|record| saved_layout_sessions(workspace.key(), &record.value, false))
            .unwrap_or_default();
        let client_directory = self.env.client_directory.clone();
        let host = &self.host;
        let editor_result = WorkspaceRegistration::new(&self.editors, &self.env.request).start(
            &scope,
            DraftReaders {
                sessions: &sessions,
                first_in_empty_dock,
                saved_open,
            },
            |draft_scope| {
                host.open_drafts(
                    control,
                    &client_directory,
                    &workspace,
                    seed_result?,
                    draft_scope,
                )
            },
            || registered_editor_source(workspace.clone()),
        );
        if let Err(error) = editor_result {
            self.editor_error = Some(format!("Workspace editor unavailable: {error}"));
        }
        self.view.scope = Some(scope);
    }

    fn revalidate_create_scope(
        &self,
        capture: &FileCreateCapture,
        host: &dyn WorkerHost,
    ) -> Result<(AcquiredDirectory, ServiceId), BackendError> {
        if host.stopping()
            || self.env.request.load(Ordering::Acquire) != capture.scope.request
            || host.request() != capture.scope.request
            || self.attached.is_none()
            || self.view.scope.as_ref() != Some(&capture.scope)
        {
            return Err(refused(
                "The captured file-create scope is no longer current",
            ));
        }
        let attached = self
            .attached
            .as_ref()
            .filter(|attached| {
                attached.owner.key() == &capture.scope.workspace
                    && attached.service == capture.service
            })
            .ok_or_else(|| refused("The captured workspace observation is unavailable"))?;
        let daemon = attached
            .owner
            .daemon_service_id()
            .map_err(|_| refused("The acquired daemon identity is unavailable"))?;
        Ok((acquired_directory(attached.owner.clone()), daemon))
    }

    fn withdraw_foreground(
        &mut self,
        active_request: u64,
        host: &mut dyn WorkerHost,
        retain_view: bool,
    ) {
        host.tasks().cancel_owner(SEED_TASK_OWNER);
        self.file_creates.withdraw();
        if let Some(attached) = &self.attached
            && let Some(editor) = self
                .editors
                .lock()
                .ok()
                .and_then(|editors| editors.get(attached.owner.key()).cloned())
        {
            editor.detach();
        }
        let cache_key = self.attached.as_ref().map(|attached| TreeCacheKey {
            service: attached.service.clone(),
            workspace: attached.owner.key().clone(),
            root: attached.owner.workspace_root().to_path_buf(),
        });
        if retain_view {
            self.files.detach_retaining_view(cache_key, &mut self.view);
        } else {
            self.files.withdraw(cache_key, &mut self.view);
        }
        self.attached = None;
        self.pending_control = None;
        self.pending_select = None;
        self.pending_editor = None;
        self.pending_seed = None;
        self.editor_error = None;
        self.publish_state(active_request);
    }

    fn drain_seed_outcomes(&mut self, host: &dyn WorkerHost) {
        loop {
            let outcome = self.seed_outcomes.lock_or_recover().pop_front();
            let Some((request, workspace, result)) = outcome else {
                break;
            };
            if host.request() != request || self.env.request.load(Ordering::Acquire) != request {
                continue;
            }
            if let Some(pending) = self.pending_editor.take() {
                if pending.request == request && pending.scope.workspace == workspace {
                    let store = self
                        .attached
                        .as_ref()
                        .and_then(|attached| attached.store.clone());
                    self.attach_editor_with_seed(
                        &pending.control,
                        pending.scope,
                        pending.workspace,
                        store.as_ref(),
                        result,
                    );
                } else {
                    self.pending_editor = Some(pending);
                }
            } else {
                self.pending_seed = Some((request, workspace, result));
            }
        }
    }

    fn drain_commands(&mut self, host: &mut dyn WorkerHost) {
        loop {
            match self.commands.try_recv() {
                Ok(FilesCommand::Intent(intent)) => {
                    let prefs = self.preferences.lock_or_recover().clone();
                    let current_request = self.env.request.load(Ordering::Acquire);
                    self.files
                        .dispatch(&mut self.view, intent, current_request, |edit| {
                            let prefs = prefs
                                .as_ref()
                                .ok_or("File-tree preferences are unavailable")?;
                            let mut current = prefs
                                .file_tree()
                                .ok_or("File-tree preferences are not hydrated")?;
                            edit(&mut current);
                            prefs.save_file_tree(current)?;
                            Ok(current)
                        });
                }
                Ok(FilesCommand::PrepareCreate(capture, queued)) => {
                    queued.start(&self.file_creates, || {
                        self.revalidate_create_scope(&capture, host)
                    });
                }
                Ok(FilesCommand::StartMutation {
                    target,
                    service,
                    mutation,
                    refresh,
                    reply,
                }) => {
                    let result = if host.stopping()
                        || self.env.request.load(Ordering::Acquire) != target.scope.request
                        || host.request() != target.scope.request
                        || self.view.scope.as_ref() != Some(&target.scope)
                    {
                        Err(FileOperationError::Denied)
                    } else if let Some(attached) = self.attached.as_ref().filter(|attached| {
                        attached.owner.key() == &target.scope.workspace
                            && attached.service == service
                    }) {
                        let workspace_key = attached.owner.key().clone();
                        let editor = self
                            .editors
                            .lock_or_recover()
                            .get(&target.scope.workspace)
                            .cloned();
                        let stop = self.env.stop.clone();
                        let request = self.env.request.clone();
                        target.register(
                            mutation,
                            &service,
                            crate::mutate::MutationLease {
                                workspace: workspace_key,
                                service: service.clone(),
                                requests: attached.owner.requests().clone(),
                                owner: attached.owner.clone(),
                            },
                            editor,
                            move |expected| {
                                !stop.load(Ordering::Acquire)
                                    && request.load(Ordering::Acquire) == expected
                            },
                            refresh,
                        )
                    } else {
                        Err(FileOperationError::Denied)
                    };
                    let _ = reply.send(result);
                }
                #[cfg(any(test, feature = "test-support"))]
                Ok(FilesCommand::CreateForTest(mut queued)) => {
                    let (capture, parent, name, admission, ticket, _) =
                        queued.0.take().expect("consume queued create once");
                    let result = self.revalidate_create_scope(&capture, host).and_then(
                        |(workspace, daemon)| {
                            self.file_creates.create(
                                workspace,
                                daemon,
                                parent,
                                name,
                                admission.clone(),
                            )
                        },
                    );
                    *ticket.0.lock_or_recover() = match result {
                        Ok(started) => TestCreateState::Started(started),
                        Err(error) => {
                            admission.withdraw();
                            TestCreateState::Refused(error)
                        }
                    };
                }
                #[cfg(any(test, feature = "test-support"))]
                Ok(FilesCommand::SetAttachedForTest(scope, service, owner)) => {
                    self.attached = Some(Attached {
                        service,
                        owner,
                        store: None,
                    });
                    self.view.scope = Some(scope);
                }
                #[cfg(any(test, feature = "test-support"))]
                Ok(FilesCommand::InstallBrowserForTest(scope, browser)) => {
                    self.view.scope = Some(scope);
                    self.files.install_browser_for_test(browser);
                }
                #[cfg(any(test, feature = "test-support"))]
                Ok(FilesCommand::SeedTreeForTest(tree)) => {
                    self.view.tree = Some(tree);
                }
                Ok(FilesCommand::_Phantom(_)) => {}
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        }
    }
}

impl<O: FilesWorkspaceOwner, H: DraftPersistenceHost<O>> WorkerPlugin for FilesFeature<O, H> {
    fn id(&self) -> &'static str {
        "octarium.files"
    }

    fn event(&mut self, event: WorkerEvent<'_>, host: &mut dyn WorkerHost) {
        match event {
            WorkerEvent::Connected => self.on_primary_connected(),
            WorkerEvent::SelectStarted {
                request,
                workspace,
                control,
            } => self.on_select_started(request, workspace, control, host),
            WorkerEvent::ScopeAttached { scope } => {
                if let Err(error) = self.on_scope_attached(scope, host) {
                    self.editor_error = Some(error);
                }
            }
            WorkerEvent::ScopeRevealed { scope } => self.on_scope_revealed(scope),
            WorkerEvent::ScopeDetached { reason, .. } => self.on_scope_detached(reason, host),
            WorkerEvent::PrewarmStart { target } => self.on_prewarm_start(target, host),
            WorkerEvent::PrewarmPoll { workspace, service } => {
                self.on_prewarm_poll(workspace, service);
            }
            WorkerEvent::PrewarmCancel { workspace, service } => {
                self.prewarms.cancel(workspace, service);
            }
            WorkerEvent::CatalogUpdated { .. } | WorkerEvent::ActivityChanged(_) => {}
            WorkerEvent::Revalidate { .. } => self.on_revalidate(host),
            WorkerEvent::MemoryWarning => self.files.clear_cache(),
            WorkerEvent::Archived { key } => self.on_workspace_archived(key, host),
            WorkerEvent::LocaleChanged(_) => {}
            WorkerEvent::Shutdown => self.on_shutdown(host),
        }
    }

    fn poll(&mut self, host: &mut dyn WorkerHost) -> bool {
        if !host.stopping() {
            self.drain_seed_outcomes(host);
            self.drain_commands(host);
        }
        let prefs = self.preferences.lock_or_recover().clone();
        let wake = host.tasks().waker().clone();
        let attached = self.attached.as_ref();
        self.files.project(
            &mut self.view,
            Projection {
                foreground: attached.map(|attached| Foreground {
                    workspace: attached.owner.key(),
                    root: attached.owner.workspace_root(),
                    directory: || register_directory_lane(&*attached.owner),
                    supports_directory_create: attached
                        .owner
                        .register_file_creation()
                        .supports_directory_create(),
                }),
                request: &self.env.request,
                preferences: prefs.as_ref().and_then(|prefs| prefs.file_tree()),
                preferences_error: prefs.as_ref().and_then(|prefs| prefs.error()),
                store: attached.and_then(|attached| attached.store.clone()),
                wake: move || wake.wake_by_ref(),
            },
        );
        self.publish_state(host.request())
    }

    fn prepare_archive(
        &mut self,
        key: &WorkspaceKey,
        _host: &mut dyn WorkerHost,
    ) -> Result<Option<Box<dyn FnOnce()>>, String> {
        let editor = self
            .editors
            .lock()
            .map_err(|_| "Editor registry unavailable")?
            .get(key)
            .cloned();
        let Some(editor) = editor else {
            return Ok(None);
        };
        let guard = editor.prepare_archive()?;
        Ok(Some(archive::commit(guard)))
    }
}

impl<O: FilesWorkspaceOwner, H: DraftPersistenceHost<O>> FilesFeature<O, H> {
    fn on_primary_connected(&mut self) {
        if let Some(prefs) = self.preferences.lock_or_recover().as_ref() {
            prefs.retry_open();
        }
    }

    /// A selection started: drop work for the previous one and prefetch the
    /// remote preferences seed when a typed control handle is supplied.
    fn on_select_started(
        &mut self,
        request: u64,
        workspace: &WorkspaceKey,
        control: &dyn Any,
        host: &mut dyn WorkerHost,
    ) {
        host.tasks().cancel_owner(SEED_TASK_OWNER);
        self.pending_editor = None;
        self.pending_seed = None;
        self.pending_control = None;
        self.pending_select = Some(request);
        let Some(control) = control.downcast_ref::<H::Control>().cloned() else {
            return;
        };
        self.pending_control = Some((request, control.clone()));
        let has_editor = self.editors.lock_or_recover().contains_key(workspace);
        if !has_editor {
            let fut = self.host.fetch_seed(
                control,
                self.env.client_directory.clone(),
                workspace.backend.clone(),
            );
            let outcomes = self.seed_outcomes.clone();
            let key = workspace.clone();
            host.tasks()
                .spawn(TaskKey::new(SEED_TASK_OWNER, request), async move {
                    let result = fut.await;
                    outcomes.lock_or_recover().push_back((request, key, result));
                });
        }
    }

    fn on_scope_attached(
        &mut self,
        scope: &ScopeAttachment<'_>,
        host: &mut dyn WorkerHost,
    ) -> Result<(), String> {
        let owner = Arc::downcast::<O>(Arc::clone(scope.owner))
            .map_err(|_| "Workspace owner type mismatch for octarium-ui-files".to_owned())?;
        let files_scope = self
            .files
            .begin_observation(scope.workspace.clone(), scope.request)
            .map_err(str::to_owned)?;
        self.attached = Some(Attached {
            service: scope.service.clone(),
            owner: owner.clone(),
            store: scope.store.cloned(),
        });
        self.requests
            .lock_or_recover()
            .insert(scope.workspace.clone(), Arc::clone(owner.requests()));
        self.editor_error = None;
        let retained = WorkspaceRegistration::new(&self.editors, &self.env.request)
            .reattach(&files_scope, || registered_editor_source(owner.clone()))?;
        let selection_started = self.pending_select == Some(scope.request);
        self.pending_select = None;
        let prefetched_control = self
            .pending_control
            .take()
            .and_then(|(req, control)| (req == scope.request).then_some(control));
        let control = prefetched_control.clone().or_else(|| {
            selection_started
                .then(|| scope.hints.downcast_ref::<H::Control>().cloned())
                .flatten()
        });
        if let Some(attached) = retained {
            if let Err(error) = attached {
                self.editor_error = Some(format!("Workspace editor unavailable: {error}"));
            }
            self.view.scope = Some(files_scope);
        } else if let Some(control) = control {
            self.pending_control = Some((scope.request, control.clone()));
            if self
                .pending_seed
                .as_ref()
                .is_some_and(|(req, ws, _)| *req == scope.request && ws == scope.workspace)
            {
                let (_, _, seed_result) = self.pending_seed.take().expect("checked above");
                let store = scope.store.cloned();
                self.attach_editor_with_seed(
                    &control,
                    files_scope,
                    owner,
                    store.as_ref(),
                    seed_result,
                );
            } else if !self.pending_editor.as_ref().is_some_and(|pending| {
                pending.request == scope.request && pending.scope == files_scope
            }) {
                if prefetched_control.is_none() {
                    let fut = self.host.fetch_seed(
                        control.clone(),
                        self.env.client_directory.clone(),
                        scope.workspace.backend.clone(),
                    );
                    let outcomes = self.seed_outcomes.clone();
                    let workspace = scope.workspace.clone();
                    let request = scope.request;
                    host.tasks()
                        .spawn(TaskKey::new(SEED_TASK_OWNER, request), async move {
                            let result = fut.await;
                            outcomes
                                .lock_or_recover()
                                .push_back((request, workspace, result));
                        });
                }
                self.pending_editor = Some(PendingEditor {
                    request: scope.request,
                    control,
                    scope: files_scope,
                    workspace: owner,
                });
            }
        } else {
            self.view.scope = Some(files_scope);
        }
        self.publish_state(scope.request);
        Ok(())
    }

    fn on_scope_revealed(&mut self, scope: &ScopeAttachment<'_>) {
        self.files.reveal(
            &TreeCacheKey {
                service: scope.service.clone(),
                workspace: scope.workspace.clone(),
                root: scope.root.to_path_buf(),
            },
            &mut self.view,
        );
        self.publish_state(scope.request);
    }

    fn on_revalidate(&mut self, host: &dyn WorkerHost) {
        self.files.revalidate();
        if let Some(scope) = self.view.scope.as_ref()
            && scope.request == host.request()
            && let Some(editor) = self
                .editors
                .lock()
                .ok()
                .and_then(|editors| editors.get(&scope.workspace).cloned())
        {
            editor.check_open_documents_on_disk(scope);
        }
    }

    fn on_scope_detached(
        &mut self,
        reason: octarium_ui_core::runtime::worker::DetachReason,
        host: &mut dyn WorkerHost,
    ) {
        let retain_view = matches!(
            reason,
            octarium_ui_core::runtime::worker::DetachReason::LinkLost
                | octarium_ui_core::runtime::worker::DetachReason::Reconnect
                | octarium_ui_core::runtime::worker::DetachReason::Parked
        );
        self.withdraw_foreground(host.request(), host, retain_view);
    }

    fn on_prewarm_start(
        &mut self,
        target: &octarium_ui_core::runtime::scope::PrewarmTarget<'_>,
        host: &mut dyn WorkerHost,
    ) {
        let Some(preferences) = self
            .preferences
            .lock_or_recover()
            .as_ref()
            .and_then(|prefs| prefs.file_tree())
        else {
            return;
        };
        let Ok(owner) = Arc::downcast::<O>(Arc::clone(target.owner)) else {
            return;
        };
        let wake = host.tasks().waker().clone();
        let directory = register_directory_lane(&*owner);
        let cache_key = TreeCacheKey {
            service: target.service.clone(),
            workspace: target.workspace.clone(),
            root: target.root.to_path_buf(),
        };
        if let Some(prewarm) =
            FilesPrewarm::register(cache_key, directory, preferences, move || {
                wake.wake_by_ref()
            })
        {
            self.prewarms
                .insert(target.workspace.clone(), target.service.clone(), prewarm);
        }
    }

    fn on_prewarm_poll(&mut self, workspace: &WorkspaceKey, service: &ServiceId) {
        let Some(mut prewarm) = self.prewarms.take(workspace, service) else {
            return;
        };
        self.files.poll_prewarm(&mut prewarm);
        self.prewarms
            .put(workspace.clone(), service.clone(), prewarm);
    }

    fn on_workspace_archived(&mut self, key: &WorkspaceKey, host: &mut dyn WorkerHost) {
        self.prewarms.retain_workspace(key);
        self.requests.lock_or_recover().remove(key);
        if self
            .attached
            .as_ref()
            .is_some_and(|attached| attached.owner.key() == key)
        {
            self.withdraw_foreground(host.request(), host, false);
        } else if self
            .view
            .scope
            .as_ref()
            .is_some_and(|scope| &scope.workspace == key)
        {
            self.view = FilesView::default();
            self.editor_error = None;
            self.publish_state(host.request());
        }
    }

    fn on_shutdown(&mut self, host: &mut dyn WorkerHost) {
        host.tasks().cancel_owner(SEED_TASK_OWNER);
        self.file_creates.withdraw();
        while self.commands.try_recv().is_ok() {}
        self.prewarms.drain_cancel();
        self.requests.lock_or_recover().clear();
        self.withdraw_foreground(host.request(), host, false);
    }
}

pub(super) fn refused(detail: &str) -> BackendError {
    BackendError::new(ErrorCode::StaleRevision, detail)
}

fn acquired_directory<O: FilesWorkspaceOwner>(owner: Arc<O>) -> AcquiredDirectory {
    AcquiredDirectory::new(owner.register_file_creation(), owner)
}

fn register_directory_lane<O: FilesWorkspaceOwner>(owner: &O) -> DirectoryLane {
    DirectoryLane::new(
        owner.requests().clone(),
        owner.key().clone(),
        owner.supports_directory_patches(),
    )
}

fn registered_editor_source<O: FilesWorkspaceOwner>(owner: Arc<O>) -> Arc<dyn SourceFiles> {
    Arc::new(
        CapturedSource::new(owner.requests().clone(), owner.key().clone()).retain_workspace(owner),
    )
}

fn saved_layout_sessions(
    workspace: &WorkspaceKey,
    record: &LayoutRecord,
    selected_only: bool,
) -> Vec<octarium_api::SessionKey> {
    let mut sessions = Vec::new();
    if !record.cleared {
        collect_layout_sessions(
            workspace,
            &record.layout.panes,
            selected_only,
            &mut sessions,
        );
        sessions.retain(|key| !record.layout.closed_sessions.contains(&key.session));
    }
    sessions
}

fn collect_layout_sessions(
    workspace: &WorkspaceKey,
    tree: &PaneTree,
    selected_only: bool,
    out: &mut Vec<octarium_api::SessionKey>,
) {
    match tree {
        PaneTree::Split { first, second, .. } => {
            collect_layout_sessions(workspace, first, selected_only, out);
            collect_layout_sessions(workspace, second, selected_only, out);
        }
        PaneTree::Pane { tabs, selected, .. } => {
            for tab in tabs {
                if selected_only && selected.is_none_or(|id| id != tab.id) {
                    continue;
                }
                let TabContent::Workspace {
                    target: WorkspaceTabKey::Session { session_id },
                } = &tab.content
                else {
                    continue;
                };
                let key = octarium_api::SessionKey {
                    workspace: workspace.clone(),
                    session: session_id.clone(),
                };
                if !out.contains(&key) {
                    out.push(key);
                }
            }
        }
    }
}

fn first_session_in_empty_dock<'a>(
    workspace: &WorkspaceKey,
    record: &LayoutRecord,
    mut sessions: impl Iterator<Item = &'a octarium_api::SessionKey>,
) -> Option<&'a octarium_api::SessionKey> {
    let layout = &record.layout;
    if record.cleared || !matches!(&layout.panes, PaneTree::Pane { tabs, .. } if tabs.is_empty()) {
        return None;
    }
    sessions
        .find(|key| &key.workspace == workspace && !layout.closed_sessions.contains(&key.session))
}
