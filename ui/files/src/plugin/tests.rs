use std::{
    any::Any,
    cell::RefCell,
    collections::HashMap,
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    task::Waker,
};

use nsh_core::element::reactive::{Owner, Runtime, create_root};
use octarium_api::{
    BackendError, BackendId, DraftScope, ErrorCode, ServiceId, SessionKey, WorkspaceKey,
    files::FilesClientPersistence, identity::FileKey,
};
use octarium_domain::files::{DraftAdapterError, FileDraft};
use octarium_domain::{
    settings::file_tree::{FileTreePreferenceChange, FileTreePreferences},
    workspace::WorkspaceId,
};
use octarium_protocol::{Epoch, Limits, ServerIdentity};
use octarium_sync::PoisonExt;
use octarium_transport::TransportError;
use octarium_ui_ipc::{control_lane::ControlLane, outbound::Outbound, request::Requests};
use octarium_ui_runtime::{
    scope::{PrewarmTarget, ScopeAttachment},
    tasks::FeatureTasks,
    worker::{RuntimeEnv, WorkerEvent, WorkerHost, WorkerPlugin},
};
use tokio::sync::Notify;

use super::*;
use crate::{
    FilesTreePath, TreeProjectionKey,
    browser::{FilesAction, FilesIntent},
    runtime::{
        DraftPersistenceHost, FileCreateCapture, FileTreePreferencesStore, FilesWorkspaceOwner,
    },
    window::FilesWindowState,
};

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
    type Seed = ();

    fn fetch_seed(
        &self,
        _control: Self::Control,
        _client_directory: PathBuf,
        _backend: BackendId,
    ) -> Pin<Box<dyn Future<Output = Result<Option<Self::Seed>, String>> + Send>> {
        Box::pin(async { Ok(None) })
    }

    fn open_drafts(
        &self,
        _control: &Self::Control,
        _client_directory: &Path,
        _workspace: &Arc<TestOwner>,
        _seed: Option<Self::Seed>,
        _draft_scope: DraftScope,
    ) -> Result<Arc<dyn FilesClientPersistence>, String> {
        Err("unused in unit test".into())
    }
}

#[derive(Default)]
struct MemoryDrafts(Mutex<HashMap<FileKey, FileDraft>>);

impl FilesClientPersistence for MemoryDrafts {
    fn load_workspace(
        &self,
        _workspace: &WorkspaceKey,
    ) -> Result<(Vec<FileDraft>, Vec<String>), DraftAdapterError> {
        Ok((Vec::new(), Vec::new()))
    }

    fn load_file(&self, key: &FileKey) -> Result<Option<FileDraft>, DraftAdapterError> {
        Ok(self.0.lock_or_recover().get(key).cloned())
    }

    fn store_file(&self, key: &FileKey, draft: FileDraft) -> Result<u64, DraftAdapterError> {
        let revision = draft.revision;
        self.0.lock_or_recover().insert(key.clone(), draft);
        Ok(revision)
    }

    fn remove_file(&self, key: &FileKey, through: u64) -> Result<(), DraftAdapterError> {
        let mut rows = self.0.lock_or_recover();
        if rows.get(key).is_some_and(|draft| draft.revision <= through) {
            rows.remove(key);
        }
        Ok(())
    }
}

struct ArchiveDraftHost;

impl DraftPersistenceHost<TestOwner> for ArchiveDraftHost {
    type Control = ();
    type Seed = ();

    fn fetch_seed(
        &self,
        _control: Self::Control,
        _client_directory: PathBuf,
        _backend: BackendId,
    ) -> Pin<Box<dyn Future<Output = Result<Option<Self::Seed>, String>> + Send>> {
        Box::pin(async { Ok(None) })
    }

    fn open_drafts(
        &self,
        _control: &Self::Control,
        _client_directory: &Path,
        _workspace: &Arc<TestOwner>,
        _seed: Option<Self::Seed>,
        _draft_scope: DraftScope,
    ) -> Result<Arc<dyn FilesClientPersistence>, String> {
        Ok(Arc::new(MemoryDrafts::default()))
    }
}

#[derive(Default)]
struct TestTasks;

impl FeatureTasks for TestTasks {
    fn spawn_boxed(
        &mut self,
        _: octarium_ui_runtime::tasks::TaskKey,
        future: Pin<Box<dyn Future<Output = ()> + Send + 'static>>,
    ) {
        tokio::spawn(future);
    }

    fn cancel_owner(&mut self, _: &'static str) {}

    fn waker(&self) -> &Waker {
        Waker::noop()
    }
}

#[derive(Default)]
struct TestHost {
    request: u64,
    stopping: bool,
    tasks: TestTasks,
    wakes: Rc<RefCell<u32>>,
}

impl WorkerHost for TestHost {
    fn request(&self) -> u64 {
        self.request
    }

    fn stopping(&self) -> bool {
        self.stopping
    }

    fn tasks(&mut self) -> &mut dyn FeatureTasks {
        &mut self.tasks
    }

    fn wake_ui(&self) {
        *self.wakes.borrow_mut() += 1;
    }

    fn advance(
        &mut self,
        next: u64,
        commit: &mut dyn FnMut() -> Result<(), String>,
    ) -> Result<(), String> {
        if self.stopping {
            return Err("stopping".to_owned());
        }
        commit()?;
        self.request = next;
        Ok(())
    }
}

fn env(request: u64) -> RuntimeEnv {
    RuntimeEnv {
        request: Arc::new(AtomicU64::new(request)),
        stop: Arc::new(AtomicBool::new(false)),
        worker_notify: Arc::new(Notify::new()),
        ui_wake: Arc::new(Notify::new()),
        client_directory: PathBuf::new(),
    }
}

fn workspace_owner(
    workspace: &WorkspaceKey,
    service: &ServiceId,
    requests: &Arc<Requests>,
) -> Arc<TestOwner> {
    Arc::new(TestOwner {
        key: workspace.clone(),
        root: PathBuf::from("/repo"),
        service: service.clone(),
        requests: requests.clone(),
    })
}

#[test]
fn the_worker_attaches_a_scope_publishes_preferences_and_reacts_to_lifecycle() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    rt.block_on(async {
        let env = env(3);
        let (files, mut feature) = build::<TestOwner, _>(&env, NoopDraftHost);
        let mut host = TestHost {
            request: 3,
            ..TestHost::default()
        };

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
        let owner = workspace_owner(&workspace, &service, &requests);
        let erased_owner: Arc<dyn Any + Send + Sync> = owner;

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
            hints: &(),
            map_request_error: |error| BackendError::new(ErrorCode::Closed, error.to_string()),
        };
        feature.event(WorkerEvent::ScopeAttached { scope: &attachment }, &mut host);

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
        assert!(feature.poll(&mut host));
        let err_pub = files.try_take().expect("pref error published");
        assert_eq!(
            err_pub.value.view.preferences_error.as_deref(),
            Some("pref hydration failed")
        );

        *prefs.error.lock_or_recover() = None;
        *prefs.prefs.lock_or_recover() = Some(FileTreePreferences::default());
        assert!(feature.poll(&mut host));
        let loaded_pub = files.try_take().expect("pref hydrated published");
        assert!(loaded_pub.value.view.preferences_error.is_none());

        // A queued create is admitted for the captured scope.
        let _ticket = files
            .prepare_file_directory(
                FileCreateCapture {
                    scope: scope.clone(),
                    service: service.clone(),
                },
                String::new(),
            )
            .unwrap();

        // Prewarm start/cancel smoke check without errors.
        let prewarm_target = PrewarmTarget {
            service: &service,
            workspace: &workspace,
            root: Path::new("/repo"),
            requests: &requests,
            owner: &erased_owner,
            store: None,
        };
        feature.event(
            WorkerEvent::PrewarmStart {
                target: &prewarm_target,
            },
            &mut host,
        );
        feature.event(
            WorkerEvent::PrewarmCancel {
                workspace: &workspace,
                service: &service,
            },
            &mut host,
        );

        // The request moves on; a submit for the old scope fails closed.
        env.request.store(4, Ordering::Release);
        host.request = 4;
        feature.poll(&mut host);
        let stale_intent = FilesIntent {
            scope: scope.clone(),
            key: TreeProjectionKey::Node(FilesTreePath::Root),
            action: FilesAction::SetPreferences(FileTreePreferenceChange::ToggleHidden),
        };
        assert!(files.submit(stale_intent).is_err());

        feature.event(
            WorkerEvent::ScopeDetached {
                scope: &attachment,
                reason: octarium_ui_runtime::worker::DetachReason::Unselected,
            },
            &mut host,
        );
        assert!(files.snapshot().value.view.scope.is_none());

        feature.event(WorkerEvent::Shutdown, &mut host);
    });
}

#[test]
fn archive_prepare_commit_and_archived_clears_foreground_and_fences_editor() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_time()
        .build()
        .unwrap();
    rt.block_on(async {
        let env = env(7);
        let (files, mut feature) = build::<TestOwner, _>(&env, ArchiveDraftHost);
        let mut host = TestHost {
            request: 7,
            ..TestHost::default()
        };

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
        let owner = workspace_owner(&workspace, &service, &requests);
        let erased_owner: Arc<dyn Any + Send + Sync> = owner;

        let attachment = ScopeAttachment {
            request: 7,
            incarnation: 1,
            service: &service,
            daemon_service: &service,
            workspace: &workspace,
            root: Path::new("/repo"),
            requests: &requests,
            owner: &erased_owner,
            store: None,
            reconnecting: false,
            hints: &(),
            map_request_error: |error| BackendError::new(ErrorCode::Closed, error.to_string()),
        };
        feature.event(
            WorkerEvent::SelectStarted {
                request: 7,
                workspace: &workspace,
            },
            &mut host,
        );
        feature.event(WorkerEvent::ScopeAttached { scope: &attachment }, &mut host);
        for _ in 0..100 {
            if files.editor(&workspace).is_some() {
                break;
            }
            tokio::task::yield_now().await;
            feature.poll(&mut host);
        }
        assert!(files.editor(&workspace).is_some());

        feature.event(WorkerEvent::ScopeRevealed { scope: &attachment }, &mut host);
        assert!(files.snapshot().value.view.scope.is_some());

        let commit = feature
            .prepare_archive(&workspace, &mut host)
            .unwrap()
            .expect("one archive plan");
        commit();

        // Committed archive fence blocks fresh editor open commands.
        let editor = files.editor(&workspace).unwrap();
        assert!(
            editor
                .open(
                    files.snapshot().value.view.scope.unwrap(),
                    octarium_domain::workspace::WorkspaceFileId::new("README.md").unwrap(),
                )
                .is_err()
        );

        feature.event(WorkerEvent::Archived { key: &workspace }, &mut host);
        assert!(files.snapshot().value.view.scope.is_none());

        feature.event(WorkerEvent::Shutdown, &mut host);
    });
}

#[test]
fn files_window_state_defaults_to_unblocked() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, ()) = create_root(|| {
        let state = FilesWindowState::new(Owner::current());
        assert!(!state.composing.get());
        assert!(!state.activating.get());
    });
    owner.dispose();
}
