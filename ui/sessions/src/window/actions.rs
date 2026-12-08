//! Session actions admitted against the accepted workspace publication.
use std::sync::atomic::{AtomicU64, Ordering};

use nsh_core::prelude::Signal;
use octarium_api::{ErrorCode, SessionKey, WorkspaceKey};
use octarium_ui_message::navigation::{Navigation, NavigationIntent};

use crate::{
    controller::{CreatedSession, creation::FirstSession, mailbox::HistoryRequest},
    reading::history::HistoryDemand,
    reading::row::SessionRow,
    reading::transcript::{HistoryTrigger, ReadingSource},
    runtime::SessionsHandle,
};

use super::{FollowCreation, SessionsWindowState};

fn navigation_intent(namespace: u64, action: Navigation) -> NavigationIntent {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NavigationIntent {
        namespace,
        sequence: NEXT.fetch_add(1, Ordering::Relaxed),
        action,
    }
}

pub fn navigate_messages(
    sessions: &SessionsHandle,
    request: u64,
    source: &ReadingSource,
    action: Navigation,
) -> Result<(), String> {
    let Some(namespace) = source.2 else {
        return Ok(());
    };
    sessions.mailbox().navigate_messages(
        request,
        source.0.clone(),
        navigation_intent(namespace, action),
    )
}

pub fn request_history(
    sessions: Option<&SessionsHandle>,
    current_request: u64,
    request: u64,
    source: &ReadingSource,
    demand: HistoryDemand,
    trigger: HistoryTrigger,
) -> Result<(), ErrorCode> {
    if current_request != request {
        return Err(ErrorCode::StaleGeneration);
    }
    let sessions = sessions.ok_or(ErrorCode::Closed)?;
    let intent = match trigger {
        HistoryTrigger::ViewportFill => None,
        HistoryTrigger::Reader => source
            .2
            .map(|namespace| navigation_intent(namespace, Navigation::Follow(false))),
    };
    let direction = match demand {
        HistoryDemand::Tail => HistoryRequest::Tail,
        HistoryDemand::Older => HistoryRequest::Older,
        HistoryDemand::Newer => HistoryRequest::Newer,
    };
    sessions
        .mailbox()
        .request_history_direction(request, source.0.clone(), intent, direction)
}

pub struct CreationStatus {
    pub connected: bool,
    pub has_workspace: bool,
    pub has_service: bool,
    pub creating: bool,
    pub archived_project: bool,
}

impl CreationStatus {
    pub fn unavailable(self) -> bool {
        !self.connected
            || !self.has_workspace
            || !self.has_service
            || self.creating
            || self.archived_project
    }
}

pub fn create_session(
    sessions: &SessionsHandle,
    workspace: WorkspaceKey,
    awaiting: Signal<Option<u64>>,
    first: Option<FirstSession>,
    first_admitted: impl FnOnce(&crate::controller::creation::FirstPromptReceipt, u64),
) -> Result<(), String> {
    let receipt = first.as_ref().map(|first| first.receipt.clone());
    let submission = sessions.mailbox().try_create(workspace, first)?;
    awaiting.set(Some(submission));
    if let Some(receipt) = receipt {
        first_admitted(&receipt, submission);
    }
    Ok(())
}

impl SessionsWindowState {
    pub fn follow_created_session(
        &self,
        awaiting: Signal<Option<u64>>,
        observation: FollowCreation<'_, '_>,
        admit: impl FnOnce(&SessionKey) -> bool,
        followed: impl FnOnce(u64, &SessionRow),
        abandon: impl FnOnce(),
    ) {
        use crate::window::first_prompt::CreationFollow;
        let submission = observation.submission;
        match self.follow_creation(observation) {
            CreationFollow::Ready(row) => {
                awaiting.set(None);
                if admit(&row.key) {
                    followed(submission, row);
                }
            }
            CreationFollow::Abandon => abandon(),
            CreationFollow::Settled => awaiting.set(None),
            CreationFollow::Waiting => {}
        }
    }
}

pub fn reconcile_selection(
    rows: &[SessionRow],
    selected: Signal<Option<SessionKey>>,
    revision: Signal<u64>,
) {
    if selected.with(|key| {
        key.as_ref()
            .is_some_and(|key| !rows.iter().any(|session| &session.key == key))
    }) {
        revision.update(|revision| *revision += 1);
        selected.set(None);
    }
}

pub fn dispatch_created_sessions(
    selection: Signal<crate::window::agent_selection::Selection>,
    created: &[CreatedSession],
    primary_surface: bool,
    can_navigate_leaf: impl FnOnce() -> bool,
    destination: impl FnOnce(&mut crate::window::agent_selection::Selection) -> Option<SessionKey>,
    admit: impl FnOnce(&SessionKey),
) {
    selection.update(|selection| {
        selection.observe(created.to_vec());
        if !primary_surface {
            selection.pending = None;
            selection.created = None;
        }
    });
    if !can_navigate_leaf() {
        selection.set(crate::window::agent_selection::Selection::default());
        return;
    }
    let mut next = selection.get_untracked();
    let target = destination(&mut next);
    selection.set(next);
    if let Some(target) = target {
        // A settled receipt gets one attempt to place its tab.
        admit(&target);
        selection.update(|selection| selection.commit(&target));
    }
}
