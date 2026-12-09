//! Tab behavior for the Sessions kind: selection, primary substitution, cold
//! restore and drag identity. The window supplies facts and actions; the
//! feature owns the rules.

use std::rc::Rc;

use octarium_api::{ServiceId, SessionKey, WorkspaceKey};
use octarium_domain::workspace::{SessionTabLabel, SessionTabLabels};
use octarium_ui_window::{pane::PaneItem, placement::ResourceIdentity};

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
}

pub fn select<H: SessionTabHost + ?Sized>(host: &H, item: &PaneItem) {
    if let Some(key) = item.as_session() {
        host.select_session_tab(key);
    }
}

pub fn primary<H: SessionTabHost + ?Sized>(
    host: &H,
    workspace: Option<&WorkspaceKey>,
) -> Option<PaneItem> {
    let key = host.primary_session()?;
    if workspace.is_some_and(|workspace| &key.workspace != workspace) {
        return None;
    }
    Some(PaneItem::session(key))
}

pub fn restore_selection<H: SessionTabHost + ?Sized>(host: &H, item: &PaneItem) -> bool {
    let Some(key) = item.as_session() else {
        return false;
    };
    host.set_primary_session(host.session_known(key).then_some(key));
    true
}

pub fn restore_host<H: SessionTabHost + ?Sized>(host: &H, item: &PaneItem, _: &WorkspaceKey) {
    let Some(key) = item.as_session() else {
        return;
    };
    if !host.session_known(key) || host.selected_host_present() {
        return;
    }
    host.admit_preserving_active(key);
}

pub fn drag_identity<H: SessionTabHost + ?Sized>(
    host: &H,
    ops: &octarium_ui_window::window::tab::TabOps,
    item: &PaneItem,
    workspace: &WorkspaceKey,
) -> Option<ResourceIdentity> {
    let key = item.as_session()?;
    if &key.workspace != workspace {
        return None;
    }
    let row = crate::store::row(&ops.stores, key)?;
    Some(ResourceIdentity::Session {
        authority_request: host.authority_request(),
        key: key.clone(),
        service: host.authority_service(),
        incarnation: row.incarnation,
        generation: row.generation,
        revision: row.revision,
    })
}
