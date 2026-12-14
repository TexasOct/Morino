//! The right drawer: segments from the catalog, width from the active spec,
//! and the docked / overlay / bottom-sheet presentation.

use octarium_i18n::message::MessageId;

use crate::{
    frame::state::DrawerState,
    plugin::{DrawerSpec, DrawerWidthContext, DrawerWidthRange, PluginRegistry},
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
pub const DOCK_THRESHOLD: f32 = 960.0;

impl DrawerStage {
    pub fn build(
        registry: &PluginRegistry,
        state: &DrawerState,
        viewport_width: f32,
        compact: bool,
        maximized: bool,
    ) -> Self {
        let mode = if compact {
            DrawerLayoutMode::BottomSheet
        } else if viewport_width >= DOCK_THRESHOLD {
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
        let active_spec = state.active.and_then(|id| registry.drawer(id));
        let (width, min_width, max_width) = active_spec
            .map(|spec| drawer_geometry(&spec, state, viewport_width, mode, maximized))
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

    pub fn segment(&self, id: &str) -> Option<&DrawerSegment> {
        self.segments.iter().find(|segment| segment.id == id)
    }
}

fn drawer_geometry(
    spec: &DrawerSpec,
    state: &DrawerState,
    viewport_width: f32,
    mode: DrawerLayoutMode,
    maximized: bool,
) -> (f32, f32, f32) {
    let active = state.active;
    let has_open_kind = move |kind: &'static str| active == Some(kind);
    let context = DrawerWidthContext::new(viewport_width, maximized, has_open_kind);
    let range: DrawerWidthRange = spec.width(&context);
    let min_w = range.min_width;
    let max_w = if mode == DrawerLayoutMode::Docked {
        range
            .max_width
            .min((viewport_width - octarium_ui_kit::design::dimension::WORKSPACE_MIN).max(min_w))
    } else {
        range.max_width
    };
    let requested = state.width.unwrap_or(range.default_width);
    let width = range.clamp(requested).clamp(min_w, max_w);
    (width, min_w, max_w)
}
