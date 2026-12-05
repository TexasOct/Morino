//! Only evidence for the exact original counts as success.
use octarium_api::{
    BackendId,
    files::operations::{
        FileCreateKind, FileObjectIdentity, FileOperationAuthority, FileOperationId,
        FileOperationKey, FileOperationRecord,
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
fn only_the_finished_matching_record_confirms_creation() {
    let (mut progress, mut record) = execution();
    assert!(matches!(progress.settlement(), Some(Settlement::Succeeded)));
    progress.finished = false;
    assert!(progress.settlement().is_none());
    progress.finished = true;
    record.intent.name = "another.txt".into();
    progress.observation = Some(FileCreateObservation::Record { record });
    assert!(matches!(
        progress.settlement(),
        Some(Settlement::Unconfirmed)
    ));
    progress.observation = Some(FileCreateObservation::Missing);
    assert!(matches!(
        progress.settlement(),
        Some(Settlement::Unconfirmed)
    ));
    progress.original = None;
    assert!(progress.settlement().is_none());
}
