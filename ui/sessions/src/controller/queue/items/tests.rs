use std::num::NonZeroU64;

use octarium_api::{
    BackendError,
    commands::{PromptMode, QueueItemDisposition},
    snapshots::{InputCapabilities, QueueItemSnapshot},
};

use super::*;
use crate::controller::{
    drafts::composer::test_snapshot, workspace::client::tests::CommandBackend,
};

fn fixture() -> (Arc<CommandBackend>, SessionSnapshot, QueueItemId) {
    let backend = CommandBackend::new(16);
    let mut snapshot = test_snapshot(&backend.session("queue"));
    let lease = StopTarget::from_snapshot(&backend.service, &snapshot)
        .unwrap()
        .lease;
    let item = QueueItemId::new(lease, NonZeroU64::new(1).unwrap());
    snapshot.input_capabilities =
        Some(InputCapabilities::new(true, true, false).with_queue_resume(true));
    snapshot.queue = vec![QueueItemSnapshot {
        item: item.clone(),
        mode: PromptMode::FollowUp,
        text: "  exact 中文\n".into(),
        image_count: 2,
        mutable: true,
    }];
    (backend, snapshot, item)
}
fn intent(
    snapshot: &SessionSnapshot,
    service: &ServiceId,
    item: &QueueItemId,
    action: QueueItemAction,
) -> QueueIntent {
    QueueIntent {
        submission: 1,
        target: StopTarget::from_snapshot(service, snapshot).unwrap(),
        item: item.clone(),
        action,
    }
}
#[test]
fn authoritative_cards_preserve_equal_occurrences_and_withdraw_all_authority() {
    let (backend, mut snapshot, item) = fixture();
    let mut duplicate = snapshot.queue[0].clone();
    duplicate.item = QueueItemId::new(item.lease().clone(), NonZeroU64::new(2).unwrap());
    snapshot.queue.push(duplicate);
    let mut row = crate::reading::row::SessionRow::from_snapshot(&snapshot, Arc::new(vec![]), 0);
    assert_eq!(row.queue.cards.len(), 2);
    assert_ne!(row.queue.cards[0].item, row.queue.cards[1].item);
    assert_eq!(row.queue.cards[1].text, "  exact 中文\n");
    assert_eq!(row.queue.cards[1].image_count, 2);
    assert!(!row.queue.cards[0].mutable);
    row.queue = Items::default().view(&snapshot, Some(&backend.service));
    assert!(row.queue.cards[0].mutable);
    row.withdraw();
    assert!(row.queue.target.is_none());
    assert!(
        row.queue
            .cards
            .iter()
            .all(|c| !c.mutable && !c.resume && !c.priority)
    );
}
#[test]
fn all_actions_submit_exact_commands_and_wait_for_original_receipt_and_snapshot() {
    for action in [
        QueueItemAction::Edit,
        QueueItemAction::Delete,
        QueueItemAction::Priority,
        QueueItemAction::Resume,
    ] {
        let (backend, mut snapshot, item) = fixture();
        snapshot.queue_state = Some(octarium_domain::session::queue::QueueState::new(Some(
            octarium_domain::session::queue::QueuePauseReason::Stopped,
        )));
        snapshot.settings.confirmed_lease = Some(item.lease().clone());
        let mut items = Items::default();
        items
            .submit(
                &(backend.clone() as BackendHandle),
                &snapshot,
                intent(&snapshot, &backend.service, &item, action),
            )
            .unwrap();
        let request = backend.try_next().unwrap();
        assert!(
            matches!(&request.payload, Command::ChangeQueueItem { lease, item: actual, action: actual_action } if lease == item.lease() && actual == &item && *actual_action == action)
        );
        assert!(!items.view(&snapshot, Some(&backend.service)).cards[0].mutable);
        items.tick();
        assert!(!items.is_settled());
        request
            .completion
            .complete(Ok(CommandResult::QueueItemChanged(QueueItemReceipt {
                request: request.completion.id().clone(),
                operation: request.completion.id().clone(),
                lease: item.lease().clone(),
                item: item.clone(),
                action,
                disposition: QueueItemDisposition::Applied,
                recovery: vec![],
                error: None,
            })))
            .unwrap();
        items.tick();
        assert!(items.is_settled());
        assert!(
            !items.view(&snapshot, Some(&backend.service)).cards[0].mutable,
            "receipt isn't a fresh queue snapshot"
        );
        snapshot.revision += 1;
        assert!(items.view(&snapshot, Some(&backend.service)).cards[0].mutable);
        assert!(
            backend.try_next().is_none(),
            "no local replay or synthetic prompt"
        );
    }
}
#[test]
fn stale_foreign_immutable_capabilities_and_resume_nonhead_refuse_before_admission() {
    let (backend, mut snapshot, item) = fixture();
    let handle = backend.clone() as BackendHandle;
    let mut items = Items::default();
    let mut foreign = item.lease().clone();
    foreign.session = backend.session("other");
    let foreign = QueueItemId::new(foreign, NonZeroU64::new(1).unwrap());
    assert!(
        items
            .submit(
                &handle,
                &snapshot,
                intent(&snapshot, &backend.service, &foreign, QueueItemAction::Edit)
            )
            .is_err()
    );
    snapshot.queue[0].mutable = false;
    assert!(
        items
            .submit(
                &handle,
                &snapshot,
                intent(&snapshot, &backend.service, &item, QueueItemAction::Delete)
            )
            .is_err()
    );
    snapshot.queue[0].mutable = true;
    snapshot.input_capabilities = None;
    assert!(
        items
            .submit(
                &handle,
                &snapshot,
                intent(
                    &snapshot,
                    &backend.service,
                    &item,
                    QueueItemAction::Priority
                )
            )
            .is_err()
    );
    snapshot.input_capabilities = Some(InputCapabilities::new(false, true, false));
    assert!(
        items
            .submit(
                &handle,
                &snapshot,
                intent(&snapshot, &backend.service, &item, QueueItemAction::Resume)
            )
            .is_err()
    );
    snapshot.input_capabilities =
        Some(InputCapabilities::new(false, true, false).with_queue_resume(true));
    snapshot.queue_state = Some(octarium_domain::session::queue::QueueState::new(Some(
        octarium_domain::session::queue::QueuePauseReason::Stopped,
    )));
    snapshot.settings.confirmed_lease = Some(item.lease().clone());
    let mut second = snapshot.queue[0].clone();
    second.item = QueueItemId::new(item.lease().clone(), NonZeroU64::new(2).unwrap());
    let nonhead = second.item.clone();
    snapshot.queue.push(second);
    assert!(
        items
            .submit(
                &handle,
                &snapshot,
                intent(
                    &snapshot,
                    &backend.service,
                    &nonhead,
                    QueueItemAction::Resume
                )
            )
            .is_err()
    );
    let mut stale = intent(&snapshot, &backend.service, &item, QueueItemAction::Edit);
    stale.target.incarnation += 1;
    assert!(items.submit(&handle, &snapshot, stale).is_err());
    assert!(backend.try_next().is_none());
}
#[test]
fn refused_permits_explicit_retry_unknown_and_malformed_never_replay() {
    for code in [
        ErrorCode::Rejected,
        ErrorCode::Denied,
        ErrorCode::UnknownOutcome,
        ErrorCode::DeadlineExceeded,
        ErrorCode::InvalidInput,
    ] {
        let (backend, mut snapshot, item) = fixture();
        let handle = backend.clone() as BackendHandle;
        let mut items = Items::default();
        items
            .submit(
                &handle,
                &snapshot,
                intent(&snapshot, &backend.service, &item, QueueItemAction::Delete),
            )
            .unwrap();
        let request = backend.try_next().unwrap();
        request
            .completion
            .complete(Err(BackendError::new(code, "fixture")))
            .unwrap();
        items.tick();
        snapshot.revision += 1;
        let enabled = items.view(&snapshot, Some(&backend.service)).cards[0].mutable;
        assert_eq!(
            enabled,
            matches!(code, ErrorCode::Rejected | ErrorCode::Denied)
        );
        for _ in 0..3 {
            items.tick();
        }
        assert!(backend.try_next().is_none());
    }
    let (backend, mut snapshot, item) = fixture();
    let mut items = Items::default();
    items
        .submit(
            &(backend.clone() as BackendHandle),
            &snapshot,
            intent(&snapshot, &backend.service, &item, QueueItemAction::Edit),
        )
        .unwrap();
    let request = backend.try_next().unwrap();
    request
        .completion
        .complete(Ok(CommandResult::Applied { revision: 9 }))
        .unwrap();
    items.tick();
    snapshot.revision += 1;
    assert!(!items.view(&snapshot, Some(&backend.service)).cards[0].mutable);
    assert!(!items.is_settled(), "malformed original remains retained");
    assert!(backend.try_next().is_none());
}

#[test]
fn edit_and_stop_receipt_orders_import_only_canonical_item_recovery_once_and_preserve_draft() {
    use octarium_api::DraftScope;
    use octarium_api::{
        QueueControlKind, QueueControlReceipt, QueueControlRecovery, QueuedText,
        commands::QueuePayload,
    };
    use octarium_domain::{
        ConversationDrafts,
        session::{PromptFile, PromptImage},
    };

    use crate::controller::{
        SessionDraftStore,
        queue::control::{StopIntent, Stops},
    };
    for stop_first in [false, true] {
        let (backend, mut snapshot, item) = fixture();
        snapshot.runtime = RuntimeState::Running;
        let handle = backend.clone() as BackendHandle;
        let mut items = Items::default();
        let mut stops = Stops::default();
        let directory = tempfile::tempdir().unwrap();
        let store = SessionDraftStore::new(
            directory.path(),
            DraftScope::new(
                snapshot.key.workspace.backend.clone(),
                snapshot.key.workspace.workspace.clone(),
            ),
        );
        let files = vec![
            PromptFile {
                name: "equal.txt".into(),
                text: "exact file".into()
            };
            2
        ];
        let saved = store
            .commit(
                &snapshot.key,
                0,
                ConversationDrafts {
                    prompt: "existing".into(),
                    prompt_files: files.clone(),
                    ..Default::default()
                },
                vec![],
            )
            .unwrap();
        let mut composers = Composers::without_persistence();
        composers.insert_loaded_test_draft(
            snapshot.key.clone(),
            store.clone().start().unwrap(),
            saved,
        );
        items
            .submit(
                &handle,
                &snapshot,
                intent(&snapshot, &backend.service, &item, QueueItemAction::Edit),
            )
            .unwrap();
        let edit = backend.try_next().unwrap();
        stops
            .submit(
                &handle,
                &snapshot,
                StopIntent {
                    submission: 2,
                    target: StopTarget::from_snapshot(&backend.service, &snapshot).unwrap(),
                },
            )
            .unwrap();
        let stop = backend.try_next().unwrap();
        let image = PromptImage {
            mime_type: "image/png".into(),
            data: "equal bytes".into(),
            display_name: None,
        };
        let item_receipt = CommandResult::QueueItemChanged(QueueItemReceipt {
            request: edit.completion.id().clone(),
            operation: edit.completion.id().clone(),
            lease: item.lease().clone(),
            item: item.clone(),
            action: QueueItemAction::Edit,
            disposition: QueueItemDisposition::Stopped,
            recovery: vec![QueuePayload {
                text: "returned".into(),
                images: vec![image.clone(); 2],
                mode: PromptMode::FollowUp,
            }],
            error: None,
        });
        let stop_receipt = CommandResult::QueueControlled(QueueControlReceipt {
            kind: QueueControlKind::StopWork,
            recovery: QueueControlRecovery::QueueItem,
            request: stop.completion.id().clone(),
            operation: edit.completion.id().clone(),
            lease: item.lease().clone(),
            clear: Ok(QueuedText {
                follow_up: vec!["returned".into()],
                follow_up_images: vec![image; 2],
                ..Default::default()
            }),
            abort: Some(Ok(())),
        });
        let mut snapshots = HashMap::from([(snapshot.key.clone(), Arc::new(snapshot.clone()))]);
        if stop_first {
            stop.completion.complete(Ok(stop_receipt.clone())).unwrap();
        } else {
            edit.completion.complete(Ok(item_receipt.clone())).unwrap();
        }
        items.tick();
        stops.tick();
        assert!(
            !items.restore(&mut composers, &snapshots, &|_| true),
            "composition defers import"
        );
        assert!(
            !stops.restore(&mut composers, &snapshots, &|_| false),
            "item-owned Stop never imports"
        );
        if stop_first {
            edit.completion.complete(Ok(item_receipt)).unwrap();
        } else {
            stop.completion.complete(Ok(stop_receipt)).unwrap();
        }
        snapshot.runtime = RuntimeState::Idle;
        snapshot.revision += 1;
        snapshots.insert(snapshot.key.clone(), Arc::new(snapshot.clone()));
        items.tick();
        stops.tick();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            items.restore(&mut composers, &snapshots, &|_| false);
            stops.restore(&mut composers, &snapshots, &|_| false);
            composers.tick();
            if items.is_settled() && stops.is_settled() && composers.is_settled() {
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        for _ in 0..3 {
            items.tick();
            stops.tick();
            items.restore(&mut composers, &snapshots, &|_| false);
        }
        let document = store.load(&snapshot.key).unwrap();
        assert_eq!(document.drafts().prompt, "existing\n\nreturned");
        assert_eq!(document.drafts().prompt_images.len(), 2);
        assert_eq!(document.drafts().prompt_files, files);
        assert_eq!(document.receipt_imported().len(), 1);
        assert!(document.claimed_imported().is_empty());
        assert!(
            backend.try_next().is_none(),
            "no fabricated prompt after recovery"
        );
    }
}

#[test]
fn legacy_receipt_proof_retains_original_payload_and_reports_block_without_import_or_replay() {
    use octarium_api::DraftScope;
    use octarium_api::{QueueRecoveryKey, SessionDraft, commands::QueuePayload};
    use octarium_domain::ConversationDrafts;

    use crate::controller::SessionDraftStore;

    let (backend, mut snapshot, item) = fixture();
    let mut items = Items::default();
    items
        .submit(
            &(backend.clone() as BackendHandle),
            &snapshot,
            intent(&snapshot, &backend.service, &item, QueueItemAction::Edit),
        )
        .unwrap();
    let request = backend.try_next().unwrap();
    let key = QueueRecoveryKey {
        operation: request.completion.id().clone(),
        lease: item.lease().clone(),
    };
    let directory = tempfile::tempdir().unwrap();
    let store = SessionDraftStore::new(
        directory.path(),
        DraftScope::new(
            snapshot.key.workspace.backend.clone(),
            snapshot.key.workspace.workspace.clone(),
        ),
    );
    let document = SessionDraft::new(
        0,
        ConversationDrafts {
            prompt: "original caption".into(),
            ..Default::default()
        },
        vec![key.clone()],
    );
    let saved = store.commit_document(&snapshot.key, document).unwrap();
    let mut composers = Composers::without_persistence();
    composers.insert_loaded_test_draft(
        snapshot.key.clone(),
        store.clone().start().unwrap(),
        saved.clone(),
    );
    let payloads = vec![QueuePayload {
        text: "retained returned content".into(),
        images: vec![],
        mode: PromptMode::FollowUp,
    }];
    request
        .completion
        .complete(Ok(CommandResult::QueueItemChanged(QueueItemReceipt {
            request: request.completion.id().clone(),
            operation: key.operation.clone(),
            lease: item.lease().clone(),
            item: item.clone(),
            action: QueueItemAction::Edit,
            disposition: QueueItemDisposition::Applied,
            recovery: payloads.clone(),
            error: None,
        })))
        .unwrap();
    items.tick();
    snapshot.revision += 1;
    let snapshots = HashMap::from([(snapshot.key.clone(), Arc::new(snapshot.clone()))]);
    for _ in 0..4 {
        assert!(!items.restore(&mut composers, &snapshots, &|_| false));
        composers.tick();
        items.tick();
    }
    let view = items.view(&snapshot, Some(&backend.service));
    assert!(!view.paused);
    assert_eq!(
        view.status,
        UiText::message(MessageId::SessionQueueLegacyProof)
    );
    assert!(!view.cards[0].mutable);
    assert!(!items.is_settled());
    assert_eq!(
        items.originals[0].receipt.as_ref().unwrap().recovery,
        payloads
    );
    assert_eq!(
        store.load(&snapshot.key).unwrap(),
        saved,
        "no import/commit of ambiguous bytes"
    );
    assert!(!composers.item_receipt_durable(&key));
    assert!(!composers.recovery_durable(&key));
    assert!(backend.try_next().is_none(), "no replay, send or ACK");
}

#[test]
fn malformed_item_receipt_identity_never_imports_even_valid_looking_payloads() {
    for mismatch in 0..6 {
        let (backend, snapshot, item) = fixture();
        let mut items = Items::default();
        items
            .submit(
                &(backend.clone() as BackendHandle),
                &snapshot,
                intent(&snapshot, &backend.service, &item, QueueItemAction::Edit),
            )
            .unwrap();
        let request = backend.try_next().unwrap();
        let mut receipt = QueueItemReceipt {
            request: request.completion.id().clone(),
            operation: request.completion.id().clone(),
            lease: item.lease().clone(),
            item: item.clone(),
            action: QueueItemAction::Edit,
            disposition: QueueItemDisposition::Applied,
            recovery: vec![octarium_api::commands::QueuePayload {
                text: "do not import".into(),
                images: vec![],
                mode: PromptMode::FollowUp,
            }],
            error: None,
        };
        match mismatch {
            0 => receipt.request.sequence += 1,
            1 => receipt.operation.sequence = 0,
            2 => receipt.operation.service.epoch += 1,
            3 => receipt.lease.generation += 1,
            4 => {
                receipt.item = QueueItemId::new(item.lease().clone(), NonZeroU64::new(99).unwrap())
            }
            _ => receipt.action = QueueItemAction::Delete,
        }
        request
            .completion
            .complete(Ok(CommandResult::QueueItemChanged(receipt)))
            .unwrap();
        items.tick();
        let mut composers = Composers::without_persistence();
        assert!(!items.restore(
            &mut composers,
            &HashMap::from([(snapshot.key.clone(), Arc::new(snapshot.clone()))]),
            &|_| false
        ));
        assert!(items.originals[0].receipt.is_none());
        assert!(!items.view(&snapshot, Some(&backend.service)).cards[0].mutable);
        assert!(backend.try_next().is_none());
    }
}
