//! Open descriptors: what a provider offers the frame, with no business enum.

use std::rc::Rc;

use morino_ui_kit::design::dimension::{PANE_MIN_HEIGHT, WORKSPACE_MIN};

/// Where a panel may appear.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SurfaceSlot {
    Tiling,
    RightDrawer,
    MainPage,
}

/// How a panel's body is hosted.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MountMode {
    /// Rendered inside its pane card, following the tiling tree.
    Inline,
    /// Mounted once in the global flat retained layer, never reparented.
    RetainedLayer,
}

/// The width a drawer asks for at this viewport.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrawerWidthRange {
    pub default_width: f32,
    pub min_width: f32,
    pub max_width: f32,
}

impl DrawerWidthRange {
    pub fn new(default_width: f32, min_width: f32, max_width: f32) -> Self {
        Self {
            default_width,
            min_width,
            max_width,
        }
    }

    /// Clamp a requested width into this range.
    pub fn clamp(&self, width: f32) -> f32 {
        width.clamp(self.min_width, self.max_width)
    }
}

/// What a width policy may look at. It never sees the frame itself.
pub struct DrawerWidthContext {
    pub viewport_width: f32,
    pub has_maximized_leaf: bool,
    pub has_open_kind: Rc<dyn Fn(&'static str) -> bool>,
}

impl DrawerWidthContext {
    pub fn new(
        viewport_width: f32,
        has_maximized_leaf: bool,
        has_open_kind: impl Fn(&'static str) -> bool + 'static,
    ) -> Self {
        Self {
            viewport_width,
            has_maximized_leaf,
            has_open_kind: Rc::new(has_open_kind),
        }
    }
}

/// A drawer's width for one context.
pub type WidthPolicy = Rc<dyn Fn(&DrawerWidthContext) -> DrawerWidthRange>;

/// What a right-drawer panel declares.
#[derive(Clone)]
pub struct DrawerSpec {
    pub id: &'static str,
    pub title: morino_i18n::message::MessageRef,
    pub icon: &'static str,
    /// Segments and close aggregation sort by this.
    pub order: i32,
    pub width_policy: Option<WidthPolicy>,
}

impl DrawerSpec {
    pub fn new(
        id: &'static str,
        title: impl Into<morino_i18n::message::MessageRef>,
        icon: &'static str,
        order: i32,
    ) -> Self {
        Self {
            id,
            title: title.into(),
            icon,
            order,
            width_policy: None,
        }
    }

    pub fn with_width_policy(mut self, policy: WidthPolicy) -> Self {
        self.width_policy = Some(policy);
        self
    }

    pub fn width(&self, context: &DrawerWidthContext) -> DrawerWidthRange {
        match &self.width_policy {
            Some(policy) => policy(context),
            None => DrawerWidthRange::new(320.0, 240.0, 560.0),
        }
    }
}

/// Minimum spatial extent a tiling panel leaf requests before the stage folds
/// to a single visible pane.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaneSizeConstraints {
    pub min_width: f32,
    pub min_height: f32,
}

impl Default for PaneSizeConstraints {
    fn default() -> Self {
        Self {
            min_width: WORKSPACE_MIN,
            min_height: PANE_MIN_HEIGHT,
        }
    }
}

/// Everything the frame needs to know about one provider's panels.
#[derive(Clone)]
pub struct PanelDescriptor {
    pub kind: &'static str,
    pub slot: SurfaceSlot,
    pub mount_mode: MountMode,
    pub persisted: bool,
    pub requires_backend: bool,
    /// Whether this main page occludes retained native surfaces beneath the shell.
    pub occludes_native: bool,
    /// Close aggregation order: smaller first (session 10, terminal 20, file 30, other 100).
    pub close_order_weight: i32,
    /// Fallback panel when a tiling leaf would otherwise be empty (session).
    pub primary_candidate: bool,
    /// Whether open tiling panels of this kind appear in the workspace sidebar list.
    pub listed_in_sidebar: bool,
    /// Minimum width and height this panel requests when visible in a split tree.
    pub min_size: PaneSizeConstraints,
    pub label: Option<morino_i18n::message::MessageRef>,
    pub icon: Option<&'static str>,
    pub drawer: Option<DrawerSpec>,
}

impl PanelDescriptor {
    pub fn new(kind: &'static str, slot: SurfaceSlot, mount_mode: MountMode) -> Self {
        Self {
            kind,
            slot,
            mount_mode,
            persisted: false,
            requires_backend: false,
            occludes_native: false,
            close_order_weight: 100,
            primary_candidate: false,
            listed_in_sidebar: false,
            min_size: PaneSizeConstraints::default(),
            label: None,
            icon: None,
            drawer: None,
        }
    }

    pub fn with_launcher(
        mut self,
        label: impl Into<morino_i18n::message::MessageRef>,
        icon: &'static str,
    ) -> Self {
        self.label = Some(label.into());
        self.icon = Some(icon);
        self
    }

    pub fn persisted(mut self, persisted: bool) -> Self {
        self.persisted = persisted;
        self
    }

    pub fn requires_backend(mut self, requires_backend: bool) -> Self {
        self.requires_backend = requires_backend;
        self
    }

    pub fn close_order_weight(mut self, weight: i32) -> Self {
        self.close_order_weight = weight;
        self
    }

    pub fn primary_candidate(mut self, primary: bool) -> Self {
        self.primary_candidate = primary;
        self
    }

    pub fn listed_in_sidebar(mut self, listed: bool) -> Self {
        self.listed_in_sidebar = listed;
        self
    }

    pub fn with_drawer(mut self, drawer: DrawerSpec) -> Self {
        self.drawer = Some(drawer);
        self
    }

    pub fn occludes_native(mut self, occludes: bool) -> Self {
        self.occludes_native = occludes;
        self
    }

    pub fn with_icon(mut self, icon: &'static str) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn with_min_size(mut self, min_width: f32, min_height: f32) -> Self {
        self.min_size = PaneSizeConstraints {
            min_width: if min_width.is_finite() {
                min_width.max(0.0)
            } else {
                0.0
            },
            min_height: if min_height.is_finite() {
                min_height.max(0.0)
            } else {
                0.0
            },
        };
        self
    }
}
