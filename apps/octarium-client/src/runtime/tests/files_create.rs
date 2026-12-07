//! Real authenticated acquired-lane fixtures; no daemon process or native UI.
use std::sync::{atomic::AtomicUsize, mpsc};

use octarium_api::{
    BackendId, ErrorCode,
    files::operations::{
        FileCreateObservation, FileObjectIdentity, FileOperationAuthority, FileOperationRecord,
        FileOperationStatus,
    },
    snapshots::RegistrySnapshot,
};
use octarium_domain::workspace::{ProjectId, WorkspaceDefinition, WorkspaceId, WorkspaceNaming};
use octarium_protocol::{OperationRequest, Outcome};
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    catalog::{
        OPERATION_BOOTSTRAP, OPERATION_WORKSPACE_ACQUIRE, OPERATION_WORKSPACE_RELEASE,
        WireBootstrap, WireCapabilities, WireRegistrySnapshot, WireRetired, WireWorkspacePoll,
    },
    files::create::{
        FEATURE_FILE_CREATE, OPERATION_FILE_CREATE, WireFileCreateAction, WireFileCreateReply,
        WireFileCreateRequest, WireFileCreateValue,
    },
    ids::{WireBackendId, WireServiceId, WireWorkspaceKey},
    lifecycle::{
        OPERATION_PERMISSION_ACQUIRE, OPERATION_PERMISSION_RELEASE, OPERATION_SUBSCRIBE,
        OPERATION_UNSUBSCRIBE, WirePermissionGrant, WirePermissionReleased, WireSubscribeReply,
        WireSubscribeResult, WireSubscriptionSnapshot, WireUnsubscribed,
    },
    registry::{CLIENT_IMPORT_FORMAT, WireClientImport},
};

use crate::{ipc::fixtures::ScriptedControl, runtime::*};
use octarium_ui_files::{
    browser::{FilesScope, FilesView},
    create::coordinator::{self as create_coordinator, MAX_WAITING},
    runtime::{
        FileCreateCapture as Capture, FileCreateTicket as Ticket, FilesHandle, FilesPublication,
    },
};
use octarium_ui_runtime::scope::{DetachReason, ScopeStamp};

mod coordinator;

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
pub(crate) fn capture() -> Capture {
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
fn registry() -> WireRegistrySnapshot {
    let definition = WorkspaceDefinition {
        id: workspace().workspace,
        project_id: ProjectId::from_persisted_path(std::path::Path::new("/captured-project"))
            .unwrap(),
        checkout: None,
        name: "Captured".into(),
        session_ids: vec![],
    };
    WireRegistrySnapshot::from(&RegistrySnapshot {
        workspaces: vec![definition.clone()],
        workspace_naming: [(definition.id, WorkspaceNaming::legacy_preserved())].into(),
        ..Default::default()
    })
}
pub(crate) fn captured(scope: octarium_wire::files::create::WireFileCreateScope) -> Outcome {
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
pub(crate) fn receipt(intent: octarium_wire::files::create::WireFileOperationIntent) -> Outcome {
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
pub(crate) fn peer(
    releases: Arc<AtomicUsize>,
    operations: impl Fn(&OperationRequest) -> Option<Outcome> + Send + 'static,
) -> ScriptedControl {
    let wire_workspace = WireWorkspaceKey::from(&workspace());
    let workspace_service = WireServiceId::from(&service(41));
    ScriptedControl::with_registry(
        WireClientImport {
            schema: WIRE_SCHEMA_VERSION,
            backend: WireBackendId {
                value: workspace().backend.as_str().into(),
            },
            format: CLIENT_IMPORT_FORMAT.into(),
            bytes: vec![],
        },
        move |request| {
            if let Some(outcome) = operations(request) {
                return Some(outcome);
            }
            Some(match request.name.as_str() {
                OPERATION_BOOTSTRAP => {
                    let mut capabilities = WireCapabilities::catalog();
                    capabilities.features.push(FEATURE_FILE_CREATE.into());
                    completed(WireBootstrap {
                        schema: WIRE_SCHEMA_VERSION,
                        service: WireServiceId::from(&service(7)),
                        capabilities,
                    })
                }
                OPERATION_WORKSPACE_ACQUIRE => completed(WireWorkspacePoll::Ready {
                    ticket: 1,
                    service: workspace_service.clone(),
                    workspace: wire_workspace.clone(),
                }),
                OPERATION_SUBSCRIBE => {
                    let subscription = request.arguments["subscription"].as_u64().unwrap();
                    completed(WireSubscribeReply {
                        subscription,
                        result: WireSubscribeResult::Snapshot {
                            snapshot: Box::new(WireSubscriptionSnapshot {
                                subscription,
                                workspace: wire_workspace.clone(),
                                service: workspace_service.clone(),
                                revision: 1,
                                registry: registry(),
                                terminal_agents: vec![],
                                queue_recoveries: vec![],
                                sessions: vec![],
                            }),
                        },
                    })
                }
                OPERATION_UNSUBSCRIBE => completed(WireUnsubscribed {
                    subscription: request.arguments["subscription"].as_u64().unwrap(),
                    removed: true,
                }),
                OPERATION_PERMISSION_ACQUIRE => completed(WirePermissionGrant {
                    grant: 9,
                    workspace: wire_workspace.clone(),
                }),
                OPERATION_PERMISSION_RELEASE => completed(WirePermissionReleased {
                    grant: request.arguments["grant"].as_u64().unwrap(),
                }),
                OPERATION_WORKSPACE_RELEASE => {
                    releases.fetch_add(1, Ordering::SeqCst);
                    completed(WireRetired {
                        workspace: wire_workspace.clone(),
                    })
                }
                other => panic!("unexpected operation {other}"),
            })
        },
    )
}
fn install_files(
    worker: &mut Worker,
    connection: &mut Connection,
    client_directory: std::path::PathBuf,
) -> FilesHandle<RemoteWorkspace> {
    let ui_wake = worker.latest.lock().unwrap().model_wake.clone();
    worker.ui_wake = ui_wake.clone();
    let env = octarium_ui_runtime::feature::RuntimeEnv {
        request: worker.request.clone(),
        stop: worker.stop.clone(),
        worker_notify: connection.worker_notify.clone(),
        ui_wake,
        client_directory,
    };
    let mut handles = octarium_ui_runtime::feature::FeatureHandles::default();
    worker.with_workspace_runtime(|_, ws| {
        octarium_ui_files::runtime::install::<RemoteWorkspace, _>(
            &env,
            &mut handles,
            ws.features_mut(),
            crate::preferences::ClientDraftPersistenceHost,
        );
        octarium_ui_sessions::runtime::install::<RemoteWorkspace>(
            &env,
            &mut handles,
            ws.features_mut(),
            crate::async_runtime::runtime().clone(),
            None,
        );
    });
    let files = handles
        .get::<FilesHandle<RemoteWorkspace>>()
        .expect("files feature installed")
        .clone();
    connection.features = Arc::new(handles);
    files
}

pub(crate) struct Harness {
    worker: Worker,
    connection: Connection,
    files: FilesHandle<RemoteWorkspace>,
    _directory: tempfile::TempDir,
}
impl Harness {
    pub(crate) fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let mut worker = crate::runtime::tests::session_closing::worker();
        let (panes, inbox) = mpsc::sync_channel(16);
        worker.pane_intents = inbox;
        let mut connection = Connection {
            prewarm_window_ready: Arc::default(),
            worker_notify: Arc::default(),
            actions: worker.actions.clone(),
            latest: worker.latest.clone(),
            request: worker.request.clone(),
            stop: worker.stop.clone(),
            presentation: worker.presentation.clone(),
            locale: worker.locale.clone(),
            panes,
            features: Arc::default(),
            registry_refreshes: Default::default(),
            projects: mpsc::sync_channel(1).0,
            workspace_lanes: worker.workspace_lanes.clone(),
        };
        let files = install_files(&mut worker, &mut connection, directory.path().to_path_buf());
        Self {
            worker,
            connection,
            files,
            _directory: directory,
        }
    }
    pub(crate) fn install(&mut self, peer: &ScriptedControl) -> std::sync::Weak<RemoteWorkspace> {
        self.worker
            .backend
            .install_test_control(peer.control.clone());
        let remote = RemoteWorkspace::acquire_for_test(
            &peer.control,
            workspace(),
            self._directory.path().to_path_buf(),
        )
        .unwrap();
        let observation = Observation::subscribe(remote)
            .unwrap_or_else(|_| panic!("fixture workspace observation should subscribe"));
        let weak = Arc::downgrade(&observation.workspace);
        self.worker.workspace_lanes.remember(&observation.workspace);
        self.worker.model.connected = true;
        self.worker.model.selected = Some(workspace());
        self.worker.model.service = Some(service(41));
        self.files.set_attached_for_test(
            capture().scope,
            service(41),
            observation.workspace.clone(),
        );
        self.worker.observation = Some(observation);
        self.worker.poll_features();
        weak
    }
    pub(crate) fn model(&self) -> Snapshot {
        self.worker.model.clone()
    }
    pub(crate) fn pump(&mut self) {
        self.worker.poll_features();
        self.worker.pane_commands();
    }
    pub(crate) fn seed_tree(&mut self, tree: octarium_ui_files::TreeProjectionItem) {
        self.files.seed_tree_for_test(tree);
        self.worker.poll_features();
    }
    pub(crate) fn detach(self) -> (Connection, MountedHarness) {
        let Self {
            worker,
            connection,
            files,
            _directory,
        } = self;
        (
            connection,
            MountedHarness {
                worker,
                files,
                _directory,
            },
        )
    }
    fn queue(&self) -> Ticket {
        self.files
            .create_file(capture(), "alias".into(), "new.rs".into())
            .unwrap()
    }
}
pub(crate) struct MountedHarness {
    worker: Worker,
    files: FilesHandle<RemoteWorkspace>,
    _directory: tempfile::TempDir,
}
impl MountedHarness {
    pub(crate) fn publish_files_error(&mut self, error: &str) {
        self.files.publish_for_test(
            ScopeStamp {
                request: self.worker.model.request,
                service: self.worker.model.service.clone(),
                workspace: self.worker.model.selected.clone(),
            },
            FilesPublication {
                view: FilesView {
                    error: Some(error.into()),
                    ..Default::default()
                },
                editor_error: None,
            },
        );
    }

    pub(crate) fn pump(&mut self) {
        self.worker.poll_features();
        self.worker.pane_commands();
    }
    /// Observe the production mailbox boundary before the fixture dispatches it.
    pub(crate) fn take_files_intents(&mut self) -> Vec<octarium_ui_files::browser::FilesIntent> {
        self.files.take_submitted_intents()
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
    assert_eq!(harness.connection.select(workspace()).unwrap(), 2);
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
        harness.connection.stop();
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
    let peer = peer(releases, move |request| {
        if request.name.as_str() == OPERATION_FILE_CREATE {
            calls.fetch_add(1, Ordering::SeqCst);
            panic!("stale scope must not capture")
        }
        None
    });
    let mut harness = Harness::new();
    harness.install(&peer);
    for case in 0..4 {
        let mut target = capture();
        match case {
            0 => target.scope.incarnation += 1,
            1 => target.service.epoch = 7,
            2 => target.scope.workspace.workspace = WorkspaceId::parse("other").unwrap(),
            _ => {
                let _ = harness.worker.withdraw_workspace_bindings(
                    octarium_ui_runtime::scope::DetachReason::LinkLost,
                );
            }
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
    let peer = peer(Arc::new(AtomicUsize::new(0)), move |request| {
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
    harness.install(&peer);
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
        let (entered, waiting) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let released = Mutex::new(released);
        let executes = Arc::new(AtomicUsize::new(0));
        let count = executes.clone();
        let peer = peer(Arc::new(AtomicUsize::new(0)), move |request| {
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
        harness.install(&peer);
        let ticket = harness.queue();
        harness.pump();
        waiting.recv_timeout(Duration::from_secs(2)).unwrap();
        match action {
            0 => {
                harness.connection.select(workspace()).unwrap();
            }
            1 => harness.connection.stop(),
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
    let (entered, waiting) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let released = Mutex::new(released);
    let releases = Arc::new(AtomicUsize::new(0));
    let executes = Arc::new(AtomicUsize::new(0));
    let count = executes.clone();
    let peer = peer(releases.clone(), move |request| {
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
    let weak = harness.install(&peer);
    let ticket = harness.queue();
    harness.pump();
    waiting.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(
        !ticket.withdraw(),
        "admission already won; dismissal cannot undo Execute"
    );
    harness.connection.select(workspace()).unwrap();
    let _ = harness
        .worker
        .withdraw_workspace_bindings(DetachReason::Navigate);
    harness.connection.stop();
    // Keep only the private directory and the operation's independent observer.
    // Neither the runtime nor its foreground Connection survives this point.
    let Harness {
        worker,
        connection,
        files,
        _directory,
    } = harness;
    drop((files, connection, worker));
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
