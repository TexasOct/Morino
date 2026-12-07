//! Runtime plugin adapter for the Files feature (`octarium-ui-runtime`).
//!
//! Owns file-tree observation, retained file editors, directory/file creation
//! admission gates, background prewarm, and scoped view publication without
//! pulling transport or NSH details into the app runtime.

use std::{
    any::Any,
    collections::{HashMap, VecDeque},
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender, TryRecvError},
    },
};

#[cfg(feature = "test-support")]
use octarium_api::files::operations::FileCreateObservation;
use octarium_api::{
    BackendError, BackendId, ErrorCode, ServiceId, SessionKey, WorkspaceKey,
    files::FilesClientPersistence,
};
use octarium_domain::{
    files::FileOperationError, settings::file_tree::FileTreePreferences, workspace::WorkspaceTabKey,
};
use octarium_store::persistence::{ClientStateV4, DraftScope};
use octarium_sync::PoisonExt;
use octarium_ui_ipc::request::Requests;
use octarium_ui_runtime::{
    feature::{
        ArchiveCommit, FeatureHandles, FeatureRegistry, FeatureRuntime, PollContext, RequestGate,
        RuntimeEnv,
    },
    scope::{DetachReason, PrewarmTarget, PublicationSlot, ScopeAttachment, ScopeStamp, Scoped},
    tasks::TaskKey,
};
use octarium_ui_store::{ClientStore, LayoutRecord, PaneTree, Selector, TabContent};

#[cfg(feature = "test-support")]
use crate::browser::FileBrowser;
#[cfg(any(test, feature = "test-support"))]
use crate::browser::FilesAction;
#[cfg(feature = "test-support")]
use crate::create::coordinator::{self, Admission};
use crate::{
    browser::{
        DirectoryLane, FilesIntent, FilesScope, FilesView,
        workspace::{
            Foreground, Prewarm as FilesPrewarm, Projection, Runtime as FilesRuntime, TreeCacheKey,
        },
    },
    create::coordinator::{
        AcquiredDirectory, Admissions, Coordinator, QueuedPreparation, RootTicket,
    },
    editor::{
        ArchiveGuard, DraftReaders, Editor, WorkspaceRegistration,
        source::{CapturedSource, SourceFiles},
    },
    mutate::{MutationLease, MutationTarget, TreeMutation},
};

const SEED_TASK_OWNER: &str = "files:pref-seed";

/// Transport-neutral capabilities required from the host workspace owner.
pub trait FilesWorkspaceOwner: Send + Sync + 'static {
    fn key(&self) -> &WorkspaceKey;
    fn workspace_root(&self) -> &Path;
    fn daemon_service_id(&self) -> Result<ServiceId, String>;
    fn requests(&self) -> &Arc<Requests>;
    fn supports_directory_patches(&self) -> bool;
    fn register_file_creation(&self) -> crate::create::FileCreateTarget;
    fn cached_session_keys(&self) -> Vec<SessionKey>;
}

/// Host handle for reading and persisting file-tree preferences.
pub trait FileTreePreferencesStore: Send + Sync + 'static {
    fn file_tree(&self) -> Option<FileTreePreferences>;
    fn error(&self) -> Option<String>;
    fn save_file_tree(&self, preferences: FileTreePreferences) -> Result<(), String>;
    fn retry_open(&self) {}
}

/// Host adapter for asynchronous remote preference seeding and draft store setup.
pub trait DraftPersistenceHost<O: FilesWorkspaceOwner>: Send + Sync + 'static {
    type Control: Clone + Send + Sync + 'static;

    fn fetch_seed(
        &self,
        control: Self::Control,
        client_directory: PathBuf,
        backend: BackendId,
    ) -> Pin<Box<dyn Future<Output = Result<Option<ClientStateV4>, String>> + Send>>;

    fn open_drafts(
        &self,
        control: &Self::Control,
        client_directory: &Path,
        workspace: &Arc<O>,
        seed: Option<ClientStateV4>,
        draft_scope: DraftScope,
    ) -> Result<Arc<dyn FilesClientPersistence>, String>;
}

/// Captured workspace and daemon identity for queued file/directory creation.
#[derive(Clone)]
pub struct FileCreateCapture {
    pub scope: FilesScope,
    /// Acquired workspace service, not the daemon control epoch.
    pub service: ServiceId,
}

/// Latest-wins publication payload emitted by [`FilesFeature`] to the UI.
#[derive(Clone, Default, PartialEq)]
pub struct FilesPublication {
    pub view: FilesView,
    pub editor_error: Option<String>,
}

#[cfg(feature = "test-support")]
#[derive(Clone)]
pub struct FileCreateTicket(Arc<Mutex<TestCreateState>>, Admission);

#[cfg(feature = "test-support")]
enum TestCreateState {
    Queued,
    Started(coordinator::Ticket),
    Refused(BackendError),
}

#[cfg(feature = "test-support")]
impl FileCreateTicket {
    pub fn withdraw(&self) -> bool {
        self.1.withdraw()
    }

    pub fn progress(&self) -> Result<Option<coordinator::Progress>, BackendError> {
        let state = self.0.lock_or_recover();
        match &*state {
            TestCreateState::Queued => Ok(None),
            TestCreateState::Started(ticket) => Ok(Some(ticket.progress())),
            TestCreateState::Refused(error) => Err(error.clone()),
        }
    }
}

#[cfg(feature = "test-support")]
struct QueuedTestCreate<O: FilesWorkspaceOwner>(
    Option<(
        FileCreateCapture,
        String,
        String,
        Admission,
        FileCreateTicket,
        PhantomOwner<O>,
    )>,
);

#[cfg(feature = "test-support")]
struct PhantomOwner<O>(std::marker::PhantomData<fn() -> O>);

#[cfg(feature = "test-support")]
impl<O> Default for PhantomOwner<O> {
    fn default() -> Self {
        Self(std::marker::PhantomData)
    }
}

#[cfg(feature = "test-support")]
impl<O: FilesWorkspaceOwner> Drop for QueuedTestCreate<O> {
    fn drop(&mut self) {
        if let Some((_, _, _, admission, ticket, _)) = self.0.take() {
            admission.withdraw();
            *ticket.0.lock_or_recover() = TestCreateState::Refused(refused(
                "The connection closed before file-create dispatch",
            ));
        }
    }
}

enum FilesCommand<O: FilesWorkspaceOwner> {
    Intent(FilesIntent),
    PrepareCreate(FileCreateCapture, QueuedPreparation),
    #[cfg(feature = "test-support")]
    CreateForTest(QueuedTestCreate<O>),
    #[cfg(feature = "test-support")]
    SetAttachedForTest(FilesScope, ServiceId, Arc<O>),
    #[cfg(feature = "test-support")]
    InstallBrowserForTest(FilesScope, FileBrowser),
    #[cfg(feature = "test-support")]
    SeedTreeForTest(crate::TreeProjectionItem),
    #[doc(hidden)]
    _Phantom(std::marker::PhantomData<fn() -> O>),
}

/// UI-facing handle for the Files runtime plugin.
pub struct FilesHandle<O: FilesWorkspaceOwner> {
    env: RuntimeEnv,
    commands: SyncSender<FilesCommand<O>>,
    editors: Arc<Mutex<HashMap<WorkspaceKey, Editor>>>,
    file_create_ingress: Admissions,
    preferences: Arc<Mutex<Option<Arc<dyn FileTreePreferencesStore>>>>,
    publication: Arc<PublicationSlot<FilesPublication>>,
    latest: Arc<Mutex<Scoped<FilesPublication>>>,
    #[cfg(feature = "test-support")]
    file_create_probe: Coordinator,
    #[cfg(feature = "test-support")]
    refresh_attempts: Arc<Mutex<Vec<FilesIntent>>>,
    #[cfg(feature = "test-support")]
    submitted_intents: Arc<Mutex<Vec<FilesIntent>>>,
}

impl<O: FilesWorkspaceOwner> Clone for FilesHandle<O> {
    fn clone(&self) -> Self {
        Self {
            env: self.env.clone(),
            commands: self.commands.clone(),
            editors: self.editors.clone(),
            file_create_ingress: self.file_create_ingress.clone(),
            preferences: self.preferences.clone(),
            publication: self.publication.clone(),
            latest: self.latest.clone(),
            #[cfg(feature = "test-support")]
            file_create_probe: self.file_create_probe.clone(),
            #[cfg(feature = "test-support")]
            refresh_attempts: self.refresh_attempts.clone(),
            #[cfg(feature = "test-support")]
            submitted_intents: self.submitted_intents.clone(),
        }
    }
}

impl<O: FilesWorkspaceOwner> FilesHandle<O> {
    pub fn try_take(&self) -> Option<Scoped<FilesPublication>> {
        self.publication.try_take()
    }

    pub fn snapshot(&self) -> Scoped<FilesPublication> {
        self.latest.lock_or_recover().clone()
    }

    pub fn install_preferences(&self, preferences: Arc<dyn FileTreePreferencesStore>) {
        *self.preferences.lock_or_recover() = Some(preferences);
        self.env.wake_worker();
    }

    pub fn submit(&self, intent: FilesIntent) -> Result<(), String> {
        #[cfg(feature = "test-support")]
        if matches!(intent.action, FilesAction::Refresh) {
            self.refresh_attempts.lock_or_recover().push(intent.clone());
        }
        if self.env.stop.load(Ordering::Acquire)
            || self.env.request.load(Ordering::Acquire) != intent.scope.request
        {
            return Err("Files observation changed".into());
        }
        #[cfg(feature = "test-support")]
        self.submitted_intents
            .lock_or_recover()
            .push(intent.clone());
        self.commands
            .try_send(FilesCommand::Intent(intent))
            .map_err(|e| format!("Files command not admitted: {e}"))?;
        self.env.wake_worker();
        Ok(())
    }

    pub fn editor(&self, workspace: &WorkspaceKey) -> Option<Editor> {
        self.editors.try_lock().ok()?.get(workspace).cloned()
    }

    /// A busy registry is unavailable, not an empty authoritative observation.
    pub fn retained_editors(&self) -> Option<Vec<Editor>> {
        Some(self.editors.try_lock().ok()?.values().cloned().collect())
    }

    pub fn start_mutation(
        &self,
        owner: Arc<O>,
        target: MutationTarget,
        service: &ServiceId,
        mutation: TreeMutation,
    ) -> Result<tokio::task::JoinHandle<Result<(), FileOperationError>>, FileOperationError> {
        let workspace_key = owner.key().clone();
        let editor = self.editor(&target.scope.workspace);
        let commands = self.commands.clone();
        let request = self.env.request.clone();
        let stop = self.env.stop.clone();
        let notify = self.env.worker_notify.clone();
        #[cfg(feature = "test-support")]
        let submitted = self.submitted_intents.clone();
        #[cfg(feature = "test-support")]
        let refresh_attempts = self.refresh_attempts.clone();
        target.register(
            mutation,
            service,
            MutationLease {
                workspace: workspace_key,
                service: service.clone(),
                requests: owner.requests().clone(),
                owner,
            },
            editor,
            move |expected| {
                !stop.load(Ordering::Acquire) && request.load(Ordering::Acquire) == expected
            },
            move |refresh| {
                #[cfg(feature = "test-support")]
                {
                    if matches!(refresh.action, FilesAction::Refresh) {
                        refresh_attempts.lock_or_recover().push(refresh.clone());
                    }
                    submitted.lock_or_recover().push(refresh.clone());
                }
                if commands.try_send(FilesCommand::Intent(refresh)).is_ok() {
                    notify.notify_one();
                }
            },
        )
    }

    pub fn prepare_file_directory(
        &self,
        capture: FileCreateCapture,
        parent_relative: String,
    ) -> Result<RootTicket, BackendError> {
        let result = self.file_create_ingress.register(
            capture.scope.request,
            &self.env.request,
            &self.env.stop,
            |admission| {
                let (queued, ticket) = QueuedPreparation::new(parent_relative, admission);
                self.commands
                    .try_send(FilesCommand::PrepareCreate(capture, queued))
                    .map_err(|_| {
                        BackendError::new(ErrorCode::Busy, "File-create mailbox is unavailable")
                    })?;
                Ok(ticket)
            },
        );
        if result.is_ok() {
            self.env.wake_worker();
        }
        result
    }

    #[cfg(feature = "test-support")]
    pub fn prepare_file_root(
        &self,
        capture: FileCreateCapture,
    ) -> Result<RootTicket, BackendError> {
        self.prepare_file_directory(capture, String::new())
    }

    #[cfg(feature = "test-support")]
    pub fn create_file(
        &self,
        capture: FileCreateCapture,
        parent: String,
        name: String,
    ) -> Result<FileCreateTicket, BackendError> {
        let result = self.file_create_ingress.register(
            capture.scope.request,
            &self.env.request,
            &self.env.stop,
            |admission| {
                let ticket = FileCreateTicket(
                    Arc::new(Mutex::new(TestCreateState::Queued)),
                    admission.clone(),
                );
                let queued = QueuedTestCreate(Some((
                    capture,
                    parent,
                    name,
                    admission,
                    ticket.clone(),
                    PhantomOwner::default(),
                )));
                self.commands
                    .try_send(FilesCommand::CreateForTest(queued))
                    .map_err(|_| {
                        BackendError::new(ErrorCode::Busy, "File-create mailbox is unavailable")
                    })?;
                Ok(ticket)
            },
        );
        if result.is_ok() {
            self.env.wake_worker();
        }
        result
    }

    #[cfg(feature = "test-support")]
    pub fn probe_file_create_reply(
        &self,
        probe: impl FnOnce(&FileCreateObservation) + Send + 'static,
    ) {
        self.file_create_probe.probe_execute_reply(Box::new(probe));
    }

    #[cfg(feature = "test-support")]
    pub fn file_create_ingress(&self) -> &Admissions {
        &self.file_create_ingress
    }

    #[cfg(feature = "test-support")]
    pub fn take_refresh_attempts(&self) -> Vec<FilesIntent> {
        std::mem::take(&mut *self.refresh_attempts.lock_or_recover())
    }

    #[cfg(feature = "test-support")]
    pub fn take_submitted_intents(&self) -> Vec<FilesIntent> {
        std::mem::take(&mut *self.submitted_intents.lock_or_recover())
    }

    #[cfg(feature = "test-support")]
    pub fn publish_for_test(&self, scope: ScopeStamp, publication: FilesPublication) {
        *self.latest.lock_or_recover() = Scoped {
            scope: scope.clone(),
            value: publication.clone(),
        };
        self.publication.publish(scope, publication);
    }

    #[cfg(feature = "test-support")]
    pub fn set_attached_for_test(&self, scope: FilesScope, service: ServiceId, owner: Arc<O>) {
        let _ = self
            .commands
            .try_send(FilesCommand::SetAttachedForTest(scope, service, owner));
    }

    #[cfg(feature = "test-support")]
    pub fn install_browser_for_test(&self, scope: FilesScope, browser: FileBrowser) {
        let _ = self
            .commands
            .try_send(FilesCommand::InstallBrowserForTest(scope, browser));
    }

    #[cfg(feature = "test-support")]
    pub fn insert_editor_for_test(&self, workspace: WorkspaceKey, editor: Editor) {
        self.editors.lock_or_recover().insert(workspace, editor);
    }

    #[cfg(feature = "test-support")]
    pub fn seed_tree_for_test(&self, tree: crate::TreeProjectionItem) {
        let _ = self.commands.try_send(FilesCommand::SeedTreeForTest(tree));
    }
}

struct FileCreateGate(Admissions);

impl RequestGate for FileCreateGate {
    fn advance(
        &self,
        _request: &std::sync::atomic::AtomicU64,
        stop: &AtomicBool,
        _next: u64,
        commit: &mut dyn FnMut() -> Result<(), String>,
    ) -> Result<(), String> {
        self.0.advance_with(stop, commit)
    }

    fn on_stop(&self, stop: &AtomicBool) {
        self.0.stop(stop);
    }
}

struct EditorArchiveCommit(ArchiveGuard);

impl ArchiveCommit for EditorArchiveCommit {
    fn commit(self: Box<Self>) {
        ArchiveGuard::commit(self.0);
    }
}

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

type SeedOutcome = (u64, WorkspaceKey, Result<Option<ClientStateV4>, String>);

pub struct FilesFeature<O: FilesWorkspaceOwner, H: DraftPersistenceHost<O>> {
    env: RuntimeEnv,
    host: H,
    commands: Receiver<FilesCommand<O>>,
    files: FilesRuntime,
    file_creates: Coordinator,
    editors: Arc<Mutex<HashMap<WorkspaceKey, Editor>>>,
    preferences: Arc<Mutex<Option<Arc<dyn FileTreePreferencesStore>>>>,
    publication: Arc<PublicationSlot<FilesPublication>>,
    latest: Arc<Mutex<Scoped<FilesPublication>>>,
    view: FilesView,
    editor_error: Option<String>,
    attached: Option<Attached<O>>,
    pending_control: Option<(u64, H::Control)>,
    pending_editor: Option<PendingEditor<O, H::Control>>,
    pending_seed: Option<SeedOutcome>,
    seed_outcomes: Arc<Mutex<VecDeque<SeedOutcome>>>,
    prewarms: HashMap<(WorkspaceKey, ServiceId), FilesPrewarm>,
}

/// Install the Files runtime plugin, request gate, and UI handle into the
/// shared `octarium-ui-runtime` containers.
pub fn install<O, H>(
    env: &RuntimeEnv,
    handles: &mut FeatureHandles,
    registry: &mut FeatureRegistry,
    host: H,
) where
    O: FilesWorkspaceOwner,
    H: DraftPersistenceHost<O>,
{
    let file_creates = Coordinator::default();
    let file_create_ingress = file_creates.ingress();
    #[cfg(feature = "test-support")]
    let file_create_probe = file_creates.clone();
    let editors = Arc::new(Mutex::new(HashMap::new()));
    let preferences = Arc::new(Mutex::new(None));
    let publication = Arc::new(PublicationSlot::new(env.ui_wake.clone()));
    let latest = Arc::new(Mutex::new(Scoped {
        scope: ScopeStamp::default(),
        value: FilesPublication::default(),
    }));
    let (tx, rx) = mpsc::sync_channel(16);

    let handle = FilesHandle {
        env: env.clone(),
        commands: tx,
        editors: editors.clone(),
        file_create_ingress: file_create_ingress.clone(),
        preferences: preferences.clone(),
        publication: publication.clone(),
        latest: latest.clone(),
        #[cfg(feature = "test-support")]
        file_create_probe,
        #[cfg(feature = "test-support")]
        refresh_attempts: Arc::new(Mutex::new(Vec::new())),
        #[cfg(feature = "test-support")]
        submitted_intents: Arc::new(Mutex::new(Vec::new())),
    };
    let feature = Box::new(FilesFeature {
        env: env.clone(),
        host,
        commands: rx,
        files: FilesRuntime::default(),
        file_creates,
        editors,
        preferences,
        publication,
        latest,
        view: FilesView::default(),
        editor_error: None,
        attached: None,
        pending_control: None,
        pending_editor: None,
        pending_seed: None,
        seed_outcomes: Arc::default(),
        prewarms: HashMap::new(),
    });
    handles.insert(handle);
    handles.register_gate(Box::new(FileCreateGate(file_create_ingress)));
    registry.register(feature);
}

impl<O: FilesWorkspaceOwner, H: DraftPersistenceHost<O>> FilesFeature<O, H> {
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
        let mut latest = self.latest.lock_or_recover();
        if latest.value == next && latest.scope == scope {
            return false;
        }
        let scoped = Scoped {
            scope: scope.clone(),
            value: next.clone(),
        };
        *latest = scoped;
        drop(latest);
        self.publication.publish(scope, next);
        true
    }

    fn attach_editor_with_seed(
        &mut self,
        control: &H::Control,
        scope: FilesScope,
        workspace: Arc<O>,
        store: Option<&ClientStore>,
        seed_result: Result<Option<ClientStateV4>, String>,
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
        ctx: &PollContext<'_>,
    ) -> Result<(AcquiredDirectory, ServiceId), BackendError> {
        if ctx.stopping
            || ctx.current_request.load(Ordering::Acquire) != capture.scope.request
            || ctx.active_request != capture.scope.request
            || !ctx.scope_healthy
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

    fn withdraw_foreground(&mut self, active_request: u64, ctx: &mut PollContext<'_>) {
        ctx.tasks.cancel_owner(SEED_TASK_OWNER);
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
        self.files.withdraw(cache_key, &mut self.view);
        self.attached = None;
        self.pending_control = None;
        self.pending_editor = None;
        self.pending_seed = None;
        self.editor_error = None;
        self.publish_state(active_request);
    }

    fn drain_seed_outcomes(&mut self, ctx: &PollContext<'_>) {
        loop {
            let outcome = self.seed_outcomes.lock_or_recover().pop_front();
            let Some((request, workspace, result)) = outcome else {
                break;
            };
            if ctx.active_request != request
                || ctx.current_request.load(Ordering::Acquire) != request
            {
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

    fn drain_commands(&mut self, ctx: &PollContext<'_>) {
        loop {
            match self.commands.try_recv() {
                Ok(FilesCommand::Intent(intent)) => {
                    let prefs = self.preferences.lock_or_recover().clone();
                    let current_request = ctx.current_request.load(Ordering::Acquire);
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
                        self.revalidate_create_scope(&capture, ctx)
                    });
                }
                #[cfg(feature = "test-support")]
                Ok(FilesCommand::CreateForTest(mut queued)) => {
                    let (capture, parent, name, admission, ticket, _) =
                        queued.0.take().expect("consume queued create once");
                    let result = self.revalidate_create_scope(&capture, ctx).and_then(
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
                #[cfg(feature = "test-support")]
                Ok(FilesCommand::SetAttachedForTest(scope, service, owner)) => {
                    self.attached = Some(Attached {
                        service,
                        owner,
                        store: None,
                    });
                    self.view.scope = Some(scope);
                }
                #[cfg(feature = "test-support")]
                Ok(FilesCommand::InstallBrowserForTest(scope, browser)) => {
                    self.view.scope = Some(scope);
                    self.files.install_browser_for_test(browser);
                }
                #[cfg(feature = "test-support")]
                Ok(FilesCommand::SeedTreeForTest(tree)) => {
                    self.view.tree = Some(tree);
                }
                Ok(FilesCommand::_Phantom(_)) => {}
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        }
    }
}

impl<O: FilesWorkspaceOwner, H: DraftPersistenceHost<O>> FeatureRuntime for FilesFeature<O, H> {
    fn id(&self) -> &'static str {
        "files"
    }

    fn on_primary_connected(&mut self) {
        if let Some(prefs) = self.preferences.lock_or_recover().as_ref() {
            prefs.retry_open();
        }
    }

    fn on_select_started(
        &mut self,
        request: u64,
        workspace: &WorkspaceKey,
        control: &dyn Any,
        ctx: &mut PollContext<'_>,
    ) {
        ctx.tasks.cancel_owner(SEED_TASK_OWNER);
        self.pending_editor = None;
        self.pending_seed = None;
        self.pending_control = None;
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
            ctx.tasks
                .spawn(TaskKey::new(SEED_TASK_OWNER, request), async move {
                    let result = fut.await;
                    outcomes.lock_or_recover().push_back((request, key, result));
                });
        }
    }

    fn on_scope_attached(
        &mut self,
        scope: &ScopeAttachment<'_>,
        _ctx: &mut PollContext<'_>,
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
        self.editor_error = None;
        let retained = WorkspaceRegistration::new(&self.editors, &self.env.request)
            .reattach(&files_scope, || registered_editor_source(owner.clone()))?;
        if let Some(attached) = retained {
            if let Err(error) = attached {
                self.editor_error = Some(format!("Workspace editor unavailable: {error}"));
            }
            self.view.scope = Some(files_scope);
        } else if self
            .pending_control
            .as_ref()
            .is_some_and(|(req, _)| *req == scope.request)
        {
            let control = self.pending_control.as_ref().unwrap().1.clone();
            if self
                .pending_seed
                .as_ref()
                .is_some_and(|(req, ws, _)| *req == scope.request && ws == scope.workspace)
            {
                let (_, _, seed_result) = self.pending_seed.take().unwrap();
                let store = scope.store.cloned();
                self.attach_editor_with_seed(
                    &control,
                    files_scope,
                    owner,
                    store.as_ref(),
                    seed_result,
                );
            } else {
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

    fn on_scope_revealed(&mut self, scope: &ScopeAttachment<'_>, _ctx: &mut PollContext<'_>) {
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

    fn on_scope_detached(
        &mut self,
        _reason: DetachReason,
        ctx: &mut PollContext<'_>,
    ) -> Result<(), String> {
        self.withdraw_foreground(ctx.active_request, ctx);
        Ok(())
    }

    fn on_prewarm_start(&mut self, target: &PrewarmTarget<'_>, ctx: &mut PollContext<'_>) {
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
        let wake = ctx.tasks.waker().clone();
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
                .insert((target.workspace.clone(), target.service.clone()), prewarm);
        }
    }

    fn on_prewarm_poll(
        &mut self,
        workspace: &WorkspaceKey,
        service: &ServiceId,
        _ctx: &mut PollContext<'_>,
    ) -> bool {
        let key = (workspace.clone(), service.clone());
        let Some(prewarm) = self.prewarms.get_mut(&key) else {
            return true;
        };
        self.files.poll_prewarm(prewarm);
        if prewarm.is_settled() {
            self.prewarms.remove(&key);
            true
        } else {
            false
        }
    }

    fn on_prewarm_cancel(&mut self, workspace: &WorkspaceKey, service: &ServiceId) {
        if let Some(mut prewarm) = self.prewarms.remove(&(workspace.clone(), service.clone())) {
            prewarm.cancel();
        }
    }

    fn prepare_workspace_archive(
        &mut self,
        key: &WorkspaceKey,
    ) -> Result<Option<Box<dyn ArchiveCommit>>, String> {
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
        Ok(Some(Box::new(EditorArchiveCommit(guard))))
    }

    fn on_workspace_archived(&mut self, key: &WorkspaceKey, ctx: &mut PollContext<'_>) {
        self.prewarms.retain(|(ws, _), prewarm| {
            if ws == key {
                prewarm.cancel();
                false
            } else {
                true
            }
        });
        if self
            .attached
            .as_ref()
            .is_some_and(|attached| attached.owner.key() == key)
        {
            self.withdraw_foreground(ctx.active_request, ctx);
        } else if self
            .view
            .scope
            .as_ref()
            .is_some_and(|scope| &scope.workspace == key)
        {
            self.view = FilesView::default();
            self.editor_error = None;
            self.publish_state(ctx.active_request);
        }
    }

    fn poll(&mut self, ctx: &mut PollContext<'_>) -> bool {
        if !ctx.stopping {
            self.drain_seed_outcomes(ctx);
            self.drain_commands(ctx);
        }
        let prefs = self.preferences.lock_or_recover().clone();
        let wake = ctx.tasks.waker().clone();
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
        self.publish_state(ctx.active_request)
    }

    fn on_shutdown(&mut self, ctx: &mut PollContext<'_>) {
        ctx.tasks.cancel_owner(SEED_TASK_OWNER);
        self.file_creates.withdraw();
        while self.commands.try_recv().is_ok() {}
        for (_, mut prewarm) in self.prewarms.drain() {
            prewarm.cancel();
        }
        self.withdraw_foreground(ctx.active_request, ctx);
    }
}

fn refused(detail: &str) -> BackendError {
    BackendError::new(ErrorCode::StaleRevision, detail)
}

fn acquired_directory<O: FilesWorkspaceOwner>(owner: Arc<O>) -> AcquiredDirectory {
    AcquiredDirectory::new(owner.register_file_creation(), owner)
}

pub(crate) fn register_directory_lane<O: FilesWorkspaceOwner>(owner: &O) -> DirectoryLane {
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
) -> Vec<SessionKey> {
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
    out: &mut Vec<SessionKey>,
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
                let key = SessionKey {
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
    mut sessions: impl Iterator<Item = &'a SessionKey>,
) -> Option<&'a SessionKey> {
    let layout = &record.layout;
    if record.cleared || !matches!(&layout.panes, PaneTree::Pane { tabs, .. } if tabs.is_empty()) {
        return None;
    }
    sessions
        .find(|key| &key.workspace == workspace && !layout.closed_sessions.contains(&key.session))
}

#[cfg(test)]
mod tests {
    use std::{sync::atomic::AtomicU64, time::Instant};

    use octarium_domain::{settings::file_tree::FileTreePreferenceChange, workspace::WorkspaceId};
    use octarium_protocol::{Epoch, Limits, ServerIdentity};
    use octarium_transport::TransportError;
    use octarium_ui_ipc::{control_lane::ControlLane, outbound::Outbound};
    use octarium_ui_runtime::tasks::TaskRunner;
    use tokio::sync::Notify;

    use super::*;
    use crate::{FilesTreePath, TreeProjectionKey};

    struct DummyTransport;

    impl octarium_transport::Transport for DummyTransport {
        fn send(&mut self, _frame: &[u8]) -> Result<(), TransportError> {
            Ok(())
        }

        fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
            Err(TransportError::Closed)
        }
    }

    fn test_requests() -> Arc<Requests> {
        let lane = Arc::new(ControlLane::new(Box::new(DummyTransport), |_| Vec::new()));
        let outbound = Arc::new(Outbound::new(
            Box::new(DummyTransport),
            Limits::default(),
            lane,
        ));
        Arc::new(Requests::new(
            outbound,
            ServerIdentity {
                backend_id: "files-plugin".to_owned(),
                epoch: Epoch(1),
                hostname: None,
            },
        ))
    }

    struct TestOwner {
        key: WorkspaceKey,
        root: PathBuf,
        service: ServiceId,
        requests: Arc<Requests>,
    }

    impl FilesWorkspaceOwner for TestOwner {
        fn key(&self) -> &WorkspaceKey {
            &self.key
        }

        fn workspace_root(&self) -> &Path {
            &self.root
        }

        fn daemon_service_id(&self) -> Result<ServiceId, String> {
            Ok(self.service.clone())
        }

        fn requests(&self) -> &Arc<Requests> {
            &self.requests
        }

        fn supports_directory_patches(&self) -> bool {
            false
        }

        fn register_file_creation(&self) -> crate::create::FileCreateTarget {
            crate::create::FileCreateTarget::new(
                self.requests.clone(),
                self.key.clone(),
                &octarium_wire::catalog::WireBootstrap {
                    schema: octarium_wire::WIRE_SCHEMA_VERSION,
                    service: octarium_wire::ids::WireServiceId::from(&self.service),
                    capabilities: octarium_wire::catalog::WireCapabilities::catalog(),
                },
            )
        }

        fn cached_session_keys(&self) -> Vec<SessionKey> {
            Vec::new()
        }
    }

    struct TestPreferences {
        prefs: Mutex<Option<FileTreePreferences>>,
        error: Mutex<Option<String>>,
    }

    impl FileTreePreferencesStore for TestPreferences {
        fn file_tree(&self) -> Option<FileTreePreferences> {
            *self.prefs.lock_or_recover()
        }

        fn error(&self) -> Option<String> {
            self.error.lock_or_recover().clone()
        }

        fn save_file_tree(&self, preferences: FileTreePreferences) -> Result<(), String> {
            *self.prefs.lock_or_recover() = Some(preferences);
            Ok(())
        }
    }

    struct NoopDraftHost;

    impl DraftPersistenceHost<TestOwner> for NoopDraftHost {
        type Control = ();

        fn fetch_seed(
            &self,
            _control: Self::Control,
            _client_directory: PathBuf,
            _backend: BackendId,
        ) -> Pin<Box<dyn Future<Output = Result<Option<ClientStateV4>, String>> + Send>> {
            Box::pin(async { Ok(None) })
        }

        fn open_drafts(
            &self,
            _control: &Self::Control,
            _client_directory: &Path,
            _workspace: &Arc<TestOwner>,
            _seed: Option<ClientStateV4>,
            _draft_scope: DraftScope,
        ) -> Result<Arc<dyn FilesClientPersistence>, String> {
            Err("unused in unit test".into())
        }
    }

    #[test]
    fn install_wires_request_gate_scope_lifecycle_and_preferences() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        rt.block_on(async {
            let env = RuntimeEnv {
                request: Arc::new(AtomicU64::new(3)),
                stop: Arc::new(AtomicBool::new(false)),
                worker_notify: Arc::new(Notify::new()),
                ui_wake: Arc::new(Notify::new()),
                client_directory: PathBuf::new(),
            };
            let mut handles = FeatureHandles::default();
            let mut registry = FeatureRegistry::default();
            install::<TestOwner, _>(&env, &mut handles, &mut registry, NoopDraftHost);

            let files = handles
                .get::<FilesHandle<TestOwner>>()
                .expect("FilesHandle registered")
                .clone();
            let requests = test_requests();
            let backend = BackendId::parse("files-plugin").unwrap();
            let service = ServiceId {
                backend: backend.clone(),
                epoch: 1,
            };
            let workspace = WorkspaceKey {
                backend,
                workspace: WorkspaceId::new(),
            };
            let owner = Arc::new(TestOwner {
                key: workspace.clone(),
                root: PathBuf::from("/repo"),
                service: service.clone(),
                requests: requests.clone(),
            });
            let erased_owner: Arc<dyn Any + Send + Sync> = owner;

            let mut tasks = TaskRunner::default();
            let mut ctx = PollContext {
                now: Instant::now(),
                stopping: false,
                active_request: 3,
                current_request: &env.request,
                scope_healthy: true,
                tasks: &mut tasks,
                ui_wake: &env.ui_wake,
            };

            let attachment = ScopeAttachment {
                request: 3,
                incarnation: 1,
                service: &service,
                daemon_service: &service,
                workspace: &workspace,
                root: Path::new("/repo"),
                requests: &requests,
                owner: &erased_owner,
                store: None,
                reconnecting: false,
                restore_hints: &[],
                map_request_error: |error| BackendError::new(ErrorCode::Closed, error.to_string()),
            };
            registry
                .notify_scope_attached(&attachment, &mut ctx)
                .unwrap();

            let attached = files.try_take().expect("attach publishes scope");
            let scope = attached.value.view.scope.clone().expect("files scope");
            assert_eq!(scope.request, 3);
            assert_eq!(scope.workspace, workspace);

            // Install preference store with an error, then resolve it.
            let prefs = Arc::new(TestPreferences {
                prefs: Mutex::new(None),
                error: Mutex::new(Some("pref hydration failed".into())),
            });
            files.install_preferences(prefs.clone());
            assert!(registry.poll_all(&mut ctx));
            let err_pub = files.try_take().expect("pref error published");
            assert_eq!(
                err_pub.value.view.preferences_error.as_deref(),
                Some("pref hydration failed")
            );

            *prefs.error.lock_or_recover() = None;
            *prefs.prefs.lock_or_recover() = Some(FileTreePreferences::default());
            assert!(registry.poll_all(&mut ctx));
            let loaded_pub = files.try_take().expect("pref hydrated published");
            assert!(loaded_pub.value.view.preferences_error.is_none());

            // Request gate advances request and invalidates pending preparations.
            let ticket = files
                .prepare_file_directory(
                    FileCreateCapture {
                        scope: scope.clone(),
                        service: service.clone(),
                    },
                    String::new(),
                )
                .unwrap();
            assert!(ticket.progress().unwrap().is_none());

            // Prewarm start/cancel smoke check without errors.
            let prewarm_target = PrewarmTarget {
                service: &service,
                workspace: &workspace,
                root: Path::new("/repo"),
                requests: &requests,
                owner: &erased_owner,
                store: None,
            };
            registry.notify_prewarm_start(&prewarm_target, &mut ctx);
            registry.notify_prewarm_cancel(&workspace, &service);

            handles.advance_request(&env.request, &env.stop, 4).unwrap();
            assert_eq!(env.request.load(Ordering::Acquire), 4);
            ctx.active_request = 4;
            // Drain the queued prepare create after gate invalidation; should fail closed.
            registry.poll_all(&mut ctx);
            assert_eq!(
                ticket.progress().err().unwrap().code,
                ErrorCode::StaleRevision
            );

            // Stale submit fails at handle boundary.
            let stale_intent = FilesIntent {
                scope: scope.clone(),
                key: TreeProjectionKey::Node(FilesTreePath::Root),
                action: FilesAction::SetPreferences(FileTreePreferenceChange::ToggleHidden),
            };
            assert!(files.submit(stale_intent).is_err());

            registry
                .notify_scope_detached(DetachReason::Navigate, &mut ctx)
                .unwrap();
            assert!(files.snapshot().value.view.scope.is_none());

            registry.notify_shutdown(&mut ctx);
            handles.stop_gates(&env.stop);
            assert!(env.stop.load(Ordering::Acquire));
        });
    }
}
