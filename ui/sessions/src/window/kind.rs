//! The Sessions tab plugin.
//!
//! One entry point implements the four window capabilities. It reads rows from
//! the plugin-owned store and asks the narrow [`SessionTabHost`] port for
//! everything the client knows: selection, restore, close admission and the
//! native composer.

use std::rc::Rc;

use octarium_api::{SessionKey, WorkspaceKey};
use octarium_i18n::message::{MessageId, UiText};
use octarium_ui_plugin_wire::KindId;
use octarium_ui_window::{
    dock::{
        menu::{DockMenuIcon, DockMenuSection},
        tiling::LeafId,
    },
    plugin::{
        Body, CloseCx, CommandCx, DragCx, MenuCx, MenuEntry, ObserveCx, Observed, ResourceId,
        RestoreCx, SaveCx, SavedTab, TabClose, TabCx, TabDrag, TabItem, TabKind, TabParts,
        TabPersistence,
    },
    window::{
        close::{CloseKind, CloseOrder, ClosePromptItem},
        tab::activity::ClosedActivity,
        tab::{PollResult, Preparation, SettlePhase},
    },
};

use crate::{
    store,
    window::{
        SessionsWindowState,
        identity::{self, KIND_ID},
        tab::{
            SessionTab, SessionTabFacts,
            host::{self, SessionTabHost},
            saved::{self, SavedTabRestore},
        },
    },
};

/// The Sessions tab capability set.
pub struct SessionsTabs {
    pub state: Rc<SessionsWindowState>,
}

impl SessionsTabs {
    fn host(
        bus: &octarium_ui_window::window::EventBus,
        leaf: Option<LeafId>,
    ) -> Option<Rc<dyn SessionTabHost>> {
        host::window(bus, leaf)
    }

    fn facts(&self, host: &dyn SessionTabHost, key: &SessionKey) -> SessionTabFacts {
        let saved = host.saved_session_labels(&key.workspace);
        let cached = saved.as_ref().and_then(|labels| labels.get(&key.session.0));
        host.session_tab_facts(key, cached)
    }
}

impl TabKind for SessionsTabs {
    fn id(&self) -> KindId {
        KIND_ID
    }

    fn presentation(&self, cx: &TabCx<'_>, item: &TabItem) -> Option<TabParts> {
        let key = identity::key(item)?;
        let host = Self::host(cx.bus, None)?;
        let facts = self.facts(&*host, key);
        let state = self
            .state
            .store
            .with(|store| store.row(key).map(|row| row.state.clone()));
        Some(
            SessionTab {
                facts,
                state,
                status: cx.status,
                copy: cx.copy,
            }
            .parts(),
        )
    }

    fn body(&self) -> Body {
        Body::None
    }

    fn menu(&self, _: &MenuCx<'_>) -> Vec<MenuEntry> {
        vec![MenuEntry {
            id: "create-session",
            section: DockMenuSection::Primary,
            order: 0,
            icon: DockMenuIcon::Named("message-square"),
            label: UiText::message(MessageId::ShellCreateSession),
            disabled: false,
        }]
    }

    fn menu_action(&self, cx: &CommandCx<'_>, id: &'static str) {
        if id == "create-session"
            && let Some(host) = Self::host(cx.tab.bus, cx.leaf)
        {
            host.create_session();
        }
    }

    fn select(&self, cx: &CommandCx<'_>, item: &TabItem) -> bool {
        let Some(host) = Self::host(cx.tab.bus, cx.leaf) else {
            return false;
        };
        host::select(&*host, item);
        true
    }

    fn primary(&self, cx: &CommandCx<'_>) -> Option<TabItem> {
        host::primary(&*Self::host(cx.tab.bus, cx.leaf)?, None)
    }

    fn owns_primary(&self) -> bool {
        true
    }

    fn restore_selection(&self, cx: &CommandCx<'_>, item: &TabItem) -> bool {
        Self::host(cx.tab.bus, cx.leaf).is_some_and(|host| host::restore_selection(&*host, item))
    }

    fn restore_host(&self, cx: &CommandCx<'_>, item: &TabItem) {
        let Some(host) = Self::host(cx.tab.bus, cx.leaf) else {
            return;
        };
        if let Some(workspace) = identity::workspace(item) {
            host::restore_host(&*host, item, workspace);
        }
    }

    fn blocks_navigation(&self, cx: &CommandCx<'_>) -> bool {
        Self::host(cx.tab.bus, cx.leaf).is_some_and(|host| host.blocks_navigation())
    }

    fn resource(&self, cx: &CommandCx<'_>, item: &TabItem) -> Option<ResourceId> {
        let key = identity::key(item)?;
        host::resource_identity(&*Self::host(cx.tab.bus, cx.leaf)?, key)
    }

    fn owns_resource(&self, item: &TabItem, resource: &ResourceId) -> bool {
        identity::key(item)
            .is_some_and(|key| identity::resource_key(resource).as_ref() == Some(key))
    }

    fn same_close_owner(&self, a: &ResourceId, b: &ResourceId) -> bool {
        match (identity::decode_resource(a), identity::decode_resource(b)) {
            (Some(a), Some(b)) => a.same_close_owner(&b),
            _ => a == b,
        }
    }

    fn logical(&self, resource: &ResourceId) -> Option<ResourceId> {
        let key = identity::resource_key(resource)?;
        Some(ResourceId::new(
            resource.kind.clone(),
            identity::key_text(&key),
        ))
    }
}

impl TabClose for SessionsTabs {
    fn requires_backend(&self) -> bool {
        true
    }

    fn requirement(&self, cx: &CloseCx<'_>, item: &TabItem) -> CloseKind {
        Self::host(cx.tab.bus, None).map_or(CloseKind::Direct, |host| host.close_requirement(item))
    }

    fn summary(&self, cx: &CloseCx<'_>, items: &[TabItem]) -> Option<ClosePromptItem> {
        Self::host(cx.tab.bus, None)?.close_summary(Some(items))
    }

    fn admit(
        &self,
        cx: &CloseCx<'_>,
        id: u64,
        workspace: &octarium_api::WorkspaceKey,
        resource: &ResourceId,
    ) -> Result<Option<octarium_ui_window::window::close::CloseHandle>, String> {
        Self::host(cx.tab.bus, None)
            .ok_or_else(|| "Session host is unavailable".to_owned())?
            .close_admit(id, workspace, resource)
    }

    fn confirms(&self, cx: &CloseCx<'_>, resource: &ResourceId) -> bool {
        Self::host(cx.tab.bus, None).is_some_and(|host| host.close_confirms(resource))
    }

    fn settle(
        &self,
        cx: &CloseCx<'_>,
        id: &octarium_ui_window::placement::ResourcePlacementId,
        phase: SettlePhase,
    ) {
        if let Some(host) = Self::host(cx.tab.bus, None) {
            host.close_settle(id, phase);
        }
    }

    fn order(&self) -> CloseOrder {
        CloseOrder::Process
    }

    fn closed_activity(&self) -> ClosedActivity {
        ClosedActivity::Read
    }
}

impl TabDrag for SessionsTabs {
    fn prepare(
        &self,
        _: &DragCx<'_>,
        _: octarium_ui_window::dock::tiling::LeafId,
        _: Option<octarium_ui_window::dock::tiling::Edge>,
        _: Option<usize>,
        _: &octarium_ui_window::drag::DragCapture,
    ) -> Preparation {
        Preparation::Ready
    }

    fn poll(
        &self,
        _: &DragCx<'_>,
        _: &octarium_ui_window::plugin::DragPending,
        _: &octarium_ui_window::drag::DragCapture,
    ) -> PollResult {
        PollResult::Ready
    }

    fn identity(&self, cx: &DragCx<'_>, item: &TabItem) -> Option<ResourceId> {
        host::drag_identity(&*Self::host(cx.tab.bus, Some(cx.leaf))?, item, cx.workspace)
    }
}

impl TabPersistence for SessionsTabs {
    fn save(&self, cx: &SaveCx<'_>, item: &TabItem) -> Option<SavedTab> {
        let key = identity::key(item)?;
        let host = Self::host(cx.tab.bus, None)?;
        let facts = self.facts(&*host, key);
        Some(facts.saved(key))
    }

    fn restore(&self, _: &RestoreCx<'_>, saved: SavedTab) -> Option<TabItem> {
        saved::restore_saved_tab(&saved).map(|key| identity::item(&key))
    }

    fn observed(&self, cx: &ObserveCx<'_>, workspace: &WorkspaceKey) -> Vec<Observed> {
        let Some(host) = host::window(cx.tab.bus, None) else {
            return Vec::new();
        };
        let mut observed = Vec::new();
        for row in store::rows(self.state.store) {
            let closed = host.dock_session_closed(workspace, &row.key);
            let Some(resource) = host::resource_identity(&*host, &row.key) else {
                continue;
            };
            let retire = SavedTabRestore::should_retire(
                workspace,
                host.authority_service().as_ref(),
                &row,
                || host.session_host_retention_pending(&row.key),
            );
            if retire {
                observed.push(Observed::retire(
                    identity::item(&row.key),
                    resource,
                    !closed,
                ));
                host.close_session_host(&row.key, row.incarnation);
                continue;
            }
            if closed {
                continue;
            }
            observed.push(Observed::present(identity::item(&row.key), resource));
        }
        observed
    }
}
