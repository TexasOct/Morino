//! Sessions: selection, primary substitution, cold restore and drag identity.
use std::any::Any;

use octarium_api::WorkspaceKey;
use octarium_ui_window::{
    dock::tiling::{Edge, LeafId},
    pane::PaneItem,
    placement::{ResourceIdentity, ResourcePlacementId},
    window::{
        close::{CloseHandle, CloseKind, ClosePromptItem},
        tab::{PollResult, Preparation, Tab, TabCloseBehavior, TabDragBehavior, TabHost, TabKind},
    },
};

use crate::nsh::window::tabs::{
    client,
    close::registered::{
        admit_session, confirms_session, session_host, session_requirement, session_selection,
        session_summary,
    },
    session, unsupported_close,
};

/// The built-in Sessions kind.
pub(super) struct Session;

impl TabKind for Session {
    fn id(&self) -> &'static str {
        octarium_ui_sessions::tab::KIND.id()
    }

    fn tab<'a>(
        &self,
        identity: &'a dyn Any,
        host: Option<Box<dyn Any>>,
    ) -> Option<Box<dyn Tab + 'a>> {
        octarium_ui_sessions::tab::KIND.tab(identity, host)
    }

    fn select(&self, host: &dyn TabHost, item: &PaneItem) {
        if let Some(state) = client(host) {
            session::select(state, item);
        }
    }

    fn owns_selection(&self) -> bool {
        true
    }

    fn primary(&self, host: &dyn TabHost, workspace: Option<&WorkspaceKey>) -> Option<PaneItem> {
        session::primary(client(host)?, workspace)
    }

    fn owns_primary(&self) -> bool {
        true
    }

    fn restore_selection(&self, host: &dyn TabHost, item: &PaneItem) -> bool {
        client(host).is_some_and(|state| session::restore_selection(state, item))
    }

    fn restore_host(&self, host: &dyn TabHost, item: &PaneItem, workspace: &WorkspaceKey) {
        if let Some(state) = client(host) {
            session::restore_host(state, item, workspace);
        }
    }

    fn blocks_navigation(&self, host: &dyn TabHost) -> bool {
        client(host).is_some_and(|state| {
            state
                .sessions_window()
                .hosts
                .with(|hosts| hosts.iter().any(|host| host.composer.composing().get()))
        })
    }

    fn drag(&self) -> Option<&dyn TabDragBehavior> {
        Some(&SESSION_DRAG)
    }

    fn close(&self) -> Option<&dyn TabCloseBehavior> {
        Some(&SESSION_CLOSE)
    }
}

static SESSION_DRAG: SessionDrag = SessionDrag;
static SESSION_CLOSE: SessionClose = SessionClose;

struct SessionDrag;

impl TabDragBehavior for SessionDrag {
    fn prepare(
        &self,
        _host: &dyn TabHost,
        _capture: &dyn Any,
        _target: LeafId,
        _edge: Option<Edge>,
        _index: Option<usize>,
    ) -> Preparation {
        Preparation::Ready
    }

    fn poll(&self, _host: &dyn TabHost, _pending: &dyn Any, _capture: &dyn Any) -> PollResult {
        PollResult::Ready
    }

    fn identity(
        &self,
        host: &dyn TabHost,
        item: &PaneItem,
        workspace: &WorkspaceKey,
    ) -> Option<ResourceIdentity> {
        // A session that cannot be observed now cannot be captured; the drop
        // must not move another resource instead.
        session::drag_identity(client(host)?, item, workspace)
    }
}

struct SessionClose;

impl TabCloseBehavior for SessionClose {
    fn requirement(&self, host: &dyn TabHost, item: &PaneItem) -> CloseKind {
        client(host).map_or(CloseKind::Direct, |state| session_requirement(state, item))
    }

    fn summary(&self, host: &dyn TabHost, pane: Option<&[PaneItem]>) -> Option<ClosePromptItem> {
        session_summary(client(host)?, pane)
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
        admit_session(connection, id, workspace, identity)
    }

    fn confirms(&self, host: &dyn TabHost, identity: &ResourceIdentity) -> bool {
        let Some(state) = client(host) else {
            return false;
        };
        state
            .model
            .with_untracked(|model| confirms_session(state, model, identity))
    }

    fn settle_selection(&self, host: &dyn TabHost, resource: &ResourcePlacementId) {
        if let Some(state) = client(host) {
            session_selection(state, resource);
        }
    }

    fn settle_host(&self, host: &dyn TabHost, resource: &ResourcePlacementId) {
        if let Some(state) = client(host) {
            session_host(state, resource);
        }
    }
}
