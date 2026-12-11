//! The Terminal contribution to the window plugin kernel.
//!
//! This is the crate's one window plugin entry: [`TerminalTabs`] implements
//! the window's tab capabilities and is installed through
//! [`crate::kernel::plugin`]. The worker half lives in [`crate::plugin`].
//!
//! The plugin owns its state: [`TerminalState`] is created under
//! [`WindowInstall::owner`] and shared as an `Rc`, never placed in a window
//! store. Everything the window owns is reached through the narrow
//! [`TerminalServices`] port, so this module never sees a client `ViewState`.

use std::{
    any::Any,
    collections::{BTreeSet, HashMap},
    rc::Rc,
};

use nsh_core::{
    element::reactive::Owner,
    prelude::{IntoElement, Memo, Signal, SignalEquals, computed, signal, signal_with},
};
use octarium_api::{ServiceId, WorkspaceKey};
use octarium_domain::workspace::{TerminalAgentKind, WorkspaceTerminalId};
use octarium_i18n::message::{MessageId, UiText};
use octarium_ui_plugin::compose::{Plugin, WindowInstall};
use octarium_ui_plugin_wire::{KindId, PluginManifest};
use octarium_ui_window::{
    dock::{
        menu::{DockMenuIcon, DockMenuSection},
        retained::RetainedContent,
        tabs::DockCopy,
        tiling::{LeafId, Projection},
    },
    placement::{Placements, ResourcePlacementId},
    plugin::{
        Body, CloseCx, CommandCx, DragCx, MenuCx, MenuEntry, ResourceId, RestoreCx, SaveCx,
        TabClose, TabCx, TabDrag, TabItem, TabKey, TabKind, TabParts, TabPersistence, WindowPlugin,
    },
    window::{
        close::{CloseHandle, CloseKind, CloseOrder, ClosePromptItem},
        tab::{SettlePhase, activity::ClosedActivity},
    },
};

use crate::{
    binding::SavedTerminal,
    view::{
        Observation, TabProjection, TerminalDock, TerminalFont, TerminalTab, WindowMounts,
        agent_icon, agent_product_name,
    },
};

/// The Terminal kind in the kernel's identity space.
pub const KIND_ID: KindId = KindId::from_static("terminal");

/// The plugin id this feature declares in its manifest.
pub const PLUGIN_ID: &str = "octarium.terminal";

/// The saved-tab schema this plugin writes.
pub const SAVED_SCHEMA: u32 = 1;

/// Ask the Terminal plugin for its window state.
#[derive(Clone, Copy, Debug)]
pub struct TerminalStateRequest;

/// Reads the workspace the window currently shows.
///
/// It is a source rather than a key so a long-lived window never pins a stale
/// selection. `None` means no workspace is selected.
pub type WorkspaceSource = Rc<dyn Fn() -> Option<WorkspaceKey>>;

/// What the Terminal plugin owns for one window.
///
/// Created under the window owner: [`WindowMounts`] and the remembered-close
/// set are reactive values whose lifetime is the window's.
pub struct TerminalState {
    workspace: WorkspaceSource,
    mounts: WindowMounts,
    remembered_closed: Signal<BTreeSet<u64>>,
    /// Focus handoff for the mounted terminals.
    pub focus: crate::focus::WindowFocus,
}

impl TerminalState {
    /// Create the plugin state under `owner`.
    pub fn new(owner: &Owner, workspace: WorkspaceSource) -> Self {
        owner.run(|| Self {
            workspace,
            mounts: WindowMounts::default(),
            remembered_closed: signal(BTreeSet::new()),
            focus: crate::focus::WindowFocus::default(),
        })
    }

    /// The selected workspace, read on demand.
    pub fn workspace(&self) -> Option<WorkspaceKey> {
        (self.workspace)()
    }

    /// The mounted projections shared with the native body.
    pub fn mounts(&self) -> WindowMounts {
        self.mounts
    }

    /// Active terminal IME composition.
    pub fn composing(&self) -> bool {
        self.mounts.composing().get()
    }

    /// Remember a terminal retired by an observation so closing it is local.
    pub fn remember_closed(&self, request: u64) {
        self.remembered_closed.update(|closed| {
            closed.insert(request);
        });
    }

    /// Whether a terminal was already retired and must not run a backend close.
    pub fn is_remembered_closed(&self, request: u64) -> bool {
        self.remembered_closed
            .with(|closed| closed.contains(&request))
    }

    /// The props the native body reads back from plugin state.
    pub fn body_props(
        &self,
        request: u64,
        agent_kind: Option<TerminalAgentKind>,
    ) -> TerminalBodyProps {
        TerminalBodyProps {
            request,
            workspace: self.workspace(),
            agent_kind,
            composing: self.composing(),
            remembered_closed: self.is_remembered_closed(request),
        }
    }
}

/// The feature-owned payload of one Terminal tab.
#[derive(Clone, Debug)]
pub struct TerminalTabData {
    pub request: u64,
    pub agent_kind: Option<TerminalAgentKind>,
}

/// What the plugin hands the native body.
#[derive(Clone, Debug)]
pub struct TerminalBodyProps {
    pub request: u64,
    pub workspace: Option<WorkspaceKey>,
    pub agent_kind: Option<TerminalAgentKind>,
    pub composing: bool,
    pub remembered_closed: bool,
}

/// What the client owns around a Terminal tab.
///
/// The port is deliberately narrow: window queries, binding admission, close
/// jobs, focus, localized copy, bus asks and the native mount. A client
/// implements it over its own window state; the plugin never receives that
/// state directly.
/// The client services one Terminal plugin reads and commands.
///
/// The plugin owns its tab state; these are the facts and side effects only
/// the client has. Nothing here names the client's window type.
#[derive(Clone)]
pub struct TerminalServices {
    /// Localized copy for tab labels, when the shell has it.
    pub copy: Option<DockCopy>,
    /// What closing one request means before the user is asked.
    pub close_requirement: Rc<dyn Fn(u64, &HashMap<u64, TabProjection>) -> CloseKind>,
    /// One structured row for a window or pane close summary.
    pub close_summary:
        Rc<dyn Fn(&[TabItem], &HashMap<u64, TabProjection>) -> Option<ClosePromptItem>>,
    /// Re-check that the captured resource is still the one to close.
    pub confirms_close: Rc<dyn Fn(&ResourceId, &HashMap<u64, TabProjection>) -> bool>,
    /// Whether a request was never opened, so closing runs no backend job.
    pub unopened: Rc<dyn Fn(u64) -> bool>,
    /// Admit the backend close for one exact resource.
    pub admit_close:
        Rc<dyn Fn(u64, &WorkspaceKey, &ResourceId) -> Result<Option<CloseHandle>, String>>,
    /// The close settled one stage.
    pub settle_close: Rc<dyn Fn(&ResourcePlacementId, SettlePhase)>,
    /// Focus this terminal.
    pub focus: Rc<dyn Fn(u64)>,
    /// Open a terminal in a leaf.
    pub open_terminal: Rc<dyn Fn(Option<LeafId>, Option<TerminalAgentKind>)>,
    /// Select one terminal tab.
    pub select_terminal: Rc<dyn Fn(u64, Option<LeafId>)>,
    /// Runs after a drop placed one tab.
    pub after_drop: Rc<dyn Fn(&TabItem, Option<LeafId>)>,
    /// The saved identity of one binding.
    pub saved: Rc<dyn Fn(u64) -> Option<SavedTerminal>>,
    /// Admit a saved identity and return the restored binding request.
    pub restore: Rc<
        dyn Fn(
            u64,
            &WorkspaceKey,
            Option<&ServiceId>,
            SavedTerminal,
        ) -> Result<Option<u64>, String>,
    >,
    /// Active retained bindings, read by the native body.
    pub bindings: Rc<dyn Fn() -> Option<Vec<crate::binding::BindingView>>>,
    /// The terminal font for this window.
    pub font: Memo<TerminalFont>,
    /// Whether a leaf still exists in the window topology.
    pub has_leaf: Rc<dyn Fn(LeafId) -> bool>,
    /// Native clip guard for the retained layer.
    pub clip_guard: Rc<dyn Fn() -> Box<dyn Any>>,
    /// The client actions one mounted terminal offers.
    pub actions: Rc<dyn Fn(&WorkspaceKey, u64) -> crate::view::TerminalDockActions>,
}

/// The Terminal plugin's window contribution.
pub struct TerminalTabs {
    services: TerminalServices,
    state: Rc<TerminalState>,
}

impl TerminalTabs {
    pub fn new(services: TerminalServices, state: Rc<TerminalState>) -> Self {
        Self { services, state }
    }

    /// One tab item for a binding request.
    pub fn item(request: u64, agent_kind: Option<TerminalAgentKind>) -> TabItem {
        TabItem::new(
            TabKey::new(KIND_ID, request.to_string()),
            TerminalTabData {
                request,
                agent_kind,
            },
        )
    }

    /// The binding request a tab carries, from its payload or its key.
    pub fn request(item: &TabItem) -> Option<u64> {
        item.payload::<TerminalTabData>()
            .map(|data| data.request)
            .or_else(|| item.key().key.parse().ok())
    }

    /// The backend resource of one binding request.
    pub fn resource(request: u64) -> ResourceId {
        ResourceId::new(KIND_ID, request.to_string())
    }

    fn agent_kind(item: &TabItem) -> Option<TerminalAgentKind> {
        item.payload::<TerminalTabData>()
            .and_then(|data| data.agent_kind)
    }

    /// The mounted projections, read once for one question.
    fn projections(&self) -> HashMap<u64, TabProjection> {
        self.state
            .mounts()
            .projections()
            .with(|projections| projections.clone())
    }
}

impl TabKind for TerminalTabs {
    fn id(&self) -> KindId {
        KIND_ID
    }

    fn presentation(&self, cx: &TabCx<'_>, item: &TabItem) -> Option<TabParts> {
        let request = Self::request(item)?;
        let parts = TerminalTab {
            projection: self.projections().get(&request).cloned(),
            agent_kind: Self::agent_kind(item),
            status: None,
            // The window hands copy to the call; the installed service is the
            // fallback when a caller has none.
            copy: cx.copy.or(self.services.copy),
        }
        .parts();
        Some(TabParts {
            title: parts.title,
            close_title: parts.close_title,
            accessibility: parts.accessibility,
            dirty: parts.dirty,
            decoration: parts.decoration,
        })
    }

    fn body(&self) -> Body {
        let services = self.services.clone();
        let state = self.state.clone();
        Body::Native(Box::new(move |cx| {
            let observation = {
                let selected = cx.tab.host.selected.cloned();
                let connected = cx.tab.host.connected;
                let observing = cx.tab.host.observing;
                let request = cx.tab.host.request;
                Rc::new(move || {
                    if !connected {
                        Observation::Disconnected
                    } else if observing {
                        match selected.clone() {
                            Some(workspace) => Observation::Observing { workspace, request },
                            None => Observation::Pending,
                        }
                    } else {
                        Observation::Pending
                    }
                })
            };
            let activate = {
                let commands = cx.tab.commands();
                Rc::new(move |leaf| commands.activate(leaf))
            };
            let dock = TerminalDock {
                bindings: Box::new({
                    let bindings = services.bindings.clone();
                    move || bindings()
                }),
                mounts: state.mounts(),
                geometry: cx
                    .projection
                    .unwrap_or_else(|| computed(Projection::default)),
                placements: cx
                    .placements
                    .unwrap_or_else(|| signal_with(Placements::default(), SignalEquals::Never)),
                workspace_visible: cx.workspace_visible.unwrap_or_else(|| computed(|| true)),
                compact: {
                    let compact = cx.compact;
                    computed(move || compact)
                },
                font: services.font.clone(),
                copy: cx.copy,
                observation,
                primary_surface: {
                    let primary = cx.primary_surface;
                    Rc::new(move |_| primary)
                },
                has_leaf: services.has_leaf.clone(),
                activate,
                native_clip_guard: services.clip_guard.clone(),
                actions: {
                    let actions = services.actions.clone();
                    Rc::new(move |workspace, request| actions(workspace, request))
                },
            };
            RetainedContent::mount(dock)
        }))
    }

    fn menu(&self, _: &MenuCx<'_>) -> Vec<MenuEntry> {
        let mut entries = vec![
            MenuEntry {
                id: "open-terminal",
                section: DockMenuSection::Primary,
                order: 0,
                icon: DockMenuIcon::Named("terminal"),
                label: UiText::message(MessageId::ShellOpenTerminal),
                disabled: false,
            },
            MenuEntry {
                id: "terminal-profiles",
                section: DockMenuSection::Profile,
                order: 0,
                icon: DockMenuIcon::Named("bot"),
                label: UiText::message(MessageId::ShellTerminalProfiles),
                disabled: true,
            },
        ];
        entries.extend(
            TerminalAgentKind::ALL
                .iter()
                .enumerate()
                .map(|(order, kind)| MenuEntry {
                    id: kind.name(),
                    section: DockMenuSection::Agent,
                    order: order as u16,
                    icon: DockMenuIcon::Element(agent_icon(*kind).into_element()),
                    label: UiText::Verbatim(agent_product_name(*kind).to_owned()),
                    disabled: false,
                }),
        );
        entries
    }

    fn menu_action(&self, cx: &CommandCx<'_>, id: &'static str) {
        match id {
            "open-terminal" => (self.services.open_terminal)(cx.leaf, None),
            "terminal-profiles" => {}
            id => {
                if let Some(kind) = TerminalAgentKind::ALL.iter().find(|kind| kind.name() == id) {
                    (self.services.open_terminal)(cx.leaf, Some(*kind));
                }
            }
        }
    }

    fn select(&self, cx: &CommandCx<'_>, item: &TabItem) -> bool {
        let Some(request) = Self::request(item) else {
            return false;
        };
        (self.services.select_terminal)(request, cx.leaf);
        true
    }

    fn restore_selection(&self, cx: &CommandCx<'_>, item: &TabItem) -> bool {
        self.select(cx, item)
    }

    fn restore_host(&self, cx: &CommandCx<'_>, item: &TabItem) {
        cx.tab.commands.restore_host(item);
    }

    fn after_drop(&self, cx: &CommandCx<'_>, item: &TabItem) {
        (self.services.after_drop)(item, cx.leaf);
    }

    fn blocks_navigation(&self, _: &CommandCx<'_>) -> bool {
        self.state.composing()
    }

    fn resource(&self, _: &CommandCx<'_>, item: &TabItem) -> Option<ResourceId> {
        Self::request(item).map(Self::resource)
    }

    fn owns_resource(&self, item: &TabItem, resource: &ResourceId) -> bool {
        resource.kind == KIND_ID
            && Self::request(item).is_some_and(|request| resource.key == request.to_string())
    }

    fn logical(&self, resource: &ResourceId) -> Option<ResourceId> {
        let request = resource.key.parse::<u64>().ok()?;
        Some(Self::resource(request))
    }

    fn same_close_owner(&self, a: &ResourceId, b: &ResourceId) -> bool {
        a == b
    }
}

impl TabClose for TerminalTabs {
    fn requires_backend(&self) -> bool {
        true
    }

    fn requirement(&self, _: &CloseCx<'_>, item: &TabItem) -> CloseKind {
        let projections = self.projections();
        Self::request(item).map_or(CloseKind::Direct, |request| {
            (self.services.close_requirement)(request, &projections)
        })
    }

    fn summary(&self, _: &CloseCx<'_>, items: &[TabItem]) -> Option<ClosePromptItem> {
        (self.services.close_summary)(items, &self.projections())
    }

    fn admit(
        &self,
        _: &CloseCx<'_>,
        id: u64,
        workspace: &WorkspaceKey,
        resource: &ResourceId,
    ) -> Result<Option<CloseHandle>, String> {
        (self.services.admit_close)(id, workspace, resource)
    }

    fn confirms(&self, _: &CloseCx<'_>, resource: &ResourceId) -> bool {
        (self.services.confirms_close)(resource, &self.projections())
    }

    fn unopened(&self, _: &CloseCx<'_>, item: &TabItem) -> bool {
        Self::request(item).is_some_and(|request| {
            self.state.is_remembered_closed(request) || (self.services.unopened)(request)
        })
    }

    fn settle(&self, _: &CloseCx<'_>, id: &ResourcePlacementId, phase: SettlePhase) {
        (self.services.settle_close)(id, phase);
    }

    fn order(&self) -> CloseOrder {
        CloseOrder::Process
    }

    fn checkpoint(&self) -> bool {
        true
    }

    fn closed_activity(&self) -> ClosedActivity {
        ClosedActivity::Read
    }
}

impl TabDrag for TerminalTabs {
    fn identity(&self, _: &DragCx<'_>, item: &TabItem) -> Option<ResourceId> {
        Self::request(item).map(Self::resource)
    }
}

impl TabPersistence for TerminalTabs {
    fn save(&self, _: &SaveCx<'_>, item: &TabItem) -> Option<octarium_ui_window::plugin::SavedTab> {
        let request = Self::request(item)?;
        let saved = (self.services.saved)(request)?;
        let (id, restore) = saved.into_parts();
        Some(octarium_ui_window::plugin::SavedTab::new(
            KIND_ID,
            SAVED_SCHEMA,
            serde_json::json!({
                "request": request,
                "id": id.as_str(),
                "restore": restore,
            }),
        ))
    }

    fn restore(
        &self,
        cx: &RestoreCx<'_>,
        saved: octarium_ui_window::plugin::SavedTab,
    ) -> Option<TabItem> {
        if saved.kind != KIND_ID || saved.schema != SAVED_SCHEMA {
            return None;
        }
        let request = saved.payload.get("request")?.as_u64()?;
        let id = WorkspaceTerminalId::parse(saved.payload.get("id")?.as_str()?).ok()?;
        let restore = saved
            .payload
            .get("restore")
            .filter(|value| !value.is_null())
            .and_then(|value| serde_json::from_value(value.clone()).ok());
        let terminal = SavedTerminal::from_parts(id, restore);
        let request = (self.services.restore)(request, cx.workspace, cx.tab.host.service, terminal)
            .ok()
            .flatten()?;
        Some(Self::item(request, None))
    }
}

/// The Terminal plugin descriptor.
///
/// The smallest contribution is one tab capability and no worker: the legacy
/// runtime still owns the backend half until the client switches both.
pub fn plugin(services: TerminalServices, workspace: WorkspaceSource) -> Plugin {
    Plugin::new(PluginManifest::builtin(PLUGIN_ID, [KIND_ID])).window(Box::new(
        move |install: &WindowInstall<'_>| {
            let state = Rc::new(TerminalState::new(install.owner, workspace.clone()));
            let answer = state.clone();
            install
                .bus
                .request::<TerminalStateRequest, Rc<TerminalState>>(Rc::new(move |_| {
                    answer.clone()
                }));
            Ok(WindowPlugin::new().tab(TerminalTabs::new(services.clone(), state)))
        },
    ))
}

#[cfg(test)]
mod tests;
