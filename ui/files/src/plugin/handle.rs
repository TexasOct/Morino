//! UI-facing command handle for the Files runtime plugin.

#[cfg(any(test, feature = "test-support"))]
use std::sync::Mutex;
use std::{
    collections::HashMap,
    sync::{Arc, atomic::Ordering, mpsc::SyncSender},
};

#[cfg(any(test, feature = "test-support"))]
use octarium_api::files::operations::FileCreateObservation;
use octarium_api::{BackendError, ErrorCode, ServiceId, WorkspaceKey};
use octarium_domain::files::FileOperationError;
#[cfg(any(test, feature = "test-support"))]
use octarium_sync::PoisonExt;
use octarium_ui_core::runtime::scope::{ScopeStamp, Scoped};
use octarium_ui_core::runtime::worker::RuntimeEnv;

use super::publication::{FilesPublication, Publisher};
#[cfg(any(test, feature = "test-support"))]
use super::runtime::refused;
#[cfg(any(test, feature = "test-support"))]
use crate::browser::{FileBrowser, FilesAction, FilesScope};
#[cfg(any(test, feature = "test-support"))]
use crate::create::coordinator::{self, Admission, Coordinator};
use crate::{
    browser::FilesIntent,
    create::coordinator::{Admissions, QueuedPreparation, RootTicket},
    editor::Editor,
    mutate::{MutationLease, MutationTarget, TreeMutation},
    runtime::{FileCreateCapture, FileTreePreferencesStore, FilesWorkspaceOwner},
};

#[cfg(any(test, feature = "test-support"))]
#[derive(Clone)]
pub struct FileCreateTicket(pub(super) Arc<Mutex<TestCreateState>>, Admission);

#[cfg(any(test, feature = "test-support"))]
pub(super) enum TestCreateState {
    Queued,
    Started(coordinator::Ticket),
    Refused(BackendError),
}

#[cfg(any(test, feature = "test-support"))]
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

#[cfg(any(test, feature = "test-support"))]
pub(super) struct QueuedTestCreate<O: FilesWorkspaceOwner>(
    pub(super)  Option<(
        FileCreateCapture,
        String,
        String,
        Admission,
        FileCreateTicket,
        PhantomOwner<O>,
    )>,
);

#[cfg(any(test, feature = "test-support"))]
pub(super) struct PhantomOwner<O>(std::marker::PhantomData<fn() -> O>);

#[cfg(any(test, feature = "test-support"))]
impl<O> Default for PhantomOwner<O> {
    fn default() -> Self {
        Self(std::marker::PhantomData)
    }
}

#[cfg(any(test, feature = "test-support"))]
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

pub(super) enum FilesCommand<O: FilesWorkspaceOwner> {
    Intent(FilesIntent),
    PrepareCreate(FileCreateCapture, QueuedPreparation),
    StartMutation {
        target: MutationTarget,
        service: ServiceId,
        mutation: TreeMutation,
        refresh: Box<dyn FnOnce(FilesIntent) + Send + 'static>,
        reply: tokio::sync::oneshot::Sender<
            Result<tokio::task::JoinHandle<Result<(), FileOperationError>>, FileOperationError>,
        >,
    },
    #[cfg(any(test, feature = "test-support"))]
    CreateForTest(QueuedTestCreate<O>),
    #[cfg(any(test, feature = "test-support"))]
    SetAttachedForTest(FilesScope, ServiceId, Arc<O>),
    #[cfg(any(test, feature = "test-support"))]
    InstallBrowserForTest(FilesScope, FileBrowser),
    #[cfg(any(test, feature = "test-support"))]
    SeedTreeForTest(crate::TreeProjectionItem),
    #[doc(hidden)]
    _Phantom(std::marker::PhantomData<fn() -> O>),
}

/// UI-facing handle for the Files runtime plugin.
pub struct FilesHandle<O: FilesWorkspaceOwner> {
    pub(super) env: RuntimeEnv,
    pub(super) commands: SyncSender<FilesCommand<O>>,
    pub(super) editors: Arc<std::sync::Mutex<HashMap<WorkspaceKey, Editor>>>,
    pub(super) requests:
        Arc<std::sync::Mutex<HashMap<WorkspaceKey, Arc<octarium_ui_core::ipc::request::Requests>>>>,
    pub(super) file_create_ingress: Admissions,
    pub(super) preferences: Arc<std::sync::Mutex<Option<Arc<dyn FileTreePreferencesStore>>>>,
    pub(super) publisher: Publisher,
    #[cfg(any(test, feature = "test-support"))]
    pub(super) file_create_probe: Coordinator,
    #[cfg(any(test, feature = "test-support"))]
    pub(super) refresh_attempts: Arc<Mutex<Vec<FilesIntent>>>,
    #[cfg(any(test, feature = "test-support"))]
    pub(super) submitted_intents: Arc<Mutex<Vec<FilesIntent>>>,
}

impl<O: FilesWorkspaceOwner> Clone for FilesHandle<O> {
    fn clone(&self) -> Self {
        Self {
            env: self.env.clone(),
            commands: self.commands.clone(),
            editors: self.editors.clone(),
            requests: self.requests.clone(),
            file_create_ingress: self.file_create_ingress.clone(),
            preferences: self.preferences.clone(),
            publisher: self.publisher.clone(),
            #[cfg(any(test, feature = "test-support"))]
            file_create_probe: self.file_create_probe.clone(),
            #[cfg(any(test, feature = "test-support"))]
            refresh_attempts: self.refresh_attempts.clone(),
            #[cfg(any(test, feature = "test-support"))]
            submitted_intents: self.submitted_intents.clone(),
        }
    }
}

/// The publication side of a Files handle.
///
/// A window plugin only needs the publications, never the owner type the handle
/// is generic over, so the runtime registers this alongside the handle.
#[derive(Clone)]
pub struct FilesPublications {
    publisher: Publisher,
    editors: Arc<std::sync::Mutex<HashMap<WorkspaceKey, Editor>>>,
}

impl FilesPublications {
    pub fn try_take(&self) -> Option<Scoped<FilesPublication>> {
        self.publisher.try_take()
    }

    pub fn try_take_for_scope(&self, scope: &ScopeStamp) -> Option<Scoped<FilesPublication>> {
        self.publisher.try_take_for_scope(scope)
    }

    pub fn snapshot(&self) -> Scoped<FilesPublication> {
        self.publisher.snapshot()
    }

    pub fn snapshot_for_scope(&self, scope: &ScopeStamp) -> Option<Scoped<FilesPublication>> {
        self.publisher.snapshot_for_scope(scope)
    }

    /// One workspace's editor, when the registry is not held elsewhere.
    pub fn editor(&self, workspace: &WorkspaceKey) -> Option<Editor> {
        self.editors.try_lock().ok()?.get(workspace).cloned()
    }
}

impl<O: FilesWorkspaceOwner> FilesHandle<O> {
    /// The owner-free view a window plugin reads.
    pub fn publications(&self) -> FilesPublications {
        FilesPublications {
            publisher: self.publisher.clone(),
            editors: self.editors.clone(),
        }
    }

    pub fn try_take(&self) -> Option<Scoped<FilesPublication>> {
        self.publisher.try_take()
    }

    pub fn try_take_for_scope(&self, scope: &ScopeStamp) -> Option<Scoped<FilesPublication>> {
        self.publisher.try_take_for_scope(scope)
    }

    pub fn snapshot(&self) -> Scoped<FilesPublication> {
        self.publisher.snapshot()
    }

    pub fn snapshot_for_scope(&self, scope: &ScopeStamp) -> Option<Scoped<FilesPublication>> {
        self.publisher.snapshot_for_scope(scope)
    }

    pub fn install_preferences(&self, preferences: Arc<dyn FileTreePreferencesStore>) {
        *octarium_sync::PoisonExt::lock_or_recover(&*self.preferences) = Some(preferences);
        self.env.wake_worker();
    }

    pub fn submit(&self, intent: FilesIntent) -> Result<(), String> {
        #[cfg(any(test, feature = "test-support"))]
        if matches!(intent.action, FilesAction::Refresh) {
            self.refresh_attempts.lock_or_recover().push(intent.clone());
        }
        if self.env.stop.load(Ordering::Acquire)
            || self.env.request.load(Ordering::Acquire) != intent.scope.request
        {
            return Err("Files observation changed".into());
        }
        #[cfg(any(test, feature = "test-support"))]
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

    pub fn image_requests(
        &self,
        workspace: &WorkspaceKey,
    ) -> Option<Arc<octarium_ui_core::ipc::request::Requests>> {
        self.requests.try_lock().ok()?.get(workspace).cloned()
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
        #[cfg(any(test, feature = "test-support"))]
        let submitted = self.submitted_intents.clone();
        #[cfg(any(test, feature = "test-support"))]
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
                #[cfg(any(test, feature = "test-support"))]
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

    pub fn mutate(
        &self,
        target: MutationTarget,
        service: ServiceId,
        mutation: TreeMutation,
    ) -> Result<tokio::task::JoinHandle<Result<(), FileOperationError>>, FileOperationError> {
        if self.env.stop.load(Ordering::Acquire)
            || self.env.request.load(Ordering::Acquire) != target.scope.request
        {
            return Err(FileOperationError::Denied);
        }
        let commands = self.commands.clone();
        let notify = self.env.worker_notify.clone();
        #[cfg(any(test, feature = "test-support"))]
        let submitted = self.submitted_intents.clone();
        #[cfg(any(test, feature = "test-support"))]
        let refresh_attempts = self.refresh_attempts.clone();
        let refresh = move |refresh: FilesIntent| {
            #[cfg(any(test, feature = "test-support"))]
            {
                if matches!(refresh.action, FilesAction::Refresh) {
                    refresh_attempts.lock_or_recover().push(refresh.clone());
                }
                submitted.lock_or_recover().push(refresh.clone());
            }
            if commands.try_send(FilesCommand::Intent(refresh)).is_ok() {
                notify.notify_one();
            }
        };
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        self.commands
            .try_send(FilesCommand::StartMutation {
                target,
                service,
                mutation,
                refresh: Box::new(refresh),
                reply: reply_tx,
            })
            .map_err(|_| FileOperationError::WriteFailed("Files worker unavailable".into()))?;
        self.env.wake_worker();
        Ok(octarium_ui_core::ipc::async_runtime::spawn(async move {
            let inner = reply_rx
                .await
                .map_err(|_| FileOperationError::WriteFailed("Files worker stopped".into()))??;
            inner
                .await
                .unwrap_or_else(|e| Err(FileOperationError::WriteFailed(e.to_string())))
        }))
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

    #[cfg(any(test, feature = "test-support"))]
    pub fn prepare_file_root(
        &self,
        capture: FileCreateCapture,
    ) -> Result<RootTicket, BackendError> {
        self.prepare_file_directory(capture, String::new())
    }

    #[cfg(any(test, feature = "test-support"))]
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

    #[cfg(any(test, feature = "test-support"))]
    pub fn probe_file_create_reply(
        &self,
        probe: impl FnOnce(&FileCreateObservation) + Send + 'static,
    ) {
        self.file_create_probe.probe_execute_reply(Box::new(probe));
    }

    /// Invalidate waiting file-create admissions; navigation and stop call this.
    pub fn withdraw_file_create(&self) {
        self.file_create_ingress.withdraw();
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn file_create_ingress(&self) -> &Admissions {
        &self.file_create_ingress
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn take_refresh_attempts(&self) -> Vec<FilesIntent> {
        std::mem::take(&mut *self.refresh_attempts.lock_or_recover())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn take_submitted_intents(&self) -> Vec<FilesIntent> {
        std::mem::take(&mut *self.submitted_intents.lock_or_recover())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn publish_for_test(&self, scope: ScopeStamp, publication: FilesPublication) {
        self.publisher.publish_for_test(scope, publication);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_attached_for_test(&self, scope: FilesScope, service: ServiceId, owner: Arc<O>) {
        let _ = self
            .commands
            .try_send(FilesCommand::SetAttachedForTest(scope, service, owner));
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn install_browser_for_test(&self, scope: FilesScope, browser: FileBrowser) {
        let _ = self
            .commands
            .try_send(FilesCommand::InstallBrowserForTest(scope, browser));
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn insert_editor_for_test(&self, workspace: WorkspaceKey, editor: Editor) {
        octarium_sync::PoisonExt::lock_or_recover(&*self.editors).insert(workspace, editor);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn seed_tree_for_test(&self, tree: crate::TreeProjectionItem) {
        let _ = self.commands.try_send(FilesCommand::SeedTreeForTest(tree));
    }
}
