//! Read-only contexts one plugin call receives.
//!
//! Every context carries the same three window services plus the facts of
//! this call. A plugin never receives the window itself, a store table or a
//! handle table.

use std::rc::Rc;

use nsh_core::prelude::{Memo, ReadSignal, Signal};
use octarium_api::WorkspaceKey;
use octarium_ui_plugin_wire::HostFacts;

use crate::{
    dock::{
        tabs::DockCopy,
        tiling::{LeafId, Projection},
    },
    placement::Placements,
    window::EventBus,
};

use super::{TabItem, WindowCommands};

/// The window's shell copy, for a plugin that renders localized text.
pub type TabCopy = ReadSignal<Rc<std::cell::RefCell<octarium_i18n::I18n>>>;

/// The window services shared by every plugin call.
#[derive(Clone, Copy)]
pub struct TabCx<'a> {
    pub host: HostFacts<'a>,
    /// The window bus, shareable with retained view callbacks.
    pub bus: &'a Rc<EventBus>,
    /// The window command port, shareable with retained view callbacks.
    pub commands: &'a Rc<dyn WindowCommands>,
    /// The shell copy, when the window has attached one.
    pub copy: Option<TabCopy>,
    /// This tab's activity light, when the window tracks one.
    pub status: Option<Memo<octarium_ui_theme::style::StatusLight>>,
}

impl<'a> TabCx<'a> {
    pub fn new(
        host: HostFacts<'a>,
        bus: &'a Rc<EventBus>,
        commands: &'a Rc<dyn WindowCommands>,
    ) -> Self {
        Self {
            host,
            bus,
            commands,
            copy: None,
            status: None,
        }
    }

    /// Attach the shell copy for this call.
    pub fn with_copy(mut self, copy: Option<TabCopy>) -> Self {
        self.copy = copy;
        self
    }

    /// Attach this tab's activity light for this call.
    pub fn with_status(
        mut self,
        status: Option<Memo<octarium_ui_theme::style::StatusLight>>,
    ) -> Self {
        self.status = status;
        self
    }

    /// The bus, cloned for a callback that outlives this call.
    pub fn bus(&self) -> Rc<EventBus> {
        self.bus.clone()
    }

    /// The command port, cloned for a callback that outlives this call.
    pub fn commands(&self) -> Rc<dyn WindowCommands> {
        self.commands.clone()
    }
}

/// A command addressed to one tab, in one leaf when one is known.
#[derive(Clone, Copy)]
pub struct CommandCx<'a> {
    pub tab: TabCx<'a>,
    pub leaf: Option<LeafId>,
}

/// A close question, scoped to the workspace the close runs in.
#[derive(Clone, Copy)]
pub struct CloseCx<'a> {
    pub tab: TabCx<'a>,
    pub workspace: &'a WorkspaceKey,
}

/// A drag question, scoped to the workspace and leaf the drag started from.
#[derive(Clone, Copy)]
pub struct DragCx<'a> {
    pub tab: TabCx<'a>,
    pub workspace: &'a WorkspaceKey,
    pub leaf: LeafId,
}

/// A menu build, with the shell copy the menu renders in.
#[derive(Clone)]
pub struct MenuCx<'a> {
    pub tab: TabCx<'a>,
    pub leaf: Option<LeafId>,
    pub copy: Option<DockCopy>,
}

/// A save request for one tab.
#[derive(Clone, Copy)]
pub struct SaveCx<'a> {
    pub tab: TabCx<'a>,
}

/// A restore request for one saved tab.
#[derive(Clone, Copy)]
pub struct RestoreCx<'a> {
    pub tab: TabCx<'a>,
    pub workspace: &'a WorkspaceKey,
}

/// An observation request after a model refresh.
#[derive(Clone, Copy)]
pub struct ObserveCx<'a> {
    pub tab: TabCx<'a>,
}

/// A body build for one tab.
///
/// Besides the call's own facts, a body may read the display facts every
/// native view shares: geometry, placements, visibility, surface and layout
/// density. Feature-specific state stays in the feature's own plugin.
#[derive(Clone)]
pub struct BodyCx<'a> {
    pub tab: TabCx<'a>,
    pub item: &'a TabItem,
    pub leaf: Option<LeafId>,
    pub copy: DockCopy,
    pub interactive: bool,
    pub facts: octarium_ui_plugin_wire::FrameFacts<'a>,
    /// The Dock's current geometry, when the host has one.
    pub projection: Option<Memo<Projection>>,
    /// The window's placements, when the host has them.
    pub placements: Option<Signal<Placements>>,
    /// Whether the selected workspace's content is visible.
    pub workspace_visible: Option<Memo<bool>>,
    /// Whether the content header is visible.
    pub header_visible: Option<Memo<bool>>,
    /// The content font family.
    pub family: Option<Memo<String>>,
    /// Whether this leaf holds the primary surface.
    pub primary_surface: bool,
    /// Whether the window is in its compact layout.
    pub compact: bool,
}
