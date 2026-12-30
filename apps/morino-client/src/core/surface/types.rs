//! Projected surface DTOs, view state, and headless provider stubs.

use std::collections::HashMap;

use morino_ui_surface::{
    frame::close::CloseDecision,
    plugin::{MountMode, PanelDescriptor, PanelInstance, PanelProvider, ResourceKey, SurfaceSlot},
};
use nsh_core::prelude::{IntoElement, JsObject};

pub(super) enum CloseCommand {
    RequestPanel(String),
    RequestWindow(String),
    Confirm,
    Decide(CloseDecision),
    Cancel,
}

pub(super) struct HeadlessPanelInstance;

impl PanelInstance for HeadlessPanelInstance {
    fn mount(&self) -> nsh_core::prelude::AnyElement {
        nsh_core::prelude::view().into_element()
    }
}

pub(super) struct HeadlessProvider {
    pub(super) kind: &'static str,
}

impl PanelProvider for HeadlessProvider {
    fn descriptor(&self) -> PanelDescriptor {
        PanelDescriptor::new(self.kind, SurfaceSlot::Tiling, MountMode::Inline)
    }

    fn instantiate(
        &self,
        _resource: ResourceKey,
        _host: morino_ui_surface::plugin::HostBridge,
    ) -> Box<dyn PanelInstance> {
        Box::new(HeadlessPanelInstance)
    }
}

/// One node in the projected surface tiling tree.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub(crate) struct CoreSurfaceNode {
    pub kind: String,
    pub id: String,
    pub axis: Option<String>,
    pub ratio: Option<f64>,
    pub tab_ids: Vec<String>,
    pub active_tab_id: Option<String>,
    pub first: Vec<CoreSurfaceNode>,
    pub second: Vec<CoreSurfaceNode>,
}

/// One `+` add-menu entry projected from registered Rust panel providers.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct CoreAddMenuEntry {
    pub id: String,
    pub panel_kind: String,
    pub section: String,
    pub order: u32,
    pub icon_kind: String,
    pub icon: String,
    pub label: String,
    pub disabled: bool,
}

/// One tab context-menu entry projected from the panel instance.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct CoreTabMenuEntry {
    pub id: String,
    pub icon: String,
    pub label: String,
    pub disabled: bool,
}

/// One open panel projected from the shared surface core.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub(crate) struct CoreSurfacePanel {
    pub id: String,
    pub kind: String,
    pub resource_key: String,
    pub title: String,
    pub icon: String,
    pub workspace_key: Option<String>,
    pub mount_mode: String,
    pub dirty: bool,
    pub status: String,
    pub native_chrome: bool,
    pub inline_editor_active: bool,
    pub tab_menu_entries: Vec<CoreTabMenuEntry>,
}

/// One stage projected from the shared surface core.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub(crate) struct CoreSurfaceStage {
    pub id: String,
    pub root: CoreSurfaceNode,
    pub active_leaf_id: String,
    pub maximized_leaf_id: Option<String>,
}

/// Complete layout/focus projection for the TSX frontend.
#[derive(Clone, Debug, Default, PartialEq, JsObject)]
pub(crate) struct CoreSurfaceSnapshot {
    pub revision: u64,
    pub ok: bool,
    pub stages: Vec<CoreSurfaceStage>,
    pub active_stage_id: String,
    pub panels: Vec<CoreSurfacePanel>,
    pub focused_leaf_id: String,
    pub active_drawer_id: String,
    pub active_workspace_key: Option<String>,
    pub main_page_id: Option<String>,
    pub maximized_leaf_id: Option<String>,
    pub last_panel_id: Option<String>,
    pub close: CoreCloseSnapshot,
    pub add_menu_entries: Vec<CoreAddMenuEntry>,
}

/// One prompt row rendered from the shared close queue.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub(crate) struct CoreClosePromptItem {
    pub label: String,
    pub weight: i32,
}

/// One in-flight close entry from the shared close queue.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub(crate) struct CoreCloseEntry {
    pub id: String,
    pub panel_id: String,
    pub resource_key: String,
    pub kind: String,
    pub weight: i32,
    pub phase: String,
    pub needs_decision: bool,
    pub remove_panel: bool,
    pub title: String,
    pub detail: Option<String>,
    pub confirm_label: String,
    pub cancel_label: String,
    pub items: Vec<CoreClosePromptItem>,
}

/// Complete close-custody projection for the TSX frontend.
#[derive(Clone, Debug, Default, PartialEq, JsObject)]
pub(crate) struct CoreCloseSnapshot {
    pub pending: bool,
    pub awaiting: bool,
    pub needs_decision: bool,
    pub title: String,
    pub detail: Option<String>,
    pub confirm_label: String,
    pub cancel_label: String,
    pub items: Vec<CoreClosePromptItem>,
    pub entries: Vec<CoreCloseEntry>,
}

pub(super) struct SurfaceViewState {
    pub(super) next_seq: u64,
    pub(super) panels: HashMap<ResourceKey, CoreSurfacePanel>,
    pub(super) order: Vec<ResourceKey>,
    pub(super) active_workspace: Option<String>,
    pub(super) active_drawer_id: String,
    pub(super) main_page_id: Option<String>,
    pub(super) revision: u64,
    pub(super) last_panel_id: Option<String>,
    pub(super) ok: bool,
    pub(super) add_menu_entries: Vec<CoreAddMenuEntry>,
}

impl Default for SurfaceViewState {
    fn default() -> Self {
        Self {
            next_seq: 2,
            panels: HashMap::new(),
            order: Vec::new(),
            active_workspace: None,
            active_drawer_id: "files-drawer".to_owned(),
            main_page_id: None,
            revision: 0,
            last_panel_id: None,
            ok: true,
            add_menu_entries: Vec::new(),
        }
    }
}

pub(super) fn leaf_text(id: u64) -> String {
    format!("leaf-{}", id + 1)
}

pub(super) fn stage_text(id: u64) -> String {
    format!("stage-{}", id + 1)
}

pub(super) fn parse_leaf(text: &str) -> Option<u64> {
    text.strip_prefix("leaf-")?
        .parse::<u64>()
        .ok()?
        .checked_sub(1)
}

pub(super) fn parse_stage(text: &str) -> Option<u64> {
    text.strip_prefix("stage-")?
        .parse::<u64>()
        .ok()?
        .checked_sub(1)
}
