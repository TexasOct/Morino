//! Client-facing commands and the small values they carry.

use std::borrow::Cow;

use morino_i18n::message::UiText;
use morino_ui_kit::design::FeedbackLevel;
use serde_json::Value;

use crate::{
    frame::{LeafId, SplitAxis, SplitEdge, StageId},
    plugin::{ResourceKey, descriptor::SurfaceSlot},
};

/// Where an opened panel goes relative to the active leaf.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlacementHint {
    ActivePane,
    NewStage,
    Companion,
    SplitRight,
    SplitDown,
    Leaf(LeafId),
    AppendToStage,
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
        payload: Value,
    },
    FocusPanel(ResourceKey),
    /// Content inside the pane gained focus; the frame's generic boundary
    /// asks the optional window focus hook before activating the leaf.
    ContentFocus(ResourceKey),
    ClosePanel(ResourceKey),
    /// Remove a panel whose backend resource was already closed elsewhere,
    /// without invoking `begin_close` or showing a confirmation prompt.
    RetirePanel(ResourceKey),
    /// Atomically remove multiple panels whose backend resources are already
    /// gone, without invoking `begin_close` or prompting.
    RetirePanels(Vec<ResourceKey>),
    SplitLeaf {
        leaf: LeafId,
        axis: SplitAxis,
    },
    ToggleMaximizeLeaf(LeafId),
    RestoreTucked(ResourceKey),
    ActivateStage(StageId),
    FocusStageLeaf {
        stage: StageId,
        leaf: LeafId,
    },
    CombineIntoSplit {
        source: ResourceKey,
        target: ResourceKey,
        edge: SplitEdge,
    },
    DetachLeafToStage(LeafId),
    DetachLeafToStageNear {
        leaf: LeafId,
        target_stage: StageId,
        after: bool,
    },
    ReorderStages {
        stage: StageId,
        to_index: usize,
    },
    SwapStageLeaves {
        stage: StageId,
        first: LeafId,
        second: LeafId,
    },
    ReorderSplitLeaf {
        stage: StageId,
        source: LeafId,
        target: LeafId,
        after: bool,
    },
    CloseOtherPanels(ResourceKey),
    CloseLeaf(LeafId),
    FocusLeaf(LeafId),
    InvokeAddMenu {
        kind: &'static str,
        id: Cow<'static, str>,
        placement: PlacementHint,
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
    RequestReconnect,
}

impl HostCommand {
    /// Commands emitted by background sync reconciliation rather than direct user
    /// navigation; they must not dismiss overlay drawers or sidebars.
    pub fn is_background_sync(&self) -> bool {
        matches!(self, Self::RetirePanel(_) | Self::RetirePanels(_))
    }
}
