//! The right drawer: segments from the catalog, width from the active spec,
//! and the docked / overlay / bottom-sheet presentation.

use octarium_i18n::message::MessageId;

use crate::{
    frame::state::DrawerState,
    plugin::{DrawerWidthContext, DrawerWidthRange, PluginRegistry},
};

/// How the drawer is presented at this viewport.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DrawerLayoutMode {
    /// Wide: the drawer takes layout width beside the tiling stage.
    Docked,
    /// Narrow: the drawer floats over the stage with a scrim.
    Overlay,
    /// Compact: a bottom sheet.
    BottomSheet,
}

impl DrawerLayoutMode {
    pub fn is_overlay(self) -> bool {
        self != Self::Docked
    }
}

/// One top segment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DrawerSegment {
    pub id: &'static str,
    pub title: MessageId,
    pub icon: &'static str,
    pub order: i32,
    pub active: bool,
}

/// A computed drawer view for one frame.
#[derive(Clone, Debug, PartialEq)]
pub struct DrawerStage {
    pub mode: DrawerLayoutMode,
    pub segments: Vec<DrawerSegment>,
    pub visible: bool,
    /// True while the drawer is playing its slide-out exit transition before
    /// its mounted instances are disposed.
    pub closing: bool,
    pub width: f32,
    pub min_width: f32,
    pub max_width: f32,
    pub reveal_fraction: f32,
}

/// Below this width the drawer overlays instead of docking.
pub const DOCK_THRESHOLD: f32 = octarium_ui_kit::design::breakpoint::DRAWER_DOCK;

impl DrawerStage {
    pub fn build(
        registry: &PluginRegistry,
        state: &DrawerState,
        viewport_width: f32,
        compact: bool,
        maximized: bool,
    ) -> Self {
        Self::build_with_tree_min(
            registry,
            state,
            viewport_width,
            octarium_ui_kit::design::dimension::WORKSPACE_MIN,
            compact,
            maximized,
        )
    }

    pub fn build_with_tree_min(
        registry: &PluginRegistry,
        state: &DrawerState,
        viewport_width: f32,
        tree_min_width: f32,
        compact: bool,
        maximized: bool,
    ) -> Self {
        let viewport_width = if viewport_width.is_finite() {
            viewport_width.max(0.0)
        } else {
            0.0
        };
        let tree_min_width = if tree_min_width.is_finite() {
            tree_min_width.max(0.0)
        } else {
            0.0
        };
        let active_spec = state.active.and_then(|id| registry.drawer(id));
        let active_range = active_spec.as_ref().map(|spec| {
            let active = state.active;
            let has_open_kind = move |kind: &'static str| active == Some(kind);
            let context = DrawerWidthContext::new(viewport_width, maximized, has_open_kind);
            spec.width(&context)
        });
        let gap = crate::frame::state::DIVIDER_GAP;
        let can_fit_docked = active_range
            .is_none_or(|range| viewport_width + 0.01 >= tree_min_width + gap + range.min_width);
        let mode = if !compact && viewport_width >= DOCK_THRESHOLD && can_fit_docked {
            DrawerLayoutMode::Docked
        } else {
            DrawerLayoutMode::Overlay
        };
        let segments = registry
            .drawers()
            .into_iter()
            .map(|drawer| DrawerSegment {
                active: state.active == Some(drawer.id),
                id: drawer.id,
                title: drawer.title,
                icon: drawer.icon,
                order: drawer.order,
            })
            .collect();
        let (width, min_width, max_width) = active_range
            .map(|range| {
                drawer_geometry(range, state, viewport_width, tree_min_width, mode, compact)
            })
            .unwrap_or((0.0, 0.0, 0.0));
        let visible = state.active.is_some()
            && !state.closing
            && match mode {
                DrawerLayoutMode::Docked => state.docked_open,
                DrawerLayoutMode::Overlay | DrawerLayoutMode::BottomSheet => state.overlay_open,
            };
        let closing = state.active.is_some() && state.closing;
        Self {
            mode,
            segments,
            visible,
            closing,
            width,
            min_width,
            max_width,
            reveal_fraction: state.reveal.clamp(0.0, 1.0),
        }
    }

    /// True while the drawer surface should remain mounted (either open or
    /// sliding out during a close transition).
    pub fn is_mounted(&self) -> bool {
        self.visible || self.closing
    }

    /// Width after the transition reveal is applied.
    pub fn effective_width(&self) -> f32 {
        self.width * self.reveal_fraction
    }

    /// Stage width reserved for the docked drawer including the 6pt card gutter.
    /// Returns `0.0` when hidden or presented as an overlay/bottom sheet.
    pub fn occupied_width(&self) -> f32 {
        if self.visible && !self.mode.is_overlay() {
            (self.width + crate::frame::state::DIVIDER_GAP) * self.reveal_fraction
        } else {
            0.0
        }
    }

    pub fn segment(&self, id: &str) -> Option<&DrawerSegment> {
        self.segments.iter().find(|segment| segment.id == id)
    }
}

fn drawer_geometry(
    range: DrawerWidthRange,
    state: &DrawerState,
    viewport_width: f32,
    tree_min_width: f32,
    mode: DrawerLayoutMode,
    compact: bool,
) -> (f32, f32, f32) {
    if compact && mode == DrawerLayoutMode::Overlay && viewport_width > 0.0 {
        let cap = (viewport_width * 0.88).min(360.0);
        let min_w = range.min_width.min(cap);
        let max_w = cap;
        let requested = state.width.unwrap_or(cap);
        let width = requested.clamp(min_w, max_w).min(viewport_width);
        return (width, min_w, max_w);
    }
    let min_w = range.min_width;
    let max_w = if mode == DrawerLayoutMode::Docked {
        let available =
            (viewport_width - tree_min_width - crate::frame::state::DIVIDER_GAP).max(min_w);
        range.max_width.min(available)
    } else if viewport_width > 0.0 {
        range.max_width.min(viewport_width.max(min_w))
    } else {
        range.max_width
    };
    let requested = state.width.unwrap_or(range.default_width);
    let mut width = range.clamp(requested).clamp(min_w, max_w);
    if mode.is_overlay() && viewport_width > 0.0 {
        width = width.min(viewport_width);
    }
    (width, min_w, max_w)
}
