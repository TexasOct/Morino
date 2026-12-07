//! Generic window close behavior registration descriptor.

use octarium_api::WorkspaceKey;
use octarium_ui_surface::window::close::{CloseHandle, CloseKind, CloseOrder, ClosePromptItem};

use crate::{
    pane::PaneItem,
    placement::{ResourceIdentity, ResourcePlacementId},
};

/// Function pointer that admits a backend close operation for a resource.
pub type CloseAdmit<Conn> =
    fn(&Conn, u64, &WorkspaceKey, &ResourceIdentity) -> Result<Option<CloseHandle>, String>;

/// A kind's consent, summary and execution share registration, not state.
pub struct CloseBehavior<View, Conn, Model> {
    pub requirement: fn(&View, &PaneItem) -> CloseKind,
    pub summary: fn(&View, Option<&[PaneItem]>) -> Option<ClosePromptItem>,
    pub admit: CloseAdmit<Conn>,
    pub confirms: fn(&View, &Model, &ResourceIdentity) -> bool,
    pub settle_selection: Option<fn(&View, &ResourcePlacementId)>,
    pub settle_host: Option<fn(&View, &ResourcePlacementId)>,
    pub order: CloseOrder,
    pub checkpoint: bool,
}
