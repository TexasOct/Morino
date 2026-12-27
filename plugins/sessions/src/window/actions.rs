//! Session actions admitted against the accepted workspace publication.
use std::sync::atomic::{AtomicU64, Ordering};

use crate::message::navigation::{Navigation, NavigationIntent};
use morino_api::{ErrorCode, WorkspaceKey};
use nsh_core::prelude::Signal;

use crate::{
    controller::{
        creation::{FirstPromptReceipt, FirstSession},
        mailbox::HistoryRequest,
    },
    reading::history::{HistoryDemand, HistoryTrigger, ReadingSource},
    plugin::SessionsHandle,
};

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

pub fn create_session(
    sessions: &SessionsHandle,
    workspace: WorkspaceKey,
    awaiting: Signal<Option<u64>>,
    first: Option<FirstSession>,
    first_admitted: impl FnOnce(&FirstPromptReceipt, u64),
) -> Result<(), String> {
    let receipt = first.as_ref().map(|first| first.receipt.clone());
    let submission = sessions.mailbox().try_create(workspace, first)?;
    awaiting.set(Some(submission));
    if let Some(receipt) = receipt {
        first_admitted(&receipt, submission);
    }
    Ok(())
}
