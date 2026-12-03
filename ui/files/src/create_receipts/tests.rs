//! Transient observations cannot erase or retarget the original receipt.
use octarium_api::{
    BackendId,
    files::operations::{
        FileCreateKind, FileObjectIdentity, FileOperationAuthority, FileOperationId,
        FileOperationKey,
    },
};
use octarium_domain::workspace::WorkspaceId;

use super::*;

fn execution() -> (Progress, Box<FileOperationRecord>) {
    let identity = FileObjectIdentity::Unix {
        device: 1,
        inode: 2,
    };
    let intent = FileOperationIntent {
        key: FileOperationKey {
            backend: BackendId::parse("receipt-test").unwrap(),
            workspace: WorkspaceId::parse("captured").unwrap(),
            operation: FileOperationId::parse("a".repeat(48)).unwrap(),
        },
        authority: FileOperationAuthority {
            service_epoch: 7,
            root: identity,
            parent: identity,
            parent_relative: String::new(),
        },
        kind: FileCreateKind::File,
        name: "original.txt".into(),
    };
    let record = Box::new(FileOperationRecord {
        intent: intent.clone(),
        revision: 3,
        status: FileOperationStatus::Completed {
            entry: FileObjectIdentity::Unix {
                device: 1,
                inode: 4,
            },
        },
    });
    let progress = Progress {
        finished: true,
        original: Some(intent),
        observation: Some(FileCreateObservation::Record {
            record: record.clone(),
        }),
        error: None,
    };
    (progress, record)
}

#[test]
fn inspection_is_single_flight_and_refreshes_only_the_original_incarnation_once() {
    use std::cell::Cell;

    use crate::{FilesTreePath, browser::FilesAction};
    use nsh_core::element::reactive::{Runtime, create_root};
    use octarium_api::WorkspaceKey;

    let runtime = Runtime::default();
    let _entered = runtime.enter();
    for changed_incarnation in [false, true] {
        let (completed, record) = execution();
        let scope = FilesScope {
            workspace: WorkspaceKey {
                backend: record.intent.key.backend.clone(),
                workspace: record.intent.key.workspace.clone(),
            },
            request: 9,
            incarnation: 3,
        };
        let parent = TreeProjectionKey::Node(FilesTreePath::entry("lexical/parent").unwrap());
        let (_owner, receipts) =
            create_root(|| ReceiptFields::default().start(scope.clone(), parent.clone()));
        let uncertain = Progress {
            observation: Some(FileCreateObservation::Missing),
            ..completed.clone()
        };
        receipts.poll(
            Some(&uncertain),
            None,
            |_| true,
            |_| panic!("no durable completion"),
        );
        let ready = Rc::new(Cell::new(false));
        let flag = ready.clone();
        receipts.inspect(false, Some(&uncertain), |intent| {
            assert_eq!(intent, record.intent);
            Ok(Box::new(move || {
                if flag.get() {
                    InspectProgress::Inspecting(Box::new(completed.clone()))
                } else {
                    InspectProgress::Queued
                }
            }))
        });
        receipts.poll(
            Some(&uncertain),
            Some(&uncertain),
            |_| true,
            |_| panic!("still queued"),
        );
        receipts.inspect(false, Some(&uncertain), |_| {
            panic!("inspection is single flight")
        });

        let mut current = scope.clone();
        current.incarnation += u64::from(changed_incarnation);
        let mut refreshed = Vec::new();
        ready.set(true);
        receipts.poll(
            Some(&uncertain),
            Some(&uncertain),
            |captured| captured == &current,
            |intent| refreshed.push(intent),
        );
        receipts.poll(
            Some(&uncertain),
            Some(&uncertain),
            |_| true,
            |_| panic!("refresh was already spent"),
        );
        assert!(receipts.completed());
        assert!(receipts.check_enabled(false, Some(&uncertain)));
        assert_eq!(refreshed.len(), usize::from(!changed_incarnation));
        if let Some(intent) = refreshed.first() {
            assert_eq!(intent.scope, scope);
            assert_eq!(intent.key, parent);
            assert!(matches!(intent.action, FilesAction::Refresh));
        }
    }
}

#[test]
fn busy_missing_and_unknown_do_not_erase_a_completed_receipt() {
    let (mut progress, receipt) = execution();
    let mut receipts = Receipts::default();
    receipts.adopt(&progress).unwrap();
    for observation in [
        FileCreateObservation::Busy {
            detail: "busy".into(),
        },
        FileCreateObservation::Missing,
        FileCreateObservation::Unknown {
            detail: "offline".into(),
        },
    ] {
        progress.observation = Some(observation.clone());
        receipts.adopt(&progress).unwrap();
        assert_eq!(receipts.receipt.as_ref(), Some(&receipt));
        assert_eq!(receipts.observation.as_ref(), Some(&observation));
    }
}

#[test]
fn foreign_or_contradictory_receipts_cannot_replace_completed_evidence() {
    let (mut progress, receipt) = execution();
    let mut receipts = Receipts::default();
    receipts.adopt(&progress).unwrap();
    let mut foreign = receipt.clone();
    foreign.intent.name = "different.txt".into();
    let mut contradictory = receipt.clone();
    contradictory.status = FileOperationStatus::Completed {
        entry: FileObjectIdentity::Unix {
            device: 1,
            inode: 5,
        },
    };
    for record in [foreign, contradictory] {
        progress.observation = Some(FileCreateObservation::Record { record });
        assert_eq!(
            receipts.adopt(&progress).unwrap_err().code,
            ErrorCode::Conflict
        );
        assert_eq!(receipts.receipt.as_ref(), Some(&receipt));
    }
}
