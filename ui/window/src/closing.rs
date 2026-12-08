//! Window-retained close captures, queue types, and close-prompt copy helpers.

use crate::dock::tiling::LeafId;
pub use crate::window::close::{
    CloseCopy, CloseDecision, CloseDialogEntry, CloseKind, ClosePhase, ClosePrompt, CloseSource,
    close_dialog, close_presenter,
};
use octarium_api::{ServiceId, WorkspaceKey};
use octarium_i18n::message::{MessageId, UiText};

use crate::{
    pane::PaneItem,
    placement::{ResourceIdentity, ResourcePlacementId},
};

pub type CloseQueue = crate::window::close::CloseQueue<CloseCapture>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloseCapture {
    pub leaf: LeafId,
    pub workspace: Option<WorkspaceKey>,
    pub request: u64,
    pub service: Option<ServiceId>,
    pub resources: Vec<(PaneItem, ResourceIdentity)>,
    /// Whole-dock close also owns parked resources from other workspaces.
    /// Backend must independently prepare/revalidate these exact identities.
    pub background: Vec<ResourcePlacementId>,
    pub whole_leaf: bool,
}

/// Origin of a window-level close request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowCloseKind {
    CloseWindow,
    /// Close the client only: the local service and its terminals keep running.
    QuitApp,
    /// Quit the client and stop the local service it launched.
    QuitService,
}

impl WindowCloseKind {
    pub fn prompt(self) -> ClosePrompt {
        let (title, detail, action) = match self {
            Self::CloseWindow => (
                MessageId::WindowConfirmCloseTitle,
                MessageId::WindowConfirmCloseDetail,
                MessageId::WindowConfirmCloseAction,
            ),
            Self::QuitApp => (
                MessageId::WindowConfirmQuitTitle,
                MessageId::WindowConfirmQuitDetail,
                MessageId::WindowConfirmQuitAction,
            ),
            Self::QuitService => (
                MessageId::WindowConfirmQuitServiceTitle,
                MessageId::WindowConfirmQuitServiceDetail,
                MessageId::WindowConfirmQuitServiceAction,
            ),
        };
        ClosePrompt::new(UiText::message(title), UiText::message(detail))
            .with_confirm_label(UiText::message(action))
    }
}
