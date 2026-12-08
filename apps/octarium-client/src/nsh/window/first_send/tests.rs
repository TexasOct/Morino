use std::sync::Arc;

use nsh_core::element::reactive::Runtime;
use octarium_api::ServiceId;
use octarium_domain::{
    TimelineItem,
    session::message::{ContentBlock, MessageRole, NormalizedMessage},
};
use octarium_ui_message::{
    groups::ActivityGroups,
    input::{TranscriptRead, TranscriptRevision},
    locale::SessionLocale,
    presentation::Presentation,
    rows,
    transcripts::HistoryJoin,
};

use super::*;
use crate::nsh::{
    ui::pages::workspace::workspace_visible,
    window::tests::session_hosts::{fixture_key, row},
};
use octarium_ui_sessions::reading::history::projection::HistoryView;

pub(super) fn baseline() -> HistoryView {
    HistoryView {
        initial_loading: false,
        status: octarium_ui_sessions::reading::history::HistoryStatus {
            load: octarium_ui_sessions::reading::history::HistoryLoad::NotLoaded,
            stale: false,
            pages: 0,
            has_older: false,
            has_newer: false,
            cached_bytes: 0,
            cache_revision: 0,
            reader_revision: 1,
        },
        join: HistoryJoin::NoBoundary,
        has_earlier: false,
        navigation: Default::default(),
    }
}

pub(super) fn user_transcript() -> Arc<Vec<rows::TranscriptRow>> {
    let timeline = [TimelineItem::HistoryMessage(NormalizedMessage::new(
        MessageRole::User,
        vec![ContentBlock::Text("First prompt".into())],
        serde_json::Value::Null,
    ))];
    let mut presentation = Presentation::default();
    presentation.update_read(
        TranscriptRead::new(
            &timeline,
            None,
            false,
            &Default::default(),
            &Default::default(),
            TranscriptRevision::Canonical(1),
            TranscriptRevision::NoStream,
            None,
            None,
            &[],
            None,
        ),
        |_, _| true,
    );
    let mut groups = ActivityGroups::default();
    groups.rebuild(&presentation.rows, |_| false);
    Arc::new(rows::project(
        rows::next_namespace(),
        &groups,
        &SessionLocale::new(Default::default()),
        None,
    ))
}

#[test]
fn first_send_waits_for_delivery_and_a_readable_user_row_in_the_target() {
    assert_first_send_visibility(false);
    assert_first_send_visibility(true);
}

fn assert_first_send_visibility(animate: bool) {
    let clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let _clock = clock.enter();
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, state) = create_root(ViewState::fixture_unavailable);
    let key = fixture_key("new-session");
    let other = fixture_key("unrelated-session");
    let receipt = FirstPromptReceipt::default();
    let (_, visible) = create_root(|| workspace_visible(&state, signal(false)));
    state.page.set(Page::Workspace);
    state.model.update(|model| {
        model.status = Status::Observing;
        model.request = 1;
        model.selected = Some(key.workspace.clone());
        model.service = Some(ServiceId {
            backend: key.workspace.backend.clone(),
            epoch: 1,
        });
    });
    state.start_first_send(receipt.clone(), animate);
    let unrelated_receipt = FirstPromptReceipt::default();
    assert!(!state.first_send_owns_navigation(&unrelated_receipt));
    state.first_send_creating(&unrelated_receipt, 1);
    assert!(
        !state
            .model
            .with(|model| state.first_send_waiting_for_session(model))
    );
    state.first_send_creating(&receipt, 1);

    // Publish the new tab, but no detail, in an independent batch.
    batch(|| {
        state
            .model
            .update(|model| model.sessions.push(row(key.clone(), 1)));
        state.selected.set(Some(key.clone()));
        state.primary_surface.set(true);
        state.first_send_followed(1, key.clone(), Some(1));
        state.poll_first_send();
    });
    assert!(!visible.get());
    assert_eq!(
        state.model.with(|m| state.first_send_reading(m)),
        Some(key.clone())
    );

    assert_eq!(state.first_send_header_leaf(), Some(state.leaf_id()));
    state.selected.set(Some(other.clone()));
    assert_eq!(state.first_send_header_leaf(), None);
    state.selected.set(Some(key.clone()));
    state
        .model
        .update(|model| model.sessions[0].incarnation = Some(2));
    assert_eq!(state.first_send_header_leaf(), None);
    assert!(
        state
            .model
            .with(|model| state.first_send_reading(model))
            .is_none()
    );
    state
        .model
        .update(|model| model.sessions[0].incarnation = Some(1));

    // Delivery and a user row for another session do not make this tab ready.
    *receipt.lock_or_recover() = Some(true);
    batch(|| {
        state.model.update(|model| {
            let mut other_row = row(other.clone(), 1);
            other_row.transcript = user_transcript();
            model.sessions.push(other_row);
            model.history.insert(other, baseline());
        });
        state.poll_first_send();
    });
    assert!(!visible.get());

    batch(|| {
        state.model.update(|model| {
            model.history.insert(key.clone(), baseline());
        });
        state.poll_first_send();
    });
    assert!(
        !visible.get(),
        "an empty baseline must not reveal the session"
    );

    // The presentation must not detach a marked text owner, even after the
    // target transcript becomes ready.
    state.draft_composing.set(true);
    batch(|| {
        state
            .model
            .update(|model| model.sessions[0].transcript = user_transcript());
        state.poll_first_send();
    });
    assert!(!visible.get());
    state.draft_composing.set(false);
    state.poll_first_send();
    if animate {
        assert!(
            !visible.get(),
            "fast delivery must not cut the dock motion short"
        );
        clock.advance_to(clock.now() + FIRST_SEND_DOCK_TIME);
        state.poll_first_send();
    }
    assert!(visible.get());
    assert!(state.model.with(|m| state.first_send_reading(m)).is_none());
    owner.dispose();
}

#[test]
fn choosing_the_destination_workspace_releases_the_handoff_without_following_a_late_receipt() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, state) = create_root(ViewState::fixture_unavailable);
    let key = fixture_key("late-session");
    state.page.set(Page::Workspace);
    state.model.update(|model| {
        model.status = Status::Observing;
        model.request = 7;
        model.selected = Some(key.workspace.clone());
        model.service = Some(ServiceId {
            backend: key.workspace.backend.clone(),
            epoch: 1,
        });
    });
    let receipt = FirstPromptReceipt::default();
    state.start_first_send(receipt.clone(), false);
    state.session_awaiting.set(Some(3));
    state.first_send_creating(&receipt, 3);
    assert!(state.first_send_held());

    state.select_workspace(key.workspace.clone());
    assert!(!state.first_send_held());
    assert!(
        state.first_send_pending(),
        "navigation must not settle the send"
    );
    assert_eq!(state.session_awaiting.get(), None);
    assert_eq!(state.model.with(|model| model.request), 7);

    let mut next = state.model.get();
    next.created = Some((3, key.clone()));
    next.sessions.push(row(key, 1));
    batch(|| {
        state.publish_accepted_model(next);
        state.poll_first_send();
    });
    assert_eq!(state.selected.get(), None);
    assert!(
        state
            .model
            .with(|model| state.first_send_reading(model))
            .is_none()
    );

    *receipt.lock_or_recover() = Some(true);
    state.poll_first_send();
    assert!(!state.first_send_pending());
    assert_eq!(*receipt.lock_or_recover(), Some(true));
    owner.dispose();
}

#[test]
fn confirmed_delivery_does_not_hold_the_draft_indefinitely_without_a_listed_session() {
    let clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let _clock = clock.enter();
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, state) = create_root(ViewState::fixture_unavailable);
    let key = fixture_key("delayed-session");
    state.page.set(Page::Workspace);
    state.model.update(|model| {
        model.status = Status::Observing;
        model.request = 1;
        model.selected = Some(key.workspace.clone());
        model.service = Some(ServiceId {
            backend: key.workspace.backend.clone(),
            epoch: 1,
        });
    });
    let receipt = FirstPromptReceipt::default();
    state.start_first_send(receipt.clone(), false);
    state.session_awaiting.set(Some(1));
    state.first_send_creating(&receipt, 1);
    *receipt.lock_or_recover() = Some(true);
    state.poll_first_send();
    assert!(state.first_send_held());
    clock.advance_to(clock.now() + READING_GRACE);
    state.poll_first_send();
    assert!(!state.first_send_held());
    assert_eq!(state.session_awaiting.get(), None);
    assert_eq!(*receipt.lock_or_recover(), Some(true));
    owner.dispose();
}
