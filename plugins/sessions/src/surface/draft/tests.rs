use crate::message::transcripts::HistoryJoin;
use morino_api::ServiceId;
use morino_domain::session::message::MessageRole;
use morino_sync::PoisonExt;
use nsh_core::element::reactive::Runtime;

use super::*;
use crate::{
    controller::creation::FirstPromptReceipt,
    reading::{
        history::{HistoryStatus, projection::HistoryView},
        row::SessionRow,
    },
    surface::tests::key,
};

fn submitted() -> (
    Drafts,
    ScopeStamp,
    Signal<SessionsStore>,
    FirstPromptReceipt,
) {
    let key = key();
    let scope = ScopeStamp {
        request: 1,
        service: Some(ServiceId {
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
    let row = SessionRow::from_snapshot(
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

fn user_transcript(namespace: u64) -> Vec<crate::message::rows::TranscriptRow> {
    use crate::message::{
        groups::ActivityGroups,
        input::{TranscriptRead, TranscriptRevision},
        locale::SessionLocale,
        presentation::Presentation,
        rows,
    };
    use morino_domain::{
        ConversationState, TimelineItem,
        session::message::{ContentBlock, NormalizedMessage},
    };
    let mut state = ConversationState::default();
    state
        .timeline
        .push(TimelineItem::HistoryMessage(NormalizedMessage::new(
            MessageRole::User,
            vec![ContentBlock::Text("Synthetic reading 0".to_owned())],
            serde_json::Value::Null,
        )));
    let mut presentation = Presentation::default();
    let read = TranscriptRead::new(
        &state.timeline,
        state.streaming.as_ref(),
        state.streaming_hidden,
        &state.phase,
        &state.activities,
        TranscriptRevision::Canonical(1),
        TranscriptRevision::NoStream,
        None,
        None,
        &[],
        state.work_started_at,
    );
    presentation.update_read(read, |_, _| true);
    let mut groups = ActivityGroups::default();
    groups.rebuild(&presentation.rows, |_| false);
    rows::project(
        namespace,
        &groups,
        &SessionLocale::new(Default::default()),
        None,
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
        s.rows[0].transcript = user_transcript(1).into();
    });
    drafts.poll(&scope, store);
    assert!(drafts.busy.get());
    store.update(|s| {
        s.history.insert(
            key(),
            HistoryView {
                initial_loading: false,
                status: HistoryStatus::from_paging(None, 1),
                join: HistoryJoin::NoBoundary,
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
    use morino_api::commands::{InitialModel, ModelChoice, SessionInitialState};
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
