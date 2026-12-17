//! Client-facing commands and the small values they carry.

use octarium_i18n::message::UiText;
use octarium_ui_kit::design::FeedbackLevel;

use crate::{
    frame::{LeafId, SplitAxis},
    plugin::{ResourceKey, descriptor::SurfaceSlot},
};

/// Where an opened panel goes relative to the active leaf.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlacementHint {
    ActivePane,
    Companion,
    SplitRight,
    SplitDown,
    ReuseOrActive,
}

/// A modal the client should show on the plugin's behalf.
#[derive(Clone, Debug, PartialEq)]
pub struct ModalRequest {
    pub title: UiText,
    pub detail: Option<UiText>,
    pub confirm_label: Option<UiText>,
    pub cancel_label: Option<UiText>,
}

impl ModalRequest {
    pub fn new(title: UiText) -> Self {
        Self {
            title,
            detail: None,
            confirm_label: None,
            cancel_label: None,
        }
    }
}

/// A strong, serializable intent from a plugin to the client.
///
/// The enum is the whole plugin-to-client vocabulary: a feature never gets a
/// pointer to the window or to the global model.
#[derive(Clone, Debug, PartialEq)]
pub enum HostCommand {
    OpenPanel {
        slot: SurfaceSlot,
        resource: ResourceKey,
        placement: PlacementHint,
    },
    SendToPanel {
        resource: ResourceKey,
        action: String,
        payload: serde_json::Value,
    },
    FocusPanel(ResourceKey),
    /// Content inside the pane gained focus; the frame's generic boundary
    /// asks the optional window focus hook before activating the leaf.
    ContentFocus(ResourceKey),
    ClosePanel(ResourceKey),
    SplitLeaf {
        leaf: LeafId,
        axis: SplitAxis,
    },
    ToggleMaximizeLeaf(LeafId),
    TuckLeaf(LeafId),
    RestoreTucked(ResourceKey),
    CloseOtherPanels(ResourceKey),
    CloseLeaf(LeafId),
    FocusLeaf(LeafId),
    InvokeAddMenu {
        kind: &'static str,
        id: &'static str,
        leaf: LeafId,
    },
    ResizeSplit {
        index: usize,
        ratio: f32,
    },
    ResetSplit(usize),
    FlipSplitAxis(usize),
    SwapSplitChildren(usize),
    EqualizeSplits,
    BeginTabDrag(ResourceKey),
    UpdateTabDrag([f32; 2]),
    FinishTabDrag,
    CancelTabDrag,
    ShowDrawer(&'static str),
    CloseDrawer,
    /// Completes a deferred drawer close once its slide-out transition finishes.
    FinishCloseDrawer,
    ResizeDrawer(f32),
    ToggleMaximizeSelf,
    CloseSelf,
    SwitchWorkspace(String),
    ShowToast {
        message: UiText,
        level: FeedbackLevel,
    },
    RequestModal(ModalRequest),
}
