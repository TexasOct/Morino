//! Plugin file-create lifecycle tests; no daemon process or client runtime.
use std::{
    any::Any,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use octarium_api::{
    BackendError, BackendId, DraftScope, ErrorCode, ServiceId, SessionKey, WorkspaceKey,
    files::{
        FilesClientPersistence,
        operations::{
            FileCreateObservation, FileObjectIdentity, FileOperationAuthority, FileOperationRecord,
            FileOperationStatus,
        },
    },
};
use octarium_domain::workspace::WorkspaceId;
use octarium_protocol::{OperationRequest, Outcome};
use octarium_ui_core::ipc::request::Requests;
use octarium_ui_core::runtime::{
    scope::ScopeAttachment,
    worker::{DetachReason, RuntimeEnv, WorkerEvent, WorkerPlugin},
};
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    files::create::{
        OPERATION_FILE_CREATE, WireFileCreateAction, WireFileCreateReply, WireFileCreateRequest,
        WireFileCreateScope, WireFileCreateValue,
    },
};
use tokio::sync::Notify;

use super::TestHost;
use crate::{
    browser::FilesScope,
    create::{
        coordinator::{self as create_coordinator, MAX_WAITING},
        test_requests::{ScriptedRequests, bootstrap_for},
    },
    plugin::{FilesFeature, FilesHandle, build},
    runtime::{
        DraftPersistenceHost, FileCreateCapture as Capture, FileCreateTicket as Ticket,
        FilesWorkspaceOwner, SeedFuture,
    },
};

struct CreateDraftHost;

impl DraftPersistenceHost<CreateOwner> for CreateDraftHost {
    type Control = ();
    type Seed = ();

    fn fetch_seed(
        &self,
        _control: Self::Control,
        _client_directory: PathBuf,
        _backend: BackendId,
    ) -> SeedFuture<Self::Seed> {
        Box::pin(async { Ok(None) })
    }

    fn open_drafts(
        &self,
        _control: &Self::Control,
        _client_directory: &Path,
        _workspace: &Arc<CreateOwner>,
        _seed: Option<Self::Seed>,
        _draft_scope: DraftScope,
    ) -> Result<Arc<dyn FilesClientPersistence>, String> {
        Err("unused in file-create lifecycle test".into())
    }
}

mod preparation;

fn workspace() -> WorkspaceKey {
    WorkspaceKey {
        backend: BackendId::parse("settings-import").unwrap(),
        workspace: WorkspaceId::parse("captured").unwrap(),
    }
}

fn service(epoch: u128) -> ServiceId {
    ServiceId {
        backend: workspace().backend,
        epoch,
    }
}

fn capture() -> Capture {
    Capture {
        scope: FilesScope {
            workspace: workspace(),
            request: 1,
            incarnation: 2,
        },
        service: service(41),
    }
}

fn completed(value: impl serde::Serialize) -> Outcome {
    Outcome::Completed {
        body: serde_json::to_value(value).unwrap(),
    }
}

fn captured(scope: WireFileCreateScope) -> Outcome {
    assert_eq!(
        scope.to_api().unwrap().0,
        service(7),
        "capture uses daemon epoch, not workspace epoch 41"
    );
    completed(WireFileCreateReply {
        schema: WIRE_SCHEMA_VERSION,
        value: WireFileCreateValue::Captured {
            scope,
            grant: 8,
            authority: (&FileOperationAuthority {
                service_epoch: 7,
                root: FileObjectIdentity::Unix {
                    device: 1,
                    inode: 2,
                },
                parent: FileObjectIdentity::Unix {
                    device: 1,
                    inode: 3,
                },
                parent_relative: "canonical".into(),
            })
                .into(),
        },
    })
}

fn receipt(intent: octarium_wire::files::create::WireFileOperationIntent) -> Outcome {
    let record = FileOperationRecord {
        intent: intent.to_api().unwrap(),
        revision: 3,
        status: FileOperationStatus::Completed {
            entry: FileObjectIdentity::Unix {
                device: 1,
                inode: 4,
            },
        },
    };
    completed(WireFileCreateReply {
        schema: WIRE_SCHEMA_VERSION,
        value: WireFileCreateValue::Original {
            key: (&record.intent.key).into(),
            record: Some((&record).into()),
        },
    })
}

fn peer(
    operations: impl Fn(&OperationRequest) -> Option<Outcome> + Send + 'static,
) -> ScriptedRequests {
    ScriptedRequests::new(workspace().backend, operations)
}

struct LeaseReleaseCounter(Arc<AtomicUsize>);

impl Drop for LeaseReleaseCounter {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

struct CreateOwner {
    key: WorkspaceKey,
    root: PathBuf,
    daemon_service: ServiceId,
    requests: Arc<Requests>,
    _release: LeaseReleaseCounter,
}

impl FilesWorkspaceOwner for CreateOwner {
    fn key(&self) -> &WorkspaceKey {
        &self.key
    }

    fn workspace_root(&self) -> &Path {
        &self.root
    }

    fn daemon_service_id(&self) -> Result<ServiceId, String> {
        Ok(self.daemon_service.clone())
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
            &bootstrap_for(&self.daemon_service),
        )
    }

    fn cached_session_keys(&self) -> Vec<SessionKey> {
        Vec::new()
    }
}

struct Harness {
    env: RuntimeEnv,
    host: TestHost,
    feature: FilesFeature<CreateOwner, CreateDraftHost>,
    files: FilesHandle<CreateOwner>,
    owner: Option<Arc<CreateOwner>>,
    directory: tempfile::TempDir,
    _runtime: tokio::runtime::Runtime,
}

impl Harness {
    fn new() -> Self {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let env = RuntimeEnv {
            request: Arc::new(AtomicU64::new(1)),
            stop: Arc::new(AtomicBool::new(false)),
            worker_notify: Arc::new(Notify::new()),
            ui_wake: Arc::new(Notify::new()),
            client_directory: directory.path().to_path_buf(),
        };
        let _guard = runtime.enter();
        let (files, feature) = build::<CreateOwner, _>(&env, CreateDraftHost);
        let host = TestHost {
            request: 1,
            ..TestHost::default()
        };
        Self {
            env,
            host,
            feature,
            files,
            owner: None,
            directory,
            _runtime: runtime,
        }
    }

    fn install_with(
        &mut self,
        peer: &ScriptedRequests,
        scope: FilesScope,
        releases: Arc<AtomicUsize>,
    ) -> std::sync::Weak<CreateOwner> {
        let owner = Arc::new(CreateOwner {
            key: scope.workspace.clone(),
            root: self.directory.path().to_path_buf(),
            daemon_service: peer.service.clone(),
            requests: peer.requests.clone(),
            _release: LeaseReleaseCounter(releases),
        });
        let weak = Arc::downgrade(&owner);
        self.owner = Some(owner.clone());
        self.feature.event(WorkerEvent::Connected, &mut self.host);
        self.files.set_attached_for_test(scope, service(41), owner);
        self.pump();
        weak
    }

    fn install(
        &mut self,
        peer: &ScriptedRequests,
        releases: Arc<AtomicUsize>,
    ) -> std::sync::Weak<CreateOwner> {
        self.install_with(peer, capture().scope, releases)
    }

    fn select(&mut self) -> u64 {
        let next = self.env.request.fetch_add(1, Ordering::AcqRel) + 1;
        self.host.request = next;
        self.files.withdraw_file_create();
        next
    }

    fn stop(&mut self) {
        self.files.withdraw_file_create();
        self.env.stop.store(true, Ordering::Release);
        self.host.stopping = true;
    }

    fn withdraw(&mut self, reason: DetachReason) {
        let Some(owner) = self.owner.take() else {
            return;
        };
        let erased: Arc<dyn Any + Send + Sync> = owner.clone();
        let scope = ScopeAttachment {
            request: self.host.request,
            incarnation: 2,
            service: &service(41),
            daemon_service: &owner.daemon_service,
            workspace: &owner.key,
            root: &owner.root,
            requests: &owner.requests,
            owner: &erased,
            store: None,
            reconnecting: false,
            hints: &(),
            map_request_error: |e| BackendError::new(ErrorCode::Closed, e.to_string()),
        };
        self.feature.event(
            WorkerEvent::ScopeDetached {
                scope: &scope,
                reason,
            },
            &mut self.host,
        );
    }

    fn pump(&mut self) {
        let _guard = self._runtime.enter();
        self.feature.poll(&mut self.host);
    }

    fn queue(&self) -> Ticket {
        self.files
            .create_file(capture(), "alias".into(), "new.rs".into())
            .unwrap()
    }
}

fn finish(ticket: &Ticket) -> create_coordinator::Progress {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(progress) = ticket.progress().unwrap()
            && progress.finished
        {
            return progress;
        }
        assert!(
            Instant::now() < deadline,
            "runtime file-create ticket did not settle"
        );
        thread::yield_now();
    }
}

#[test]
fn queued_navigation_stop_receiver_drop_and_capacity_are_explicit_without_io() {
    let mut harness = Harness::new();
    let ticket = harness.queue();
    assert!(ticket.progress().unwrap().is_none());
    let old = harness
        .files
        .file_create_ingress()
        .with_waiting(|waiting| waiting[0].clone());
    assert_eq!(harness.select(), 2);
    assert!(
        !old.is_waiting(),
        "navigation withdraws before worker processes the action"
    );
    harness.pump();
    assert_eq!(
        ticket.progress().unwrap_err().code,
        ErrorCode::StaleRevision
    );
    assert!(
        harness
            .files
            .create_file(capture(), "".into(), "new.rs".into())
            .is_err()
    );

    let mut harness = Harness::new();
    let withdrawn = harness.queue();
    let retained = harness.queue();
    let other = harness
        .files
        .file_create_ingress()
        .with_waiting(|waiting| waiting[1].clone());
    assert!(withdrawn.withdraw());
    assert!(
        other.is_waiting(),
        "form dismissal must not revoke a sibling"
    );
    assert!(
        withdrawn.progress().unwrap().is_none(),
        "withdrawal is not a fabricated receipt"
    );
    harness.pump();
    assert_eq!(
        withdrawn.progress().unwrap_err().code,
        ErrorCode::StaleRevision
    );
    assert_eq!(
        retained.progress().unwrap_err().code,
        ErrorCode::StaleRevision
    );

    let harness = Harness::new();
    let tickets: Vec<_> = (0..MAX_WAITING).map(|_| harness.queue()).collect();
    assert_eq!(
        harness
            .files
            .create_file(capture(), "".into(), "new.rs".into())
            .err()
            .unwrap()
            .code,
        ErrorCode::Busy
    );
    // Hold registration bookkeeping across stop: stop remains nonblocking, and
    // the shared fence immediately invalidates even unvisited waiting tokens.
    harness.files.file_create_ingress().with_waiting(|waiting| {
        harness.files.withdraw_file_create();
        harness.env.stop.store(true, Ordering::Release);
        assert!(waiting.iter().all(|admission| !admission.is_waiting()));
    });
    drop(harness);
    for ticket in tickets {
        assert_eq!(
            ticket.progress().unwrap_err().code,
            ErrorCode::StaleRevision
        );
    }
}

#[test]
fn exact_scope_service_and_live_observation_are_required_before_capture() {
    let releases = Arc::new(AtomicUsize::new(0));
    let captures = Arc::new(AtomicUsize::new(0));
    let calls = captures.clone();
    let peer = peer(move |request| {
        if request.name.as_str() == OPERATION_FILE_CREATE {
            calls.fetch_add(1, Ordering::SeqCst);
            panic!("stale scope must not capture")
        }
        None
    });
    let mut harness = Harness::new();
    harness.install(&peer, releases);
    for case in 0..4 {
        let mut target = capture();
        match case {
            0 => target.scope.incarnation += 1,
            1 => target.service.epoch = 7,
            2 => target.scope.workspace.workspace = WorkspaceId::parse("other").unwrap(),
            _ => harness.withdraw(DetachReason::Stopped),
        }
        let ticket = harness
            .files
            .create_file(target, "alias".into(), "new.rs".into())
            .unwrap();
        harness.pump();
        assert_eq!(
            ticket.progress().unwrap_err().code,
            ErrorCode::StaleRevision
        );
    }
    assert_eq!(captures.load(Ordering::SeqCst), 0);
}

#[test]
fn failed_preparations_release_waiting_capacity_without_navigation() {
    let captures = Arc::new(AtomicUsize::new(0));
    let calls = captures.clone();
    let peer = peer(move |request| {
        if request.name.as_str() != OPERATION_FILE_CREATE {
            return None;
        }
        let request: WireFileCreateRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        Some(match request.action {
            WireFileCreateAction::Capture { .. } => {
                calls.fetch_add(1, Ordering::SeqCst);
                completed(serde_json::json!({"schema": WIRE_SCHEMA_VERSION}))
            }
            _ => panic!("failed preparations must never Execute or Inspect"),
        })
    });
    let mut harness = Harness::new();
    harness.install(&peer, Arc::new(AtomicUsize::new(0)));
    for _ in 0..MAX_WAITING + 2 {
        let ticket = harness.queue();
        harness.pump();
        let progress = finish(&ticket);
        assert!(progress.error.is_some());
        assert!(progress.original.is_none());
        assert!(
            harness
                .files
                .file_create_ingress()
                .with_waiting(|waiting| waiting.iter().all(|admission| !admission.is_waiting()))
        );
    }
    assert_eq!(captures.load(Ordering::SeqCst), MAX_WAITING + 2);
}

#[test]
fn navigation_stop_and_form_withdrawal_during_capture_prevent_execute() {
    for action in 0..3 {
        let (entered, waiting) = mpsc_pair();
        let (release, released) = mpsc_pair();
        let released = Mutex::new(released);
        let executes = Arc::new(AtomicUsize::new(0));
        let count = executes.clone();
        let peer = peer(move |request| {
            if request.name.as_str() != OPERATION_FILE_CREATE {
                return None;
            }
            let request: WireFileCreateRequest =
                serde_json::from_value(request.arguments.clone()).unwrap();
            Some(match request.action {
                WireFileCreateAction::Capture { scope, .. } => {
                    entered.send(()).unwrap();
                    released.lock().unwrap().recv().unwrap();
                    captured(scope)
                }
                WireFileCreateAction::Execute { intent, .. } => {
                    count.fetch_add(1, Ordering::SeqCst);
                    receipt(intent)
                }
                _ => panic!("no automatic recovery"),
            })
        });
        let mut harness = Harness::new();
        harness.install(&peer, Arc::new(AtomicUsize::new(0)));
        let ticket = harness.queue();
        harness.pump();
        waiting.recv_timeout(Duration::from_secs(2)).unwrap();
        match action {
            0 => {
                harness.select();
            }
            1 => harness.stop(),
            _ => assert!(ticket.withdraw()),
        }
        release.send(()).unwrap();
        let progress = finish(&ticket);
        assert_eq!(progress.error.unwrap().code, ErrorCode::StaleRevision);
        assert_eq!(executes.load(Ordering::SeqCst), 0);
        assert!(progress.original.is_none());
    }
}

#[test]
fn admitted_create_retains_acquired_owner_and_receipt_across_navigation_stop_and_runtime_drop() {
    let (entered, waiting) = mpsc_pair();
    let (release, released) = mpsc_pair();
    let released = Mutex::new(released);
    let releases = Arc::new(AtomicUsize::new(0));
    let executes = Arc::new(AtomicUsize::new(0));
    let count = executes.clone();
    let peer = peer(move |request| {
        if request.name.as_str() != OPERATION_FILE_CREATE {
            return None;
        }
        let request: WireFileCreateRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        Some(match request.action {
            WireFileCreateAction::Capture { scope, .. } => captured(scope),
            WireFileCreateAction::Execute { intent, .. } => {
                count.fetch_add(1, Ordering::SeqCst);
                entered.send(()).unwrap();
                released.lock().unwrap().recv().unwrap();
                receipt(intent)
            }
            _ => panic!("no replay or automatic inspection"),
        })
    });
    let mut harness = Harness::new();
    let weak = harness.install(&peer, releases.clone());
    let ticket = harness.queue();
    harness.pump();
    waiting.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(
        !ticket.withdraw(),
        "admission already won; dismissal cannot undo Execute"
    );
    harness.select();
    harness.withdraw(DetachReason::Unselected);
    harness.stop();
    drop(harness);
    assert!(weak.upgrade().is_some());
    assert_eq!(releases.load(Ordering::SeqCst), 0);
    release.send(()).unwrap();
    let progress = finish(&ticket);
    assert!(progress.error.is_none(), "{:?}", progress.error);
    assert_eq!(progress.original.unwrap().authority.service_epoch, 7);
    assert!(
        matches!(progress.observation, Some(FileCreateObservation::Record { record }) if matches!(record.status, FileOperationStatus::Completed { .. }))
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while weak.upgrade().is_some() {
        assert!(Instant::now() < deadline);
        thread::yield_now();
    }
    assert_eq!(releases.load(Ordering::SeqCst), 1);
}

fn mpsc_pair<T>() -> (std::sync::mpsc::Sender<T>, std::sync::mpsc::Receiver<T>) {
    std::sync::mpsc::channel()
}
