//! The narrow host port for the Sessions tab: selection, primary substitution,
//! cold restore, drag identity and close admission. The window supplies facts
//! and actions; the feature owns the rules.
//!
//! This is the client boundary. It speaks the plugin identity types
//! ([`TabItem`], [`ResourceId`]) and never a window type of its own.

use std::rc::Rc;

use octarium_api::{ServiceId, SessionKey, WorkspaceKey};
use octarium_domain::workspace::{SessionTabLabel, SessionTabLabels};
use octarium_ui_window::{
    dock::tiling::LeafId,
    placement::ResourcePlacementId,
    plugin::{ResourceId, TabItem},
    window::{
        EventBus,
        close::{CloseHandle, CloseKind, ClosePromptItem},
        tab::SettlePhase,
    },
};

use crate::reading::row::SessionRow;

use super::SessionTabFacts;

/// Facts a session row carries into placement identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionRowFacts {
    pub incarnation: Option<u64>,
    pub generation: Option<u64>,
    pub revision: u64,
}

/// Window facts and actions the Sessions tab behavior needs.
pub trait SessionTabHost {
    fn session_known(&self, key: &SessionKey) -> bool;
    fn session_row(&self, key: &SessionKey) -> Option<SessionRowFacts>;
    fn authority_request(&self) -> u64;
    fn authority_service(&self) -> Option<ServiceId>;
    fn primary_session(&self) -> Option<SessionKey>;
    /// Select an already placed tab, including the unobserved-tab path.
    fn select_session_tab(&self, key: &SessionKey);
    /// Make the session (or nothing) the leaf's primary reading.
    fn set_primary_session(&self, key: Option<&SessionKey>);
    fn selected_host_present(&self) -> bool;
    /// Admit the session for a restored native host, restoring leaf focus.
    fn admit_preserving_active(&self, key: &SessionKey);
    /// The saved labels one workspace persisted, for a cold tab.
    fn saved_session_labels(&self, workspace: &WorkspaceKey) -> Option<Rc<SessionTabLabels>>;
    /// The facts one session tab merges: observed title, settings and saved label.
    fn session_tab_facts(
        &self,
        key: &SessionKey,
        cached: Option<&SessionTabLabel>,
    ) -> SessionTabFacts;
    /// The observed rows, for the activity tracker and the close summary.
    fn session_rows(&self) -> Vec<SessionRow>;
    /// Whether this session's tab was closed in `workspace`.
    fn dock_session_closed(&self, workspace: &WorkspaceKey, key: &SessionKey) -> bool;
    /// Whether a native session host still holds unretired input for `key`.
    fn session_host_retention_pending(&self, key: &SessionKey) -> bool;
    /// Close the native session host for `key` at `incarnation`.
    fn close_session_host(&self, key: &SessionKey, incarnation: Option<u64>);
    /// Active session-window state blocks navigation right now.
    fn blocks_navigation(&self) -> bool;
    /// What closing one session tab asks before the user is involved.
    fn close_requirement(&self, item: &TabItem) -> CloseKind;
    /// One structured row for a window or pane close summary.
    fn close_summary(&self, items: Option<&[TabItem]>) -> Option<ClosePromptItem>;
    /// Admit the backend close operation for one exact session resource.
    fn close_admit(
        &self,
        id: u64,
        workspace: &WorkspaceKey,
        resource: &ResourceId,
    ) -> Result<Option<CloseHandle>, String>;
    /// Re-check that the captured resource is still the one to close.
    fn close_confirms(&self, resource: &ResourceId) -> bool;
    /// Settle one stage of a session close.
    fn close_settle(&self, resource: &ResourcePlacementId, phase: SettlePhase);
    /// Create a new session from the add menu.
    fn create_session(&self);
}

/// Asks the window for its Sessions host.
pub struct HostAsk {
    /// The leaf the caller acts in; the host is scoped to it.
    pub leaf: LeafId,
}

/// The window's Sessions host, answered on the event bus.
pub fn window(bus: &EventBus, leaf: Option<LeafId>) -> Option<Rc<dyn SessionTabHost>> {
    bus.ask::<HostAsk, Rc<dyn SessionTabHost>>(&HostAsk {
        leaf: leaf.unwrap_or(LeafId(0)),
    })
}

pub fn select<H: SessionTabHost + ?Sized>(host: &H, item: &TabItem) {
    if let Some(key) = crate::window::identity::key(item) {
        host.select_session_tab(key);
    }
}

pub fn primary<H: SessionTabHost + ?Sized>(
    host: &H,
    workspace: Option<&WorkspaceKey>,
) -> Option<TabItem> {
    let key = host.primary_session()?;
    if workspace.is_some_and(|workspace| &key.workspace != workspace) {
        return None;
    }
    Some(crate::window::identity::item(&key))
}

pub fn restore_selection<H: SessionTabHost + ?Sized>(host: &H, item: &TabItem) -> bool {
    let Some(key) = crate::window::identity::key(item) else {
        return false;
    };
    host.set_primary_session(host.session_known(key).then_some(key));
    true
}

pub fn restore_host<H: SessionTabHost + ?Sized>(host: &H, item: &TabItem, _: &WorkspaceKey) {
    let Some(key) = crate::window::identity::key(item) else {
        return;
    };
    if !host.session_known(key) || host.selected_host_present() {
        return;
    }
    host.admit_preserving_active(key);
}

/// The exact resource identity of one observed session row.
pub fn resource_identity<H: SessionTabHost + ?Sized>(
    host: &H,
    key: &SessionKey,
) -> Option<ResourceId> {
    let row = host.session_row(key)?;
    Some(crate::window::identity::resource(
        &crate::window::identity::SessionIdentity {
            key: key.clone(),
            authority_request: host.authority_request(),
            service: host.authority_service(),
            incarnation: row.incarnation,
            generation: row.generation,
            revision: row.revision,
        },
    ))
}

pub fn drag_identity<H: SessionTabHost + ?Sized>(
    host: &H,
    item: &TabItem,
    workspace: &WorkspaceKey,
) -> Option<ResourceId> {
    let key = crate::window::identity::key(item)?;
    if &key.workspace != workspace {
        return None;
    }
    resource_identity(host, key)
}
