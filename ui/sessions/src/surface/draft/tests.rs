use super::*;
use crate::{
    controller::creation::FirstPromptReceipt,
    reading::history::{HistoryStatus, projection::HistoryView},
    surface::tests::key,
};
use nsh_core::element::reactive::Runtime;
use octarium_sync::PoisonExt;

fn submitted() -> (
    Drafts,
    ScopeStamp,
    Signal<SessionsStore>,
    FirstPromptReceipt,
) {
    let key = key();
    let scope = ScopeStamp {
        request: 1,
        service: Some(octarium_api::ServiceId {
            backend: key.workspace.backend.clone(),
            epoch: 1,
        }),
        workspace: Some(key.workspace.clone()),
    };
    let drafts = Drafts::new();
    drafts.edit(&key.workspace, "hello".into());
    let (mailbox, inbox) = crate::controller::mailbox::channel();
    drafts
        .submit(
            scope.clone(),
            4,
            &mailbox,
            "hello".into(),
            Default::default(),
        )
        .unwrap();
    drafts
        .submit(
            scope.clone(),
            4,
            &mailbox,
            "hello".into(),
            Default::default(),
        )
        .unwrap();
    let creation = inbox.take_creation().unwrap();
    assert!(inbox.take_creation().is_none());
    assert_eq!(creation.workspace, key.workspace);
    let first = creation.first.unwrap();
    assert_eq!(first.text, "hello");
    assert_eq!(first.initial.name.as_deref(), Some("hello"));
    let receipt = first.receipt;
    let row = crate::reading::row::SessionRow::from_snapshot(
        &crate::controller::test_snapshot(&key),
        Default::default(),
        0,
    );
    (
        drafts,
        scope,
        signal(SessionsStore {
            rows: vec![row],
            created: Some((creation.submission, key)),
            creation_settled: creation.submission,
            ..Default::default()
        }),
        receipt,
    )
}

#[test]
fn delivery_waits_for_the_original_reading_and_attached_user_row() {
    let runtime = Runtime::default();
    let _enter = runtime.enter();
    let (drafts, scope, store, receipt) = submitted();
    let original = store.get().created;
    store.update(|s| s.created = Some((u64::MAX, key())));
    drafts.poll(&scope, store);
    assert_eq!(drafts.reading.get(), None);
    store.update(|s| s.created = original);
    drafts.poll(&scope, store);
    assert_eq!(drafts.reading.get(), Some(key()));
    *receipt.lock_or_recover() = Some(true);
    drafts.poll(&scope, store);
    assert!(drafts.busy.get());
    store.update(|s| {
        s.rows[0].transcript = crate::test_transcript::projected_with_roles(
            1,
            [octarium_domain::session::message::MessageRole::User],
        )
        .into();
    });
    drafts.poll(&scope, store);
    assert!(drafts.busy.get());
    store.update(|s| {
        s.history.insert(
            key(),
            HistoryView {
                initial_loading: false,
                status: HistoryStatus::from_paging(None, 1),
                join: octarium_ui_message::transcripts::HistoryJoin::NoBoundary,
                has_earlier: false,
                navigation: Default::default(),
            },
        );
    });
    drafts.poll(&scope, store);
    assert!(!drafts.busy.get());
    assert_eq!(drafts.reading.get(), None);
    assert_eq!(drafts.preferred.get(), Some(key()));
    assert!(!drafts.documents.borrow().contains_key(&key().workspace));
}

#[test]
fn failed_first_prompt_keeps_the_draft_even_if_creation_succeeded() {
    let runtime = Runtime::default();
    let _enter = runtime.enter();
    let (drafts, scope, store, receipt) = submitted();
    drafts.poll(&scope, store);
    *receipt.lock_or_recover() = Some(false);
    drafts.poll(&scope, store);
    assert!(drafts.editing.get());
    assert!(!drafts.busy.get());
    assert_eq!(drafts.preferred.get(), None);
    assert_eq!(drafts.documents.borrow()[&key().workspace].text, "hello");
}

#[test]
fn late_receipt_cannot_follow_or_clear_an_updated_document() {
    let runtime = Runtime::default();
    let _enter = runtime.enter();
    let (drafts, mut scope, store, receipt) = submitted();
    drafts.poll(&scope, store);
    drafts.switched();
    scope.request += 1;
    drafts.edit(&key().workspace, "second".into());
    *receipt.lock_or_recover() = Some(true);
    drafts.poll(&scope, store);
    assert_eq!(drafts.preferred.get(), None);
    assert_eq!(drafts.reading.get(), None);
    assert_eq!(drafts.documents.borrow()[&key().workspace].text, "second");
}

#[test]
fn attachment_only_prompt_freezes_file_content_and_retains_it_on_failure() {
    let runtime = Runtime::default();
    let _enter = runtime.enter();
    let (drafts, scope, store, receipt) = submitted();
    *receipt.lock_or_recover() = Some(false);
    drafts.poll(&scope, store);
    let workspace = key().workspace;
    drafts.edit(&workspace, String::new());
    drafts
        .documents
        .borrow_mut()
        .get_mut(&workspace)
        .unwrap()
        .entries
        .push(DraftAttachment {
            occurrence: 42,
            attachment: WorkspaceDraftAttachment::TextFile {
                name: "local.txt".into(),
                text: "local contents".into(),
            },
        });
    let (mailbox, inbox) = crate::controller::mailbox::channel();
    drafts
        .submit(
            scope.clone(),
            4,
            &mailbox,
            String::new(),
            Default::default(),
        )
        .unwrap();
    let first = inbox.take_creation().unwrap().first.unwrap();
    assert!(first.text.contains("local.txt"));
    assert!(first.text.contains("local contents"));
    *first.receipt.lock_or_recover() = Some(false);
    drafts.poll(&scope, store);
    assert_eq!(
        drafts.documents.borrow()[&workspace].entries[0].occurrence,
        42
    );
}

#[test]
fn image_and_model_are_sent_separately_from_the_caption() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use octarium_api::commands::{InitialModel, ModelChoice, SessionInitialState};
    let runtime = Runtime::default();
    let _enter = runtime.enter();
    let (drafts, scope, store, receipt) = submitted();
    *receipt.lock_or_recover() = Some(false);
    drafts.poll(&scope, store);
    let workspace = key().workspace;
    drafts
        .documents
        .borrow_mut()
        .get_mut(&workspace)
        .unwrap()
        .entries
        .push(DraftAttachment {
            occurrence: 1,
            attachment: WorkspaceDraftAttachment::Image {
                mime_type: "image/png".into(),
                data: STANDARD.encode(b"\x89PNG\r\n\x1a\n"),
                display_name: Some("sample.png".into()),
            },
        });
    let (mailbox, inbox) = crate::controller::mailbox::channel();
    let initial = SessionInitialState {
        agent: Some("local".into()),
        model: Some(InitialModel {
            identity: ModelChoice::new("p", "vision"),
            name: "Vision".into(),
            reasoning: false,
        }),
        ..Default::default()
    };
    drafts
        .submit(scope, 4, &mailbox, "hello".into(), initial)
        .unwrap();
    let first = inbox.take_creation().unwrap().first.unwrap();
    assert_eq!(first.initial.agent.as_deref(), Some("local"));
    assert_eq!(first.initial.model.unwrap().identity.id, "vision");
    assert_eq!(first.text, "hello");
    assert_eq!(first.images.len(), 1);
    assert_eq!(first.images[0].display_name.as_deref(), Some("sample.png"));
}

#[test]
fn queue_workspace_first_session_waits_for_matching_attached_scope_and_abandons_when_superseded() {
    let runtime = Runtime::default();
    let _enter = runtime.enter();
    let target = key().workspace;
    let service = octarium_api::ServiceId {
        backend: target.backend.clone(),
        epoch: 9,
    };
    let drafts = Drafts::new();
    let (mailbox, inbox) = crate::controller::mailbox::channel();
    let receipt = FirstPromptReceipt::default();
    let first = FirstSession {
        initial: Default::default(),
        text: "hello workspace".into(),
        images: Vec::new(),
        receipt: receipt.clone(),
    };
    drafts.queue_workspace_first_session(target.clone(), 12, first);

    // Older request keeps waiting.
    let stale_scope = ScopeStamp {
        request: 11,
        service: Some(service.clone()),
        workspace: Some(target.clone()),
    };
    assert_eq!(drafts.poll_workspace_creation(&stale_scope, &mailbox), None);
    assert!(inbox.take_creation().is_none());
    assert!(receipt.lock_or_recover().is_none());

    // Matching request still opening (service == None) keeps waiting.
    let opening_scope = ScopeStamp {
        request: 12,
        service: None,
        workspace: Some(target.clone()),
    };
    assert_eq!(
        drafts.poll_workspace_creation(&opening_scope, &mailbox),
        None
    );
    assert!(inbox.take_creation().is_none());
    assert!(receipt.lock_or_recover().is_none());

    // Attached matching scope submits FirstSession immediately.
    let attached_scope = ScopeStamp {
        request: 12,
        service: Some(service.clone()),
        workspace: Some(target.clone()),
    };
    assert_eq!(
        drafts.poll_workspace_creation(&attached_scope, &mailbox),
        None
    );
    let creation = inbox.take_creation().expect("first session submitted");
    assert_eq!(creation.workspace, target);
    assert_eq!(creation.first.unwrap().text, "hello workspace");
    assert!(drafts.busy.get());

    // Superseded queued workspace marks its receipt failed without submitting.
    let receipt2 = FirstPromptReceipt::default();
    let first2 = FirstSession {
        initial: Default::default(),
        text: "superseded".into(),
        images: Vec::new(),
        receipt: receipt2.clone(),
    };
    drafts.queue_workspace_first_session(target.clone(), 20, first2);
    let superseded_scope = ScopeStamp {
        request: 21,
        service: Some(service),
        workspace: Some(target),
    };
    assert_eq!(
        drafts.poll_workspace_creation(&superseded_scope, &mailbox),
        None
    );
    assert!(inbox.take_creation().is_none());
    assert_eq!(*receipt2.lock_or_recover(), Some(false));
}
