//! Authenticated IPC and bounded in-memory execution.
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use octarium_api::{
    BackendError, BackendId, ErrorCode, ServiceId, WorkspaceKey,
    files::operations::{
        FileCreateObservation, FileObjectIdentity, FileOperationAuthority, FileOperationId,
        FileOperationIntent, FileOperationRecord, FileOperationStatus,
    },
};
use octarium_domain::workspace::WorkspaceId;
use octarium_protocol::{OperationRequest, Outcome};
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    catalog::{OPERATION_BOOTSTRAP, WireBootstrap, WireCapabilities, WireRegistrySnapshot},
    files::create::{
        FEATURE_FILE_CREATE, OPERATION_FILE_CREATE, WireFileCreateAction, WireFileCreateReply,
        WireFileCreateRequest, WireFileCreateValue,
    },
    ids::{WireBackendId, WireServiceId, WireWorkspaceKey},
    lifecycle::{WireSubscribeReply, WireSubscribeResult, WireSubscriptionSnapshot},
    registry::{CLIENT_IMPORT_FORMAT, WireClientImport},
};

use crate::{RemoteWorkspace, ipc::fixtures::ScriptedControl};
use octarium_ui_files::create::PreparedFileCreate;
use octarium_ui_files::create::coordinator::*;

fn acquired_directory(workspace: Arc<RemoteWorkspace>) -> AcquiredDirectory {
    AcquiredDirectory::new(workspace.register_file_creation(), workspace)
}

mod admission;
mod backends;
mod preparation;

fn backend() -> BackendId {
    BackendId::parse("settings-import").unwrap()
}
fn service() -> ServiceId {
    ServiceId {
        backend: backend(),
        epoch: 7,
    }
}
fn workspace() -> WorkspaceKey {
    WorkspaceKey {
        backend: backend(),
        workspace: WorkspaceId::parse("captured").unwrap(),
    }
}
fn authority() -> FileOperationAuthority {
    FileOperationAuthority {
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
    }
}
fn completed(body: impl serde::Serialize) -> Outcome {
    Outcome::Completed {
        body: serde_json::to_value(body).unwrap(),
    }
}
fn bootstrap() -> WireBootstrap {
    let mut capabilities = WireCapabilities::catalog();
    capabilities.features.push(FEATURE_FILE_CREATE.into());
    WireBootstrap {
        schema: WIRE_SCHEMA_VERSION,
        service: WireServiceId {
            backend: WireBackendId {
                value: backend().as_str().into(),
            },
            epoch: 7,
        },
        capabilities,
    }
}
fn peer(
    operations: impl Fn(&OperationRequest) -> Option<Outcome> + Send + 'static,
) -> ScriptedControl {
    ScriptedControl::with_registry(
        WireClientImport {
            schema: WIRE_SCHEMA_VERSION,
            backend: WireBackendId {
                value: backend().as_str().into(),
            },
            format: CLIENT_IMPORT_FORMAT.into(),
            bytes: vec![],
        },
        move |request| {
            if request.name.as_str() == OPERATION_BOOTSTRAP {
                return Some(completed(bootstrap()));
            }
            operations(request)
        },
    )
}
fn capture_reply(scope: octarium_wire::files::create::WireFileCreateScope) -> Outcome {
    completed(WireFileCreateReply {
        schema: WIRE_SCHEMA_VERSION,
        value: WireFileCreateValue::Captured {
            scope,
            grant: 8,
            authority: (&authority()).into(),
        },
    })
}
fn receipt(intent: FileOperationIntent) -> FileOperationRecord {
    FileOperationRecord {
        intent,
        revision: 3,
        status: FileOperationStatus::Completed {
            entry: FileObjectIdentity::Unix {
                device: 1,
                inode: 4,
            },
        },
    }
}
fn original_reply(record: &FileOperationRecord) -> Outcome {
    completed(WireFileCreateReply {
        schema: WIRE_SCHEMA_VERSION,
        value: WireFileCreateValue::Original {
            key: (&record.intent.key).into(),
            record: Some(record.into()),
        },
    })
}
fn prepared(peer: &ScriptedControl) -> PreparedFileCreate {
    octarium_ui_files::create::FileCreateTarget::new(
        peer.control.client().requests().clone(),
        workspace(),
        &bootstrap(),
    )
    .capture_file_directory(&service(), "alias".into())
    .unwrap()
    .prepare(FileOperationId::generate().unwrap(), "new.rs".into())
    .unwrap()
}
fn finish(ticket: &Ticket) -> Progress {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let progress = ticket.progress();
        if progress.finished {
            return progress;
        }
        assert!(
            Instant::now() < deadline,
            "file-create executor did not finish"
        );
        std::thread::yield_now();
    }
}
fn wait_idle(coordinator: &Coordinator) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if coordinator.is_idle() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "file-create owner did not release admission"
        );
        std::thread::yield_now();
    }
}

#[test]
fn withdrawal_before_dispatch_prevents_execute_and_consumption_cannot_be_reused() {
    let coordinator = Coordinator::default();
    let withdrawn = Admission::default();
    assert!(withdrawn.withdraw());
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    assert!(
        coordinator
            .create_with(backend(), withdrawn, move || {
                seen.fetch_add(1, Ordering::SeqCst);
                unreachable!()
            })
            .is_err()
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    let peer = peer(move |request| {
        if request.name.as_str() != OPERATION_FILE_CREATE {
            return None;
        }
        let request: WireFileCreateRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        let WireFileCreateAction::Capture { scope, .. } = request.action else {
            panic!("withdrawn original executed")
        };
        Some(capture_reply(scope))
    });
    let original = prepared(&peer);
    let gate = Admission::default();
    let admitted = gate.clone();
    let (entered, waiting) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let ticket = coordinator
        .create_with(backend(), gate, move || {
            entered.send(()).unwrap();
            released.recv().unwrap();
            Ok((original, None))
        })
        .unwrap();
    waiting.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(admitted.withdraw());
    release.send(()).unwrap();
    assert_eq!(
        finish(&ticket).error.unwrap().code,
        ErrorCode::StaleRevision
    );
}

#[test]
fn lost_reply_can_only_inspect_the_exact_in_memory_original() {
    let (entered, waiting) = mpsc::channel();
    let (release, released) = mpsc::channel();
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
            WireFileCreateAction::Capture { scope, .. } => capture_reply(scope),
            WireFileCreateAction::Execute { intent, .. } => {
                count.fetch_add(1, Ordering::SeqCst);
                let receipt = receipt(intent.to_api().unwrap());
                entered.send(receipt.clone()).unwrap();
                released.lock().unwrap().recv().unwrap();
                original_reply(&receipt)
            }
            _ => panic!("original lane must neither inspect nor replay"),
        })
    });
    let prepared = prepared(&peer);
    let coordinator = Coordinator::default();
    let ticket = coordinator
        .create_with(backend(), Admission::default(), move || {
            Ok((prepared, None))
        })
        .unwrap();
    let receipt = waiting.recv_timeout(Duration::from_secs(2)).unwrap();
    peer.control.client().disconnect("lost original reply");
    release.send(()).unwrap();
    let progress = finish(&ticket);
    assert!(
        progress.error.is_none(),
        "Unknown is a durably recorded observation, not a forged refusal"
    );
    let intent = progress.original.unwrap();
    assert_eq!(intent, receipt.intent);
    assert!(matches!(
        progress.observation,
        Some(FileCreateObservation::Unknown { .. })
    ));
    drop((ticket, peer));

    let key = receipt.intent.key.clone();
    let inspections = Arc::new(AtomicUsize::new(0));
    let count = inspections.clone();
    let replacement = self::peer(move |request| {
        if request.name.as_str() != OPERATION_FILE_CREATE {
            return None;
        }
        let request: WireFileCreateRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        let WireFileCreateAction::Inspect { key: found } = request.action else {
            panic!("restart can only Inspect")
        };
        assert_eq!(found.to_api().unwrap(), key);
        count.fetch_add(1, Ordering::SeqCst);
        Some(original_reply(&receipt))
    });
    for _ in 0..2 {
        let ticket = coordinator
            .inspect(intent.clone(), {
                let control = replacement.control.clone();
                move |original| control.inspect_file_create(original)
            })
            .unwrap();
        let progress = finish(&ticket);
        assert!(progress.error.is_none());
        assert!(matches!(
            progress.observation,
            Some(FileCreateObservation::Record { record }) if matches!(record.status, FileOperationStatus::Completed { .. })
        ));
    }
    assert_eq!(inspections.load(Ordering::SeqCst), 2);
    assert_eq!(executes.load(Ordering::SeqCst), 1);
}

#[test]
fn bounds_are_fail_closed_and_an_executor_panic_settles_without_leaking_admission() {
    let coordinator = Coordinator::default();
    let mut permits = vec![];
    for index in 0..MAX_ACTIVE {
        permits.push(
            coordinator
                .hold_execution_slot(BackendId::parse(format!("b-{index}")).unwrap())
                .unwrap(),
        );
    }
    assert!(
        matches!(coordinator.hold_execution_slot(BackendId::parse("b-0").unwrap()), Err(failure) if failure.code == ErrorCode::Busy)
    );
    assert!(
        matches!(coordinator.hold_execution_slot(BackendId::parse("ninth").unwrap()), Err(failure) if failure.code == ErrorCode::Busy)
    );
    drop(permits);
    let ticket = coordinator
        .create_with(
            BackendId::parse("b-0").unwrap(),
            Admission::default(),
            || panic!("scripted executor loss"),
        )
        .unwrap();
    let progress = finish(&ticket);
    assert_eq!(progress.error.unwrap().code, ErrorCode::UnknownOutcome);
    wait_idle(&coordinator);
    drop(
        coordinator
            .hold_execution_slot(BackendId::parse("b-0").unwrap())
            .unwrap(),
    );
}

#[test]
fn admitted_creation_retains_the_acquired_workspace_and_outlives_ui_owners() {
    let directory = tempfile::tempdir().unwrap();
    let (entered, waiting) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let released = Mutex::new(released);
    let releases = Arc::new(AtomicUsize::new(0));
    let count = releases.clone();
    let peer = peer(move |request| {
        use octarium_wire::{
            catalog::{OPERATION_WORKSPACE_ACQUIRE, OPERATION_WORKSPACE_RELEASE},
            lifecycle::{OPERATION_SUBSCRIBE, OPERATION_UNSUBSCRIBE},
        };
        match request.name.as_str() {
            OPERATION_WORKSPACE_ACQUIRE => Some(completed(
                octarium_wire::catalog::WireWorkspacePoll::Ready {
                    ticket: 1,
                    service: bootstrap().service,
                    workspace: WireWorkspaceKey::from(&workspace()),
                },
            )),
            OPERATION_SUBSCRIBE => {
                let subscription = request.arguments["subscription"].as_u64().unwrap();
                Some(completed(WireSubscribeReply {
                    subscription,
                    result: WireSubscribeResult::Snapshot {
                        snapshot: Box::new(WireSubscriptionSnapshot {
                            subscription,
                            workspace: WireWorkspaceKey::from(&workspace()),
                            service: bootstrap().service,
                            revision: 1,
                            registry: WireRegistrySnapshot {
                                version: None,
                                archived_projects: vec![],
                                host_name: None,
                                projects: vec![],
                                workspaces: vec![],
                                workspace_naming: Default::default(),
                            },
                            terminal_agents: vec![],
                            queue_recoveries: vec![],
                            sessions: vec![],
                        }),
                    },
                }))
            }
            OPERATION_UNSUBSCRIBE => Some(completed(octarium_wire::lifecycle::WireUnsubscribed {
                subscription: request.arguments["subscription"].as_u64().unwrap(),
                removed: true,
            })),
            OPERATION_WORKSPACE_RELEASE => {
                count.fetch_add(1, Ordering::SeqCst);
                Some(completed(octarium_wire::catalog::WireRetired {
                    workspace: WireWorkspaceKey::from(&workspace()),
                }))
            }
            OPERATION_FILE_CREATE => {
                let request: WireFileCreateRequest =
                    serde_json::from_value(request.arguments.clone()).unwrap();
                Some(match request.action {
                    WireFileCreateAction::Capture { scope, .. } => capture_reply(scope),
                    WireFileCreateAction::Execute { intent, .. } => {
                        entered.send(()).unwrap();
                        released.lock().unwrap().recv().unwrap();
                        original_reply(&receipt(intent.to_api().unwrap()))
                    }
                    _ => panic!("unexpected recovery"),
                })
            }
            _ => None,
        }
    });
    let workspace = Arc::new(
        RemoteWorkspace::acquire_for_test(
            &peer.control,
            workspace(),
            directory.path().to_path_buf(),
        )
        .unwrap(),
    );
    let weak = Arc::downgrade(&workspace);
    let coordinator = Coordinator::default();
    let admission = Admission::default();
    let ticket = coordinator
        .create(
            acquired_directory(workspace.clone()),
            service(),
            "alias".into(),
            "new.rs".into(),
            admission.clone(),
        )
        .unwrap();
    waiting.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(
        !admission.withdraw(),
        "withdrawal cannot cancel accepted original custody"
    );
    drop((workspace, coordinator));
    assert!(
        weak.upgrade().is_some(),
        "acquired owner must survive the UI owner"
    );
    assert_eq!(releases.load(Ordering::SeqCst), 0);
    release.send(()).unwrap();
    let progress = finish(&ticket);
    assert!(
        matches!(progress.observation, Some(FileCreateObservation::Record { record }) if matches!(record.status, FileOperationStatus::Completed { .. }))
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while weak.upgrade().is_some() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert_eq!(releases.load(Ordering::SeqCst), 1);
}
