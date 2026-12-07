use std::{
    any::Any,
    collections::HashMap,
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Instant,
};

use nsh_core::element::reactive::{Owner, Runtime, create_root};
use octarium_api::{
    BackendError, BackendId, DraftAdapterError, DraftScope, ErrorCode, ServiceId, SessionKey,
    WorkspaceKey,
    files::{FileDraft, FilesClientPersistence},
    identity::FileKey,
};
use octarium_domain::{
    settings::file_tree::{FileTreePreferenceChange, FileTreePreferences},
    workspace::WorkspaceId,
};
use octarium_protocol::{Epoch, Limits, ServerIdentity};
use octarium_sync::PoisonExt;
use octarium_transport::TransportError;
use octarium_ui_ipc::{control_lane::ControlLane, outbound::Outbound, request::Requests};
use octarium_ui_plugin::api::{
    runtime::{PollContext, RuntimeEnv},
    scope::{DetachReason, PrewarmTarget, ScopeAttachment},
    window::WindowFeature,
};
use octarium_ui_plugin::host::runtime::{FeatureHandles, FeatureRegistry};
use octarium_ui_runtime::tasks::TaskRunner;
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

#[test]
fn archive_prepare_commit_and_archived_clears_foreground_and_fences_editor() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_time()
        .build()
        .unwrap();
    rt.block_on(async {
        let env = RuntimeEnv {
            request: Arc::new(AtomicU64::new(7)),
            stop: Arc::new(AtomicBool::new(false)),
            worker_notify: Arc::new(Notify::new()),
            ui_wake: Arc::new(Notify::new()),
            client_directory: PathBuf::new(),
        };
        let mut handles = FeatureHandles::default();
        let mut registry = FeatureRegistry::default();
        install::<TestOwner, _>(&env, &mut handles, &mut registry, ArchiveDraftHost);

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
            active_request: 7,
            current_request: &env.request,
            scope_healthy: true,
            tasks: &mut tasks,
            ui_wake: &env.ui_wake,
        };

        let control = ();
        registry.notify_select_started(7, &workspace, &control, &mut ctx);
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
            restore_hints: &[],
            map_request_error: |error| BackendError::new(ErrorCode::Closed, error.to_string()),
        };
        registry
            .notify_scope_attached(&attachment, &mut ctx)
            .unwrap();
        tokio::task::yield_now().await;
        registry.poll_all(&mut ctx);
        assert!(files.editor(&workspace).is_some());

        registry.notify_scope_revealed(&attachment, &mut ctx);
        assert!(files.snapshot().value.view.scope.is_some());

        let commits = registry.prepare_workspace_archive(&workspace).unwrap();
        assert_eq!(commits.len(), 1);
        for commit in commits {
            commit.commit();
        }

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

        registry.notify_workspace_archived(&workspace, &mut ctx);
        assert!(files.snapshot().value.view.scope.is_none());

        registry.notify_shutdown(&mut ctx);
    });
}

#[test]
fn files_window_state_reports_navigation_blocks() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, ()) = create_root(|| {
        let state = FilesWindowState::new(Owner::current());
        assert_eq!(state.id(), "files");
        assert!(!state.blocks_navigation());
        state.composing.set(true);
        assert!(state.blocks_navigation());
        state.composing.set(false);
        state.activating.set(true);
        assert!(state.blocks_navigation());
        state.activating.set(false);
        assert!(!state.blocks_navigation());
    });
    owner.dispose();
}
