//! Advance the first Session only after the draft's new workspace is observed.
use std::sync::{Arc, Mutex};

use octarium_api::{ServiceId, WorkspaceKey};
use octarium_domain::workspace::ProjectId;
use octarium_i18n::message::{MessageId, UiText};
use octarium_ui_surface::window::close::ClosePromptItem;

use crate::controller::creation::FirstSession;

pub type RegistrationReceipt = Arc<Mutex<Option<Result<(WorkspaceKey, ProjectId), String>>>>;

pub fn close_summary(
    first_prompt_pending: bool,
    creation_pending: impl FnOnce() -> bool,
) -> Option<ClosePromptItem> {
    (first_prompt_pending || creation_pending()).then(|| ClosePromptItem {
        icon: "loader-circle",
        label: UiText::message(MessageId::WindowCloseWorkspacePending),
        danger: false,
    })
}

#[derive(Clone)]
pub enum Creation {
    Registering {
        request: u64,
        service: ServiceId,
        receipt: RegistrationReceipt,
        first: FirstSession,
    },
    Opening {
        request: u64,
        key: WorkspaceKey,
        first: FirstSession,
    },
}

pub fn admit_registered_workspace(
    draft_page_active: bool,
    owns_navigation: impl FnOnce() -> bool,
    navigation_blocked: impl FnOnce() -> bool,
) -> Result<(), String> {
    if !draft_page_active || !owns_navigation() || navigation_blocked() {
        return Err("The workspace was created, but the composer is no longer active".into());
    }
    Ok(())
}

pub enum WorkspaceOpen {
    Abandon,
    Wait,
    CreateSession,
}

pub fn after_selection(
    current: bool,
    opening: bool,
    observing: bool,
    owns_navigation: impl FnOnce() -> bool,
) -> WorkspaceOpen {
    if !current || !owns_navigation() || (!opening && !observing) {
        WorkspaceOpen::Abandon
    } else if observing {
        WorkspaceOpen::CreateSession
    } else {
        WorkspaceOpen::Wait
    }
}
