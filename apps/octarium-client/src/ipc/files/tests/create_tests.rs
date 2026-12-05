//! Authenticated production-lane adaptation: frozen intent, one Execute and
//! reconnect-capable observation without resurrecting the original grant.
use std::sync::{Arc, Mutex, mpsc};

use octarium_api::{
    BackendId, ServiceId, WorkspaceKey,
    files::operations::{
        FileCreateKind, FileObjectIdentity, FileOperationAuthority, FileOperationId,
        FileOperationIntent, FileOperationRecord, FileOperationStatus,
    },
};
use octarium_domain::workspace::WorkspaceId;
use octarium_protocol::{OperationRequest, Outcome};
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    catalog::{OPERATION_BOOTSTRAP, WireBootstrap, WireCapabilities},
    files::create::{
        FEATURE_FILE_CREATE, OPERATION_FILE_CREATE, WireFileCreateAction, WireFileCreateReply,
        WireFileCreateRequest, WireFileCreateScope, WireFileCreateValue,
    },
    ids::{WireBackendId, WireServiceId},
    registry::{CLIENT_IMPORT_FORMAT, WireClientImport},
};

use super::*;
use crate::{CapturedFileDirectory, ipc::fixtures::ScriptedControl};

fn completed(value: impl serde::Serialize) -> Outcome {
    Outcome::Completed {
        body: serde_json::to_value(value).unwrap(),
    }
}
fn bootstrap(feature: bool) -> WireBootstrap {
    let mut capabilities = WireCapabilities::catalog();
    if feature {
        capabilities.features.push(FEATURE_FILE_CREATE.into());
    }
    WireBootstrap {
        schema: WIRE_SCHEMA_VERSION,
        service: WireServiceId {
            backend: WireBackendId {
                value: "settings-import".into(),
            },
            epoch: 7,
        },
        capabilities,
    }
}
fn peer(
    feature: bool,
    operations: impl Fn(&OperationRequest) -> Option<Outcome> + Send + 'static,
) -> ScriptedControl {
    let artifact = WireClientImport {
        schema: WIRE_SCHEMA_VERSION,
        backend: WireBackendId {
            value: "settings-import".into(),
        },
        format: CLIENT_IMPORT_FORMAT.into(),
        bytes: vec![],
    };
    ScriptedControl::with_registry(artifact, move |request| {
        if request.name.as_str() == OPERATION_BOOTSTRAP {
            return Some(completed(bootstrap(feature)));
        }
        operations(request)
    })
}
fn workspace() -> WorkspaceKey {
    WorkspaceKey {
        backend: BackendId::parse("settings-import").unwrap(),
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
fn captured(scope: WireFileCreateScope) -> WireFileCreateReply {
    WireFileCreateReply {
        schema: WIRE_SCHEMA_VERSION,
        value: WireFileCreateValue::Captured {
            scope,
            grant: 8,
            authority: (&authority()).into(),
        },
    }
}
fn record(
    intent: FileOperationIntent,
    status: FileOperationStatus,
    revision: u64,
) -> FileOperationRecord {
    FileOperationRecord {
        intent,
        revision,
        status,
    }
}
fn original_reply(record: &FileOperationRecord) -> WireFileCreateReply {
    WireFileCreateReply {
        schema: WIRE_SCHEMA_VERSION,
        value: WireFileCreateValue::Original {
            key: (&record.intent.key).into(),
            record: Some(record.into()),
        },
    }
}
fn files(peer: &ScriptedControl) -> RemoteFiles {
    RemoteFiles::new(
        peer.control.client().clone(),
        workspace(),
        peer.control.bootstrap(),
    )
}
fn capture(files: &RemoteFiles) -> CapturedFileDirectory {
    files
        .create_target()
        .capture_file_directory(
            &ServiceId {
                backend: workspace().backend,
                epoch: 7,
            },
            "alias".into(),
        )
        .unwrap()
}

#[test]
fn capture_and_prepare_do_not_execute_and_the_consumed_request_matches_the_frozen_original() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let seen = calls.clone();
    let peer = peer(true, move |request| {
        if request.name.as_str() != OPERATION_FILE_CREATE {
            return None;
        }
        seen.lock().unwrap().push(request.clone());
        let action: WireFileCreateRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        action.validate().unwrap();
        Some(completed(match action.action {
            WireFileCreateAction::Capture {
                scope,
                parent_relative,
            } => {
                assert_eq!(parent_relative, "alias");
                captured(scope)
            }
            WireFileCreateAction::Execute { grant, intent, .. } => {
                assert_eq!(grant, 8);
                original_reply(&record(
                    intent.to_api().unwrap(),
                    FileOperationStatus::Completed {
                        entry: FileObjectIdentity::Unix {
                            device: 1,
                            inode: 4,
                        },
                    },
                    3,
                ))
            }
            WireFileCreateAction::Inspect { .. } => panic!("unexpected observation"),
        }))
    });
    let files = files(&peer);
    assert!(files.create_target().supports_file_create());
    let captured = capture(&files);
    assert_eq!(
        captured.authority().parent_relative,
        "canonical",
        "an in-root alias may resolve canonically"
    );
    let prepared = captured
        .prepare(FileOperationId::generate().unwrap(), "new.rs".into())
        .unwrap();
    let id = prepared.id().clone();
    let original = prepared.original();
    assert_eq!(
        calls.lock().unwrap().len(),
        1,
        "prepare must not send Execute"
    );
    assert_eq!(id.epoch.0, 7);
    assert_eq!(original.intent().name, "new.rs");
    assert!(
        matches!(prepared.execute(), FileCreateOutcome::Record(record)
        if record.intent == *original.intent() && matches!(record.status, FileOperationStatus::Completed { .. }))
    );
    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1].id, id);
    let executed: WireFileCreateRequest =
        serde_json::from_value(calls[1].arguments.clone()).unwrap();
    assert!(
        matches!(executed.action, WireFileCreateAction::Execute { intent, .. } if intent.to_api().unwrap() == *original.intent())
    );
}

#[test]
fn absent_capability_stale_epoch_and_damaged_capture_are_refused_before_execute() {
    let count = Arc::new(Mutex::new(0));
    let seen = count.clone();
    let peer = peer(false, move |request| {
        if request.name.as_str() == OPERATION_FILE_CREATE {
            *seen.lock().unwrap() += 1;
        }
        None
    });
    let files = files(&peer);
    assert!(!files.create_target().supports_file_create());
    assert!(
        files
            .create_target()
            .capture_file_directory(&peer.control.daemon_service_id().unwrap(), String::new())
            .is_err()
    );
    assert_eq!(*count.lock().unwrap(), 0);
    drop(peer);

    for damaged in 0..4 {
        let count = Arc::new(Mutex::new(0));
        let seen = count.clone();
        let peer = self::peer(true, move |request| {
            if request.name.as_str() != OPERATION_FILE_CREATE {
                return None;
            }
            *seen.lock().unwrap() += 1;
            let request: WireFileCreateRequest =
                serde_json::from_value(request.arguments.clone()).unwrap();
            let WireFileCreateAction::Capture { scope, .. } = request.action else {
                panic!("Execute must not be sent");
            };
            let mut reply = captured(scope);
            if let WireFileCreateValue::Captured {
                scope,
                grant,
                authority,
            } = &mut reply.value
            {
                match damaged {
                    0 => scope.workspace = "foreign".into(),
                    1 => *grant = 0,
                    2 => authority.service_epoch += 1,
                    _ => reply.schema += 1,
                }
            }
            Some(completed(reply))
        });
        let files = self::files(&peer);
        let mut stale = peer.control.daemon_service_id().unwrap();
        stale.epoch += 1;
        assert!(
            files
                .create_target()
                .capture_file_directory(&stale, String::new())
                .is_err()
        );
        assert_eq!(*count.lock().unwrap(), 0);
        assert!(
            files
                .create_target()
                .capture_file_directory(&peer.control.daemon_service_id().unwrap(), String::new())
                .is_err()
        );
        assert_eq!(*count.lock().unwrap(), 1);
    }
}

#[test]
fn lost_execute_reply_never_reconnects_and_a_new_control_lane_only_inspects_the_original() {
    let (entered, received) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let released = Mutex::new(released);
    let executes = Arc::new(Mutex::new(0));
    let seen = executes.clone();
    let peer = peer(true, move |request| {
        if request.name.as_str() != OPERATION_FILE_CREATE {
            return None;
        }
        let request: WireFileCreateRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        match request.action {
            WireFileCreateAction::Capture { scope, .. } => Some(completed(captured(scope))),
            WireFileCreateAction::Execute { intent, .. } => {
                *seen.lock().unwrap() += 1;
                entered.send(()).unwrap();
                released.lock().unwrap().recv().unwrap();
                Some(completed(original_reply(&record(
                    intent.to_api().unwrap(),
                    FileOperationStatus::Completed {
                        entry: FileObjectIdentity::Unix {
                            device: 1,
                            inode: 4,
                        },
                    },
                    3,
                ))))
            }
            _ => panic!("the original lane must not inspect or replay"),
        }
    });
    let prepared = capture(&files(&peer))
        .prepare(FileOperationId::generate().unwrap(), "once".into())
        .unwrap();
    let original = prepared.original();
    let executing = std::thread::spawn(move || prepared.execute());
    received
        .recv_timeout(std::time::Duration::from_secs(2))
        .unwrap();
    peer.control
        .client()
        .disconnect("lost after original entered");
    release.send(()).unwrap();
    assert!(matches!(
        executing.join().unwrap(),
        FileCreateOutcome::Unknown(_)
    ));
    assert_eq!(*executes.lock().unwrap(), 1);
    drop(peer);
    let receipt = record(
        original.intent().clone(),
        FileOperationStatus::Completed {
            entry: FileObjectIdentity::Unix {
                device: 1,
                inode: 4,
            },
        },
        3,
    );
    let expected = original.intent().key.clone();
    let inspections = Arc::new(Mutex::new(0));
    let seen = inspections.clone();
    let replacement = self::peer(false, move |request| {
        if request.name.as_str() != OPERATION_FILE_CREATE {
            return None;
        }
        let request: WireFileCreateRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        let WireFileCreateAction::Inspect { key } = request.action else {
            panic!("recovery must only Inspect");
        };
        assert_eq!(key.to_api().unwrap(), expected);
        *seen.lock().unwrap() += 1;
        Some(completed(original_reply(&receipt)))
    });
    for _ in 0..2 {
        assert!(
            matches!(replacement.control.inspect_file_create(&original), FileCreateOutcome::Record(record)
        if matches!(record.status, FileOperationStatus::Completed { .. }))
        );
    }
    assert_eq!(*inspections.lock().unwrap(), 2);
    assert_eq!(*executes.lock().unwrap(), 1);
}

#[test]
fn observation_preserves_all_durable_phases_and_does_not_turn_missing_or_busy_into_retry() {
    let original = FileCreateOriginal::from_intent(FileOperationIntent {
        key: octarium_api::files::operations::FileOperationKey {
            backend: workspace().backend,
            workspace: workspace().workspace,
            operation: FileOperationId::generate().unwrap(),
        },
        authority: FileOperationAuthority {
            service_epoch: 999,
            ..authority()
        },
        kind: FileCreateKind::File,
        name: "previous-epoch".into(),
    })
    .unwrap();
    for (status, revision) in [
        (FileOperationStatus::Prepared, 1),
        (FileOperationStatus::InFlight, 2),
        (
            FileOperationStatus::Unknown {
                detail: "executor ended without a receipt".into(),
            },
            3,
        ),
        (
            FileOperationStatus::Refused {
                reason: octarium_api::files::operations::FileOperationRefusal::Collision,
                detail: "entry exists".into(),
            },
            3,
        ),
    ] {
        let expected = record(original.intent().clone(), status, revision);
        let reply = original_reply(&expected);
        let peer = peer(false, move |request| {
            (request.name.as_str() == OPERATION_FILE_CREATE).then(|| completed(&reply))
        });
        assert!(
            matches!(peer.control.inspect_file_create(&original), FileCreateOutcome::Record(record) if *record == expected)
        );
    }
    for (reply, missing) in [
        (
            completed(WireFileCreateReply {
                schema: WIRE_SCHEMA_VERSION,
                value: WireFileCreateValue::Original {
                    key: (&original.intent().key).into(),
                    record: None,
                },
            }),
            true,
        ),
        (
            Outcome::Failed {
                error: octarium_protocol::ErrorBody {
                    code: "busy".into(),
                    message: "executor owns the original".into(),
                },
            },
            false,
        ),
    ] {
        let peer = peer(false, move |request| {
            (request.name.as_str() == OPERATION_FILE_CREATE).then(|| reply.clone())
        });
        assert!(matches!(
            (peer.control.inspect_file_create(&original), missing),
            (FileCreateOutcome::Missing, true) | (FileCreateOutcome::Busy(_), false)
        ));
    }
}

#[test]
fn mismatched_intent_wrong_kind_and_invalid_receipts_remain_unknown() {
    let original = FileCreateOriginal::from_intent(FileOperationIntent {
        key: octarium_api::files::operations::FileOperationKey {
            backend: workspace().backend,
            workspace: workspace().workspace,
            operation: FileOperationId::generate().unwrap(),
        },
        authority: authority(),
        kind: FileCreateKind::File,
        name: "captured".into(),
    })
    .unwrap();
    for damaged in 0..5 {
        let mut receipt = record(
            original.intent().clone(),
            FileOperationStatus::Completed {
                entry: FileObjectIdentity::Unix {
                    device: 1,
                    inode: 4,
                },
            },
            3,
        );
        match damaged {
            0 => receipt.intent.name = "different".into(),
            1 => {
                receipt.intent.authority.parent = FileObjectIdentity::Unix {
                    device: 9,
                    inode: 9,
                }
            }
            2 => receipt.intent.key.operation = FileOperationId::generate().unwrap(),
            3 => receipt.revision = 1,
            _ => {}
        }
        let reply = if damaged == 4 {
            captured(WireFileCreateScope {
                backend: "settings-import".into(),
                epoch: 7,
                workspace: "captured".into(),
            })
        } else {
            original_reply(&receipt)
        };
        let peer = peer(false, move |request| {
            (request.name.as_str() == OPERATION_FILE_CREATE).then(|| completed(&reply))
        });
        assert!(matches!(
            peer.control.inspect_file_create(&original),
            FileCreateOutcome::Unknown(_)
        ));
    }
}

#[test]
fn execute_without_a_record_stays_unknown() {
    let peer = peer(true, |request| {
        if request.name.as_str() != OPERATION_FILE_CREATE {
            return None;
        }
        let request: WireFileCreateRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        Some(completed(match request.action {
            WireFileCreateAction::Capture { scope, .. } => captured(scope),
            WireFileCreateAction::Execute { intent, .. } => WireFileCreateReply {
                schema: WIRE_SCHEMA_VERSION,
                value: WireFileCreateValue::Original {
                    key: intent.key,
                    record: None,
                },
            },
            WireFileCreateAction::Inspect { .. } => panic!("unexpected inspection"),
        }))
    });
    let prepared = capture(&files(&peer))
        .prepare(FileOperationId::generate().unwrap(), "new.rs".into())
        .unwrap();
    assert!(matches!(prepared.execute(), FileCreateOutcome::Unknown(_)));
}
