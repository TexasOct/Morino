//! Retained window/view state. Layouts read this owner; changing width never
//! creates another draft, connection, permission responder or command observer.
//!
//! The app half lives here: workspace/session selection, the published
//! model, created-session navigation and the worker polling cadence. The
//! composer half is `octarium_ui_sessions::composer::state::Composer`, reached
//! through the window-owned session host registry. Leaf selection chooses a
//! retained host; placement never substitutes another native editor.

#![allow(
    dead_code,
    reason = "view-state helpers consumed once the composer is wired"
)]
pub(crate) mod closing;
pub(crate) mod states;
pub(crate) mod tab_ext;
pub(crate) use states::{FeatureStates, feature_states};
pub(crate) mod drag;
pub(in crate::nsh) mod first_send;
pub(crate) mod focus;
pub(in crate::nsh) mod host_settings;
pub(crate) mod kinds;
mod lifecycle;
pub(crate) mod tabs;
#[cfg(test)]
pub(in crate::nsh) use lifecycle::install_client_features as install_client_features_for_test;
pub(in crate::nsh) mod model;
pub(crate) mod pane;
mod persistence;
pub(crate) mod rename;
pub(super) mod tab_activity;
mod workspace;
use octarium_ui_sessions::window::agent_selection as agent;

#[cfg(test)]
pub(in crate::nsh) mod tests;

use std::{cell::Cell, rc::Rc, time::Duration};

use model::{Model, Status};
use nsh_core::{
    element::reactive::{Owner, create_root},
    prelude::*,
};
use octarium_api::SessionKey;
/// Focus target persisted with the window layout. UI emits this value; only
/// window/persistence writes it into the layout document.
pub(crate) use octarium_domain::workspace::FocusTarget;

#[cfg(test)]
use octarium_ui_sessions::controller::AgentIntent;
pub(in crate::nsh) use octarium_ui_store as presentation_contract;
use octarium_ui_window::dock::tiling::{LeafId, Tiling};
use octarium_ui_workspace::selection::{SelectionPublication, WorkspaceSelection};
pub(crate) use workspace::DraftProjectAdd;

use self::{closing::CloseQueue, pane::placement::Placements};
use crate::runtime::{Connection, snapshot::WorkspaceRow};
pub(in crate::nsh) use octarium_ui_workspace::runtime::{
    DraftSettingsReceipt, DraftSettingsResult,
};
pub(in crate::nsh) mod draft_checkout {
    pub(in crate::nsh) use octarium_ui_workspace::runtime::{
        DraftWorktreeReceipt as Receipt, WorktreeBranch as Branch, WorktreeSource as Source,
    };
}
pub(in crate::nsh) use octarium_ui_sessions::controller::creation::{
    FirstPromptReceipt, FirstSession,
};
pub(in crate::nsh) use octarium_ui_workspace::controller as workspace_order;

pub(in crate::nsh) type FilesHandle =
    octarium_ui_files::runtime::FilesHandle<crate::RemoteWorkspace>;
pub(in crate::nsh) type SessionsHandle = octarium_ui_sessions::runtime::SessionsHandle;
pub(in crate::nsh) type TerminalHandle =
    octarium_ui_terminal::binding::TerminalHandle<crate::RemoteWorkspace>;
pub(crate) type TerminalBinding =
    octarium_ui_terminal::binding::Binding<std::sync::Arc<crate::RemoteWorkspace>>;

pub(in crate::nsh) use crate::runtime::{DAEMON_DISCONNECTED, ProfileChange, WorkspaceHandle};

/// Window-owned feedback sink; the UI host supplies the concrete toast.
pub(crate) type LinkFeedback =
    Rc<dyn Fn(octarium_i18n::message::UiText, octarium_ui_theme::design::FeedbackLevel)>;

type ShellCopy = ReadSignal<Rc<std::cell::RefCell<octarium_i18n::I18n>>>;
type ReadingRenderer = Rc<dyn Fn(&octarium_i18n::message::UiText) -> String>;
type LayoutCheckpoint = Rc<std::cell::RefCell<Option<Rc<dyn Fn(bool) -> Result<(), String>>>>>;
type RestoreObservedLayout = Rc<std::cell::RefCell<Option<Rc<dyn Fn(&ViewState)>>>>;

/// Explicit shell destination. Backend model selection never changes this.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Page {
    #[default]
    Workspace,
    LocalDraft,
}

#[derive(Clone)]
pub(crate) struct ViewState {
    owner: Owner,
    draft_visit: Signal<u64>,
    tab_activity: Signal<tab_activity::Ledger>,
    explicit_workspace_navigation: Signal<bool>,
    /// The app's shell copy, set before any session host exists so authored
    /// composer status reaches the native editor in the locale in effect.
    copy: Rc<Cell<Option<ShellCopy>>>,
    drag_activation: Rc<std::cell::RefCell<Option<drag::Activation>>>,
    /// The window-level feedback sink, installed by the app's notification
    /// host so plugins can report failures without naming the shell.
    feedback: Rc<std::cell::RefCell<Option<LinkFeedback>>>,
    workspace_selection: Signal<WorkspaceSelection>,
    agent_selection: Signal<agent::Selection>,
    selection_revision: Signal<u64>,
    agent_awaiting: Signal<Option<u64>>,
    /// Explicit "new session" submissions and the one the App awaits.
    session_awaiting: Signal<Option<u64>>,
    leaves: Signal<Vec<LeafState>>,
    layout_checkpoint: LayoutCheckpoint,
    restore_observed_layout: RestoreObservedLayout,
    /// The window's one event bus: features ask, this window answers.
    /// The shell's navigation overlay, handed over when the layout is built.
    navigation_overlay: Rc<std::cell::RefCell<Option<Signal<bool>>>>,
    project_registration: Rc<std::cell::RefCell<Option<workspace::ProjectRegistration>>>,
    leaf_owner: Owner,
    leaf_index: usize,
    routed: bool,
    close_jobs: closing::Jobs,
    naming_fields: rename::Fields,
    pub(crate) model: Signal<Model>,
    pub(crate) selected_workspace: Memo<Option<octarium_api::WorkspaceKey>>,
    pub(crate) page: Signal<Page>,
    pub(crate) draft_project: Signal<
        Option<(
            u64,
            octarium_api::ServiceId,
            octarium_domain::workspace::ProjectId,
        )>,
    >,
    /// The local draft composer is the only other navigation-blocking owner.
    pub(crate) draft_composing: Signal<bool>,
    /// Workspace lights from the same ledger, so done and error decay on read.
    pub(crate) workspace_status: Signal<
        std::collections::HashMap<
            octarium_api::WorkspaceKey,
            octarium_ui_theme::style::StatusLight,
        >,
    >,
    pub(crate) tab_foreground: Signal<bool>,
    pub(crate) tab_foreground_revision: Signal<u64>,
    pub(crate) selected: Signal<Option<SessionKey>>,
    /// A file activation was reserved and is waiting for its placement ack.
    pub(crate) files_activating: Signal<bool>,
    /// Presentation pin: the leaf shows its primary reading, not a native-body
    /// tab. The Pane derives the primary item from the registered kind.
    pub(crate) primary_surface: Signal<bool>,
    pub(crate) dock_drag: drag::Coordinator,
    /// The plugin kernel installed into this window, filled once the window
    /// value exists. Empty means no plugin has mounted yet.
    pub(crate) window: Rc<std::cell::OnceCell<octarium_ui_window::plugin::WindowHost>>,
    pub(crate) connection: Option<Rc<Connection>>,
    pub(crate) topology: Signal<Tiling>,
    /// The leaf currently maximized over the dock, if any. A client mechanism:
    /// no kind is named here.
    pub(crate) maximized_leaf: Signal<Option<LeafId>>,
    pub(crate) placements: Signal<Placements>,
    /// Default tab hydration never resurrects an explicitly closed logical tab.
    pub(in crate::nsh) closed_tabs: Signal<
        Vec<(
            octarium_api::WorkspaceKey,
            octarium_ui_window::plugin::TabItem,
        )>,
    >,
    pub(crate) naming: Signal<Option<rename::Naming>>,
    pub(crate) closes: Signal<CloseQueue>,
    pub(crate) close_decisions: Signal<Vec<u64>>,
    pub(crate) window_close: octarium_ui_window::window::close::WindowClose,
    /// Retained focus-return targets; populated once by each flat pane card.
    pub(crate) leaf_focus: Signal<std::collections::HashMap<LeafId, ElementRef>>,
    pub(crate) content_focus: focus::Registry,
    pub(crate) focused_content: Signal<
        Option<(
            octarium_api::WorkspaceKey,
            octarium_domain::workspace::LayoutFocus,
        )>,
    >,
    pub(in crate::nsh) presentation: Rc<std::cell::OnceCell<octarium_ui_store::ClientStore>>,
    pub(in crate::nsh) layout_preferences_error: Signal<Option<String>>,
    pub(crate) bus: std::rc::Rc<octarium_ui_window::window::EventBus>,
    #[cfg(test)]
    pub(in crate::nsh) fixture_editors: Rc<
        std::cell::RefCell<
            std::collections::HashMap<
                octarium_api::WorkspaceKey,
                octarium_ui_files::editor::Editor,
            >,
        >,
    >,
}

impl ViewState {
    /// Install the sink plugins report user-visible failures through.
    pub(crate) fn set_link_feedback(&self, feedback: LinkFeedback) {
        *self.feedback.borrow_mut() = Some(feedback);
    }

    /// Report one user-visible failure through the installed sink.
    pub(crate) fn report_feedback(
        &self,
        message: octarium_i18n::message::UiText,
        level: octarium_ui_theme::design::FeedbackLevel,
    ) {
        if let Some(feedback) = self.feedback.borrow().as_ref() {
            feedback(message, level);
        }
    }
}

/// Only leaf-local handles live in this registry: no connection, poller or
/// recursive ViewState ownership is duplicated by opening a split.
#[derive(Clone)]
struct LeafState {
    selected: Signal<Option<SessionKey>>,
    primary_surface: Signal<bool>,
    selection_revision: Signal<u64>,
    agent_selection: Signal<agent::Selection>,
    agent_awaiting: Signal<Option<u64>>,
    session_awaiting: Signal<Option<u64>>,
}
