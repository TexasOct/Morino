//! Terminals: selection and the native host a restored binding admits.
use std::any::Any;

use octarium_api::WorkspaceKey;
use octarium_ui_window::{
    pane::PaneItem,
    placement::ResourceIdentity,
    window::{
        close::{CloseHandle, CloseKind, ClosePromptItem},
        tab::{Tab, TabCloseBehavior, TabHost, TabKind},
    },
};

use crate::nsh::window::{
    pane::projection::Pane,
    tabs::{
        client,
        close::registered::{
            admit_terminal, confirms_terminal, terminal_requirement, terminal_summary,
        },
        drag as drag_behavior, restore, unsupported_close,
    },
};

/// The built-in Terminals kind.
pub(super) struct Terminal;

impl TabKind for Terminal {
    fn id(&self) -> &'static str {
        octarium_ui_terminal::view::KIND.id()
    }

    fn tab<'a>(
        &self,
        identity: &'a dyn Any,
        host: Option<Box<dyn Any>>,
    ) -> Option<Box<dyn Tab + 'a>> {
        octarium_ui_terminal::view::KIND.tab(identity, host)
    }

    fn native_body(&self) -> Option<&'static str> {
        octarium_ui_terminal::view::KIND.native_body()
    }

    fn select(&self, host: &dyn TabHost, item: &PaneItem) {
        let Some(state) = client(host) else {
            return;
        };
        let Some(request) = item.as_terminal() else {
            return;
        };
        let pane = Pane::new(state);
        if let Some(next) = pane.plan_navigation(item.clone()) {
            pane.publish_navigation(next);
            pane.launch_idle_terminal(request);
            state.request_terminal_focus(request);
        }
    }

    fn owns_selection(&self) -> bool {
        true
    }

    fn restore_host(&self, host: &dyn TabHost, item: &PaneItem, workspace: &WorkspaceKey) {
        if let Some(state) = client(host) {
            restore::terminal_host(state, item, workspace);
        }
    }

    fn after_drop(&self, host: &dyn TabHost, item: &PaneItem) {
        if let Some(state) = client(host) {
            drag_behavior::activate_terminal(state, item);
        }
    }

    fn blocks_navigation(&self, host: &dyn TabHost) -> bool {
        client(host).is_some_and(|state| state.terminal_window().mounts.composing().get())
    }

    fn close(&self) -> Option<&dyn TabCloseBehavior> {
        Some(&TERMINAL_CLOSE)
    }
}

static TERMINAL_CLOSE: TerminalClose = TerminalClose;

struct TerminalClose;

impl TabCloseBehavior for TerminalClose {
    fn requirement(&self, host: &dyn TabHost, item: &PaneItem) -> CloseKind {
        client(host).map_or(CloseKind::Direct, |state| terminal_requirement(state, item))
    }

    fn summary(&self, host: &dyn TabHost, pane: Option<&[PaneItem]>) -> Option<ClosePromptItem> {
        terminal_summary(client(host)?, pane)
    }

    fn admit(
        &self,
        host: &dyn TabHost,
        id: u64,
        workspace: &WorkspaceKey,
        identity: &ResourceIdentity,
    ) -> Result<Option<CloseHandle>, String> {
        let state = client(host).ok_or_else(unsupported_close)?;
        let connection = state.connection.as_ref().ok_or_else(unsupported_close)?;
        admit_terminal(connection, id, workspace, identity)
    }

    fn confirms(&self, host: &dyn TabHost, identity: &ResourceIdentity) -> bool {
        let Some(state) = client(host) else {
            return false;
        };
        state
            .model
            .with_untracked(|model| confirms_terminal(state, model, identity))
    }

    fn checkpoint(&self) -> bool {
        true
    }
}
