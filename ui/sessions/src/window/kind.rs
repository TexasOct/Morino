//! The Sessions Dock kind, published by its feature crate.
//!
//! The window hands the kind a typed host on demand; this crate owns what a
//! session tab selects, restores, saves, observes and closes.
use std::any::Any;
use std::rc::Rc;

use nsh_core::prelude::Memo;
use octarium_api::{SessionKey, WorkspaceKey};
use octarium_domain::workspace::{SessionTabLabel, SessionTabLabels, WorkspacePanelPayload};
use octarium_ui_theme::style::StatusLight;
use octarium_ui_window::dock::tabs::DockCopy;
use octarium_ui_window::{
    pane::PaneItem,
    placement::{ResourceIdentity, ResourcePlacementId},
    window::{
        close::{CloseHandle, CloseKind, ClosePromptItem},
        reconcile::Observed,
        tab::{
            PollResult, Preparation, SettlePhase, Tab, TabCloseBehavior, TabDragBehavior, TabHost,
            TabKind, UNSUPPORTED_TAB, UnopenedFiles,
        },
    },
};

use crate::{
    reading::row::SessionRow,
    window::tab::{
        KIND_ID, SessionTabFacts, SessionTabHost, build_tab,
        saved::{SavedTabRestore, restore_saved_tab},
        session_drag_identity, session_primary, session_restore_host, session_restore_selection,
        session_select,
    },
};

/// Window facts and actions the Sessions tab kind needs.
pub trait SessionKindHost: SessionTabHost {
    fn menu_create_blocked(&self) -> bool;
    fn create_session(&self);
    /// This tab's presentation facts, as the feature crate defines them.
    fn presentation(
        &self,
        item: &PaneItem,
        status: Option<Memo<StatusLight>>,
        copy: Option<DockCopy>,
    ) -> Option<Box<dyn Any>>;
    fn blocks_navigation(&self) -> bool;
    fn saved_session_labels(&self, workspace: &WorkspaceKey) -> Option<Rc<SessionTabLabels>>;
    fn session_tab_facts(
        &self,
        key: &SessionKey,
        cached: Option<&SessionTabLabel>,
    ) -> SessionTabFacts;
    fn session_rows(&self) -> Vec<SessionRow>;
    fn dock_session_closed(&self, workspace: &WorkspaceKey, key: &SessionKey) -> bool;
    fn session_host_retention_pending(&self, key: &SessionKey) -> bool;
    fn close_session_host(&self, key: &SessionKey, incarnation: Option<u64>);
    fn session_close_requirement(&self, item: &PaneItem) -> CloseKind;
    fn session_close_summary(&self, pane: Option<&[PaneItem]>) -> Option<ClosePromptItem>;
    fn admit_session_close(
        &self,
        id: u64,
        workspace: &WorkspaceKey,
        identity: &ResourceIdentity,
    ) -> Result<Option<CloseHandle>, String>;
    fn confirms_session_close(&self, identity: &ResourceIdentity) -> bool;
    fn settle_session_close(&self, resource: &ResourcePlacementId, phase: SettlePhase);
}

type Resolver = Rc<dyn Fn(&dyn TabHost) -> Option<Rc<dyn SessionKindHost>>>;

/// The built-in Sessions kind.
pub struct SessionKind {
    host: Resolver,
    drag: SessionDrag,
    close: SessionClose,
}

impl SessionKind {
    pub fn new(
        resolve: impl Fn(&dyn TabHost) -> Option<Rc<dyn SessionKindHost>> + 'static,
    ) -> Self {
        let host: Resolver = Rc::new(resolve);
        Self {
            host: host.clone(),
            drag: SessionDrag(host.clone()),
            close: SessionClose(host),
        }
    }

    fn host(&self, host: &dyn TabHost) -> Option<Rc<dyn SessionKindHost>> {
        (self.host)(host)
    }
}

/// The exact resource identity of one observed row.
fn row_identity<H: SessionTabHost + ?Sized>(
    host: &H,
    key: &SessionKey,
) -> Option<ResourceIdentity> {
    let row = host.session_row(key)?;
    Some(ResourceIdentity::Session {
        authority_request: host.authority_request(),
        key: key.clone(),
        service: host.authority_service(),
        incarnation: row.incarnation,
        generation: row.generation,
        revision: row.revision,
    })
}

impl TabKind for SessionKind {
    fn id(&self) -> &'static str {
        KIND_ID
    }

    fn tab<'a>(
        &self,
        host: &dyn TabHost,
        item: &'a PaneItem,
        status: Option<Memo<StatusLight>>,
        copy: Option<DockCopy>,
    ) -> Option<Box<dyn Tab + 'a>> {
        let facts = self.host(host)?.presentation(item, status, copy)?;
        build_tab(item.identity(), Some(facts))
    }

    fn select(&self, host: &dyn TabHost, item: &PaneItem) {
        if let Some(host) = self.host(host) {
            session_select(&*host, item);
        }
    }

    fn owns_selection(&self) -> bool {
        true
    }

    fn primary(&self, host: &dyn TabHost, workspace: Option<&WorkspaceKey>) -> Option<PaneItem> {
        session_primary(&*self.host(host)?, workspace)
    }

    fn owns_primary(&self) -> bool {
        true
    }

    fn restore_selection(&self, host: &dyn TabHost, item: &PaneItem) -> bool {
        self.host(host)
            .is_some_and(|host| session_restore_selection(&*host, item))
    }

    fn restore_host(&self, host: &dyn TabHost, item: &PaneItem, workspace: &WorkspaceKey) {
        if let Some(host) = self.host(host) {
            session_restore_host(&*host, item, workspace);
        }
    }

    fn blocks_navigation(&self, host: &dyn TabHost) -> bool {
        self.host(host).is_some_and(|host| host.blocks_navigation())
    }

    fn closes_with_captured_identity(&self) -> bool {
        true
    }

    fn add_menu(&self, host: &dyn TabHost) -> Vec<octarium_ui_window::dock::menu::DockMenuEntry> {
        use octarium_ui_window::dock::menu::{DockMenuEntry, DockMenuIcon, DockMenuSection};
        let Some(host) = self.host(host) else {
            return Vec::new();
        };
        vec![DockMenuEntry {
            kind: KIND_ID,
            id: "create-session",
            section: DockMenuSection::Primary,
            icon: DockMenuIcon::Named("message-square"),
            label: octarium_i18n::message::UiText::message(
                octarium_i18n::message::MessageId::ShellCreateSession,
            ),
            disabled: host.menu_create_blocked(),
        }]
    }

    fn menu_action(&self, host: &dyn TabHost, id: &str) {
        if id == "create-session"
            && let Some(host) = self.host(host)
        {
            host.create_session();
        }
    }

    fn drag(&self) -> Option<&dyn TabDragBehavior> {
        Some(&self.drag)
    }

    fn close(&self) -> Option<&dyn TabCloseBehavior> {
        Some(&self.close)
    }

    fn same_close_owner(&self, a: &ResourcePlacementId, b: &ResourcePlacementId) -> bool {
        super::placement::same_close_owner(a, b)
    }

    fn save(
        &self,
        host: &dyn TabHost,
        workspace: &WorkspaceKey,
        item: &PaneItem,
        labels: &mut SessionTabLabels,
    ) -> Option<WorkspacePanelPayload> {
        let host = self.host(host)?;
        let key = item.as_session()?;
        let saved = host.saved_session_labels(workspace);
        let cached = saved.as_ref().and_then(|labels| labels.get(&key.session.0));
        host.session_tab_facts(key, cached)
            .saved_tab(key, workspace, labels)
    }

    fn accepts(&self, payload: &WorkspacePanelPayload) -> bool {
        matches!(payload, WorkspacePanelPayload::Session(_))
    }

    fn restore(
        &self,
        _host: &dyn TabHost,
        workspace: &WorkspaceKey,
        payload: WorkspacePanelPayload,
        _unopened: &mut UnopenedFiles,
    ) -> Result<PaneItem, String> {
        restore_saved_tab(workspace, payload)
            .map(PaneItem::session)
            .ok_or_else(|| UNSUPPORTED_TAB.to_owned())
    }

    fn resource(&self, host: &dyn TabHost, item: &PaneItem) -> Option<ResourceIdentity> {
        let host = self.host(host)?;
        row_identity(&*host, item.as_session()?)
    }

    fn observed(&self, host: &dyn TabHost, workspace: &WorkspaceKey) -> Vec<Observed> {
        let Some(host) = self.host(host) else {
            return Vec::new();
        };
        let mut observed = Vec::new();
        for row in host.session_rows() {
            let closed = host.dock_session_closed(workspace, &row.key);
            let identity = row_identity(&*host, &row.key);
            let retire = SavedTabRestore::should_retire(
                workspace,
                host.authority_service().as_ref(),
                &row,
                || host.session_host_retention_pending(&row.key),
            );
            let Some(identity) = identity else {
                continue;
            };
            if retire {
                observed.push(Observed::retire(
                    PaneItem::session(row.key.clone()),
                    identity,
                    !closed,
                ));
                host.close_session_host(&row.key, row.incarnation);
                continue;
            }
            if closed {
                continue;
            }
            observed.push(Observed::present(
                PaneItem::session(row.key.clone()),
                identity,
            ));
        }
        observed
    }
}

struct SessionDrag(Resolver);

impl TabDragBehavior for SessionDrag {
    fn prepare(
        &self,
        _host: &dyn TabHost,
        _capture: &dyn Any,
        _target: octarium_ui_window::dock::tiling::LeafId,
        _edge: Option<octarium_ui_window::dock::tiling::Edge>,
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
        session_drag_identity(&*(self.0)(host)?, item, workspace)
    }
}

struct SessionClose(Resolver);

impl TabCloseBehavior for SessionClose {
    fn requirement(&self, host: &dyn TabHost, item: &PaneItem) -> CloseKind {
        (self.0)(host).map_or(CloseKind::Direct, |host| {
            host.session_close_requirement(item)
        })
    }

    fn summary(&self, host: &dyn TabHost, pane: Option<&[PaneItem]>) -> Option<ClosePromptItem> {
        (self.0)(host)?.session_close_summary(pane)
    }

    fn admit(
        &self,
        host: &dyn TabHost,
        id: u64,
        workspace: &WorkspaceKey,
        identity: &ResourceIdentity,
    ) -> Result<Option<CloseHandle>, String> {
        (self.0)(host)
            .ok_or_else(|| "Unsupported close kind".to_owned())?
            .admit_session_close(id, workspace, identity)
    }

    fn confirms(&self, host: &dyn TabHost, identity: &ResourceIdentity) -> bool {
        (self.0)(host).is_some_and(|host| host.confirms_session_close(identity))
    }

    fn settle(&self, host: &dyn TabHost, resource: &ResourcePlacementId, phase: SettlePhase) {
        if let Some(host) = (self.0)(host) {
            host.settle_session_close(resource, phase);
        }
    }
}

#[cfg(test)]
mod tests {
    use octarium_api::SessionKey;
    use octarium_ui_window::window::tab::TabKind;

    use super::*;

    fn kind() -> SessionKind {
        SessionKind::new(|_| None)
    }

    fn workspace() -> WorkspaceKey {
        WorkspaceKey {
            backend: octarium_api::BackendId::parse("backend").expect("backend"),
            workspace: octarium_domain::workspace::WorkspaceId::parse("project")
                .expect("workspace"),
        }
    }

    #[test]
    fn a_saved_session_restores_as_a_session_tab() {
        let workspace = workspace();
        let session = octarium_domain::SessionId::new("session");
        let payload = WorkspacePanelPayload::Session(session.clone());
        let item = kind()
            .restore(&NoHost, &workspace, payload, &mut Default::default())
            .expect("restored tab");
        assert_eq!(item.as_session(), Some(&SessionKey { workspace, session }));
    }

    #[test]
    fn only_session_payloads_belong_to_this_kind() {
        let payload = WorkspacePanelPayload::Session(octarium_domain::SessionId::new("s"));
        assert!(kind().accepts(&payload));
        assert!(!kind().accepts(&WorkspacePanelPayload::Git));
        assert!(kind().owns_selection());
        assert!(kind().owns_primary());
    }

    struct NoHost;

    impl TabHost for NoHost {
        fn extension(&self, _: &'static str) -> Option<&dyn std::any::Any> {
            None
        }
    }
}
