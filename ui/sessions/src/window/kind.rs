//! The Sessions Dock kind, published by its feature crate.
//!
//! The window hands the kind a typed host on demand; this crate owns what a
//! session tab selects, restores, saves, observes and closes.
use std::any::Any;
use std::rc::Rc;

use nsh_core::prelude::Memo;
use octarium_api::{SessionKey, WorkspaceKey};
use octarium_domain::workspace::{SessionTabLabels, WorkspacePanelPayload};
use octarium_ui_plugin_wire::KindId;
use octarium_ui_theme::style::StatusLight;
use octarium_ui_window::dock::tabs::DockCopy;
use octarium_ui_window::window::tab::SavedPayload;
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

use crate::window::tab::{
    KIND_ID, SessionTabHost, build_tab,
    saved::{SavedTabRestore, restore_saved_tab},
    session_drag_identity, session_primary, session_restore_host, session_restore_selection,
    session_select,
};

type Resolver = Rc<dyn Fn(&dyn TabHost) -> Option<Rc<dyn SessionTabHost>>>;

/// The built-in Sessions kind.
pub struct SessionKind {
    host: Resolver,
    drag: SessionDrag,
    close: SessionClose,
}

impl SessionKind {
    pub fn new(resolve: impl Fn(&dyn TabHost) -> Option<Rc<dyn SessionTabHost>> + 'static) -> Self {
        let host: Resolver = Rc::new(resolve);
        Self {
            host: host.clone(),
            drag: SessionDrag(host.clone()),
            close: SessionClose,
        }
    }

    fn host(&self, host: &dyn TabHost) -> Option<Rc<dyn SessionTabHost>> {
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
    fn id(&self) -> KindId {
        KIND_ID
    }

    fn tab<'a>(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        item: &'a PaneItem,
        status: Option<Memo<StatusLight>>,
        copy: Option<DockCopy>,
    ) -> Option<Box<dyn Tab + 'a>> {
        let facts = (ops.presentation.presentation)(host, &KIND_ID, item, status, copy)?;
        build_tab(item.identity(), Some(facts))
    }

    fn select(
        &self,
        host: &dyn TabHost,
        _ops: &octarium_ui_window::window::tab::TabOps,
        item: &PaneItem,
    ) {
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

    fn restore_host(
        &self,
        host: &dyn TabHost,
        _ops: &octarium_ui_window::window::tab::TabOps,
        item: &PaneItem,
        workspace: &WorkspaceKey,
    ) {
        if let Some(host) = self.host(host) {
            session_restore_host(&*host, item, workspace);
        }
    }

    fn blocks_navigation(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
    ) -> bool {
        (ops.selection.blocks_navigation)(host, &KIND_ID)
    }

    fn closes_with_captured_identity(&self) -> bool {
        true
    }

    fn add_menu(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
    ) -> Vec<octarium_ui_window::dock::menu::DockMenuEntry> {
        use octarium_ui_window::dock::menu::{DockMenuEntry, DockMenuIcon, DockMenuSection};
        vec![DockMenuEntry {
            kind: KIND_ID,
            id: "create-session",
            section: DockMenuSection::Primary,
            icon: DockMenuIcon::Named("message-square"),
            label: octarium_i18n::message::UiText::message(
                octarium_i18n::message::MessageId::ShellCreateSession,
            ),
            disabled: (ops.menu.blocked)(host, &KIND_ID),
        }]
    }

    fn menu_action(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        id: &str,
    ) {
        if id == "create-session" {
            (ops.menu.create)(host, &KIND_ID);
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
        ops: &octarium_ui_window::window::tab::TabOps,
        workspace: &WorkspaceKey,
        item: &PaneItem,
        labels: &mut SessionTabLabels,
    ) -> Option<SavedPayload> {
        let host = self.host(host)?;
        let key = item.as_session()?;
        let saved = host.saved_session_labels(workspace);
        let cached = saved.as_ref().and_then(|labels| labels.get(&key.session.0));
        crate::store::tab_facts(&ops.stores, key, cached)?
            .saved_tab(key, workspace, labels)
            .map(SavedPayload::Known)
    }

    fn accepts(&self, payload: &WorkspacePanelPayload) -> bool {
        matches!(payload, WorkspacePanelPayload::Session(_))
    }

    fn restore(
        &self,
        _host: &dyn TabHost,
        _ops: &octarium_ui_window::window::tab::TabOps,
        workspace: &WorkspaceKey,
        payload: WorkspacePanelPayload,
        _unopened: &mut UnopenedFiles,
    ) -> Result<PaneItem, String> {
        restore_saved_tab(workspace, payload)
            .map(PaneItem::session)
            .ok_or_else(|| UNSUPPORTED_TAB.to_owned())
    }

    fn resource(
        &self,
        host: &dyn TabHost,
        _ops: &octarium_ui_window::window::tab::TabOps,
        item: &PaneItem,
    ) -> Option<ResourceIdentity> {
        let host = self.host(host)?;
        row_identity(&*host, item.as_session()?)
    }

    fn observed(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        workspace: &WorkspaceKey,
    ) -> Vec<Observed> {
        let Some(host) = self.host(host) else {
            return Vec::new();
        };
        let mut observed = Vec::new();
        for row in crate::store::rows(&ops.stores) {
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
        _ops: &octarium_ui_window::window::tab::TabOps,
        _capture: &dyn Any,
        _target: octarium_ui_window::dock::tiling::LeafId,
        _edge: Option<octarium_ui_window::dock::tiling::Edge>,
        _index: Option<usize>,
    ) -> Preparation {
        Preparation::Ready
    }

    fn poll(
        &self,
        _host: &dyn TabHost,
        _ops: &octarium_ui_window::window::tab::TabOps,
        _pending: &dyn Any,
        _capture: &dyn Any,
    ) -> PollResult {
        PollResult::Ready
    }

    fn identity(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        item: &PaneItem,
        workspace: &WorkspaceKey,
    ) -> Option<ResourceIdentity> {
        // A session that cannot be observed now cannot be captured; the drop
        // must not move another resource instead.
        session_drag_identity(&*(self.0)(host)?, ops, item, workspace)
    }
}

struct SessionClose;

impl TabCloseBehavior for SessionClose {
    fn requirement(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        item: &PaneItem,
    ) -> CloseKind {
        (ops.close.requirement)(host, &KIND_ID, item)
    }

    fn summary(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        pane: Option<&[PaneItem]>,
    ) -> Option<ClosePromptItem> {
        (ops.close.summary)(host, &KIND_ID, pane)
    }

    fn admit(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        id: u64,
        workspace: &WorkspaceKey,
        identity: &ResourceIdentity,
    ) -> Result<Option<CloseHandle>, String> {
        (ops.close.admit)(host, &KIND_ID, id, workspace, identity)
    }

    fn confirms(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        identity: &ResourceIdentity,
    ) -> bool {
        (ops.close.confirms)(host, &KIND_ID, identity)
    }

    fn settle(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        resource: &ResourcePlacementId,
        phase: SettlePhase,
    ) {
        (ops.close.settle)(host, &KIND_ID, resource, phase);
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

    /// No window commands: the restore path this test covers needs none.
    fn ops() -> octarium_ui_window::window::tab::TabOps {
        octarium_ui_window::window::tab::TabOps {
            stores: std::rc::Rc::new(Default::default()),
            bus: std::rc::Rc::new(Default::default()),
            menu: octarium_ui_window::window::tab::MenuOps {
                blocked: std::rc::Rc::new(|_, _| false),
                create: std::rc::Rc::new(|_, _| {}),
                create_agent: std::rc::Rc::new(|_, _, _| {}),
            },
            resource: octarium_ui_window::window::tab::ResourceOps {
                resource: std::rc::Rc::new(|_, _, _| None),
            },
            persistence: octarium_ui_window::window::tab::PersistenceOps {
                save: std::rc::Rc::new(|_, _, _| None),
                restore: std::rc::Rc::new(|_, _, _, _| {
                    Err("no window persistence in this test".to_owned())
                }),
            },
            presentation: octarium_ui_window::window::tab::PresentationOps {
                presentation: std::rc::Rc::new(|_, _, _, _, _| None),
            },
            drag: octarium_ui_window::window::tab::DragOps {
                prepare: std::rc::Rc::new(|_, _, _, _, _, _| {
                    octarium_ui_window::window::tab::Preparation::Refused
                }),
                poll: std::rc::Rc::new(|_, _, _, _| {
                    octarium_ui_window::window::tab::PollResult::Ready
                }),
                identity: std::rc::Rc::new(|_, _, _, _| None),
                authority: std::rc::Rc::new(|_, _, _, _| None),
                authority_is_current: std::rc::Rc::new(|_, _, _| true),
            },
            close: octarium_ui_window::window::tab::CloseOps {
                requirement: std::rc::Rc::new(|_, _, _| {
                    octarium_ui_window::window::close::CloseKind::Direct
                }),
                summary: std::rc::Rc::new(|_, _, _| None),
                admit: std::rc::Rc::new(|_, _, _, _, _| Ok(None)),
                confirms: std::rc::Rc::new(|_, _, _| false),
                unopened: std::rc::Rc::new(|_, _, _| false),
                settle: std::rc::Rc::new(|_, _, _, _| {}),
            },
            selection: octarium_ui_window::window::tab::SelectionOps {
                select: std::rc::Rc::new(|_, _, _| {}),
                restore_host: std::rc::Rc::new(|_, _, _, _| {}),
                after_drop: std::rc::Rc::new(|_, _, _| {}),
                blocks_navigation: std::rc::Rc::new(|_, _| false),
            },
        }
    }

    #[test]
    fn a_saved_session_restores_as_a_session_tab() {
        let workspace = workspace();
        let session = octarium_domain::SessionId::new("session");
        let payload = WorkspacePanelPayload::Session(session.clone());
        let item = kind()
            .restore(
                &NoHost,
                &ops(),
                &workspace,
                payload,
                &mut Default::default(),
            )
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
        fn extension(&self, _: &str) -> Option<&dyn std::any::Any> {
            None
        }
    }
}
