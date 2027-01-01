//! Terminal as a surface plugin: one retained native panel per instance.

use morino_api::{ServiceId, WorkspaceKey};
use morino_domain::workspace::{
    SyncedTabKey, SyncedTabPayload, SyncedTabRecord, SyncedTerminalStatus, TerminalAgentKind,
    TerminalAgentRestore, WorkspaceTabsState, WorkspaceTerminalId,
};
use morino_ui_kit::{
    self as ui_kit,
    brand::{agent_icon, agent_mark, mark_icon},
    design::{FeedbackLevel, dimension::TAB_MARK_GAP},
    file_links::{FileOpenHost, FileTarget},
    style::{self, StatusLight, space},
};
use morino_ui_surface::{
    frame::close::{CloseJob, CloseKind, ClosePromptItem},
    plugin::{
        AddMenuEntry, AddMenuIcon, AddMenuSection, ClientPreferencesService, FailureDisposition,
        GuardKind, GuardLease, HostAgentsCache, HostBridge, HostCommand, MorinoPlugin, MountMode,
        PaneHeaderDivider, PanelDescriptor, PanelInstance, PanelProvider, PlacementHint,
        PluginRegistry, RequestKind, ResourceKey, ServiceContainer, SurfaceSlot, TabPresentation,
        WorkspaceVcsService,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
mod worker;

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use morino_plugin_sdk::i18n::message::UiText;
use morino_wire::host_agents::WireHostAgentsSnapshot;
use nsh_core::prelude::*;
use worker::{SharedState, TerminalBinding, shared_state};

use crate::{
    binding::SavedTerminal,
    view::{
        KIND, PanelFocus, RetainedTerminalHost, TerminalFont, TerminalLeaf, TerminalTab,
        agent_product_name, close_kind, close_summary_for_count,
    },
};

/// The panel kind.
pub const TERMINAL_KIND: &str = "terminal";

/// Daemon-synced metadata for one terminal tab (live OSC title, agent kind, status).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncedTerminalInfo {
    pub title: String,
    pub osc_title: Option<String>,
    pub agent_kind: Option<TerminalAgentKind>,
    pub status: SyncedTerminalStatus,
}

/// Frame-level table of daemon-synced terminal metadata keyed by `(workspace, terminal_id)`.
#[derive(Clone)]
pub struct SyncedTerminalMetadata {
    pub entries: Signal<HashMap<(WorkspaceKey, WorkspaceTerminalId), SyncedTerminalInfo>>,
}

impl Default for SyncedTerminalMetadata {
    fn default() -> Self {
        Self {
            entries: signal(HashMap::new()),
        }
    }
}

impl SyncedTerminalMetadata {
    pub fn get(
        &self,
        workspace: &WorkspaceKey,
        terminal: &WorkspaceTerminalId,
    ) -> Option<SyncedTerminalInfo> {
        self.entries
            .with(|map| map.get(&(workspace.clone(), terminal.clone())).cloned())
    }

    pub fn set_workspace_entries(
        &self,
        workspace: &WorkspaceKey,
        entries: HashMap<WorkspaceTerminalId, SyncedTerminalInfo>,
    ) {
        let mut next = self.entries.get_untracked();
        let before = next.clone();
        next.retain(|(ws, _), _| ws != workspace);
        for (id, info) in entries {
            next.insert((workspace.clone(), id), info);
        }
        if next != before {
            untracked(|| self.entries.set(next));
        }
    }
}

/// Encode a canonical persisted terminal label for incrementally mounted remote tabs.
pub fn encode_saved_terminal_label(
    workspace: &WorkspaceKey,
    terminal: &WorkspaceTerminalId,
    agent: Option<TerminalAgentKind>,
) -> Option<String> {
    encode_saved_terminal(
        workspace,
        SavedTerminal::from_parts(terminal.clone(), agent.map(TerminalAgentRestore::new)),
    )
}

/// Persisted terminal tab identity: enough to rebuild its binding and resume
/// its shell or managed agent after a restart.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct SavedTerminalTab {
    workspace: WorkspaceKey,
    terminal: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    restore: Option<TerminalAgentRestore>,
}

#[derive(Clone)]
struct RestoredTerminal {
    workspace: WorkspaceKey,
    saved: SavedTerminal,
}

fn restored_terminal(raw: Option<&str>) -> Option<RestoredTerminal> {
    let label = serde_json::from_str::<SavedTerminalTab>(raw?).ok()?;
    let id = WorkspaceTerminalId::parse(&label.terminal).ok()?;
    Some(RestoredTerminal {
        workspace: label.workspace,
        saved: SavedTerminal::from_parts(id, label.restore),
    })
}

fn encode_saved_terminal(workspace: &WorkspaceKey, saved: SavedTerminal) -> Option<String> {
    let (terminal, restore) = saved.into_parts();
    serde_json::to_string(&SavedTerminalTab {
        workspace: workspace.clone(),
        terminal: terminal.as_str().to_owned(),
        restore,
    })
    .ok()
}

fn active_terminal_agents(host: &HostBridge) -> Option<WireHostAgentsSnapshot> {
    let raw = host.snapshot.workspace_id.get_untracked()?;
    let workspace: WorkspaceKey = serde_json::from_str(&raw).ok()?;
    let cache = host.service::<HostAgentsCache>()?;
    let value = cache.get(workspace.backend.as_str())?;
    serde_json::from_value(value).ok()
}

/// Resolve either a legacy numeric resource key or a canonical
/// `WorkspaceTerminalId` resource key into `(internal_mount_request, Option<WorkspaceTerminalId>)`.
/// Checks `u64` first because `WorkspaceTerminalId::parse` accepts numeric strings.
fn resolve_terminal_resource(
    key: &str,
    backend: Option<&dyn worker::TerminalBackend>,
) -> Option<(u64, Option<WorkspaceTerminalId>)> {
    if let Ok(request) = key.parse::<u64>() {
        return Some((request, None));
    }
    let id = WorkspaceTerminalId::parse(key).ok()?;
    let request = backend
        .and_then(|backend| backend.binding_by_terminal(&id))
        .map(|binding| binding.request)
        .unwrap_or_else(|| crate::binding::stable_mount_key(&id));
    Some((request, Some(id)))
}

/// Installs the Terminal panel.
#[derive(Default)]
pub struct TerminalPlugin {
    state: SharedState,
    synced: SyncedTerminalMetadata,
}

impl TerminalPlugin {
    pub fn new() -> Self {
        crate::i18n::register();
        Self::default()
    }
}

impl MorinoPlugin for TerminalPlugin {
    fn id(&self) -> &'static str {
        TERMINAL_KIND
    }

    fn register(&self, registry: &mut PluginRegistry) {
        let synced = Rc::new(self.synced.clone());
        registry.on_frame_ready(move |host| {
            host.services().register(synced.clone());
        });
        registry
            .register_provider(Rc::new(TerminalProvider {
                state: self.state.clone(),
                synced: self.synced.clone(),
            }))
            .expect("the terminal kind is registered once");
    }
}

struct TerminalProvider {
    state: SharedState,
    synced: SyncedTerminalMetadata,
}

impl PanelProvider for TerminalProvider {
    fn descriptor(&self) -> PanelDescriptor {
        PanelDescriptor::new(TERMINAL_KIND, SurfaceSlot::Tiling, MountMode::RetainedLayer)
            .persisted(true)
            .requires_backend(true)
            .close_order_weight(20)
            .listed_in_sidebar(true)
            .with_icon("terminal")
    }

    fn resource_for_synced_tab(
        &self,
        _workspace: &WorkspaceKey,
        key: &SyncedTabKey,
    ) -> Option<ResourceKey> {
        let SyncedTabKey::Terminal { terminal } = key else {
            return None;
        };
        Some(ResourceKey::new(
            TERMINAL_KIND,
            terminal.as_str().to_owned(),
        ))
    }

    fn synced_tab_for_resource(
        &self,
        _workspace: &WorkspaceKey,
        resource: &ResourceKey,
    ) -> Option<SyncedTabKey> {
        if resource.key.parse::<u64>().is_ok() {
            return None;
        }
        let terminal = WorkspaceTerminalId::parse(&resource.key).ok()?;
        Some(SyncedTabKey::Terminal { terminal })
    }

    fn synced_tab_persisted_label(
        &self,
        workspace: &WorkspaceKey,
        record: &SyncedTabRecord,
        existing: Option<&str>,
    ) -> Option<String> {
        if let Some(label) = existing {
            return Some(label.to_owned());
        }
        match (&record.key, &record.payload) {
            (
                SyncedTabKey::Terminal { terminal },
                SyncedTabPayload::Terminal { agent_kind, .. },
            ) => encode_saved_terminal_label(workspace, terminal, *agent_kind),
            _ => None,
        }
    }

    fn apply_synced_workspace_tabs(
        &self,
        workspace: &WorkspaceKey,
        tabs: &WorkspaceTabsState,
        services: &ServiceContainer,
    ) {
        let mut entries = HashMap::new();
        for record in &tabs.tabs {
            if let (
                SyncedTabKey::Terminal { terminal },
                SyncedTabPayload::Terminal {
                    osc_title,
                    agent_kind,
                    status,
                },
            ) = (&record.key, &record.payload)
            {
                entries.insert(
                    terminal.clone(),
                    SyncedTerminalInfo {
                        title: record.title.clone(),
                        osc_title: osc_title.clone(),
                        agent_kind: *agent_kind,
                        status: status.clone(),
                    },
                );
            }
        }
        self.synced
            .set_workspace_entries(workspace, entries.clone());
        if let Some(meta) = services.service::<SyncedTerminalMetadata>() {
            meta.set_workspace_entries(workspace, entries);
        }
    }

    fn add_menu_entries(&self, host: &HostBridge) -> Vec<AddMenuEntry> {
        let disabled = match self.state.get() {
            Some(state) => {
                let scope = state.scope.get_untracked();
                state.backend.is_none()
                    || !host.snapshot.connected.get_untracked()
                    || scope.workspace.is_none()
                    || scope.service.is_none()
            }
            None => true,
        };
        let mut entries = vec![AddMenuEntry {
            id: "open-terminal".into(),
            section: AddMenuSection::Primary,
            order: 10,
            icon: AddMenuIcon::Named("terminal"),
            label: UiText::from_ref(crate::i18n::TerminalMessage::ShellOpenTerminal),
            disabled,
        }];
        let cached = active_terminal_agents(host);
        let agent_entries = match cached.as_ref() {
            Some(snapshot) => {
                let mut agents: Vec<_> = snapshot
                    .terminal_agents
                    .iter()
                    .filter(|agent| agent.enabled)
                    .collect();
                agents.sort_by_key(|agent| agent.order);
                agents
                    .into_iter()
                    .enumerate()
                    .map(|(order, agent)| {
                        let kind = TerminalAgentKind::ALL
                            .iter()
                            .copied()
                            .find(|kind| kind.name() == agent.id);
                        let icon = match kind {
                            Some(kind) => {
                                AddMenuIcon::Element(Box::new(agent_icon(kind).into_element()))
                            }
                            None => {
                                let stem = std::path::Path::new(agent.executable.trim())
                                    .file_stem()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or("");
                                let mark = if !stem.is_empty() {
                                    agent_mark(stem).or_else(|| agent_mark(agent.id.trim()))
                                } else {
                                    agent_mark(agent.id.trim())
                                };
                                match mark {
                                    Some(mark) => AddMenuIcon::Element(Box::new(
                                        mark_icon(mark).into_element(),
                                    )),
                                    None => AddMenuIcon::Named("terminal"),
                                }
                            }
                        };
                        AddMenuEntry {
                            id: agent.id.clone().into(),
                            section: AddMenuSection::Agent,
                            order: order.min(u16::MAX as usize) as u16,
                            icon,
                            label: UiText::verbatim(agent.label.clone()),
                            disabled,
                        }
                    })
                    .collect::<Vec<_>>()
            }
            None => TerminalAgentKind::ALL
                .iter()
                .enumerate()
                .map(|(order, kind)| AddMenuEntry {
                    id: kind.name().into(),
                    section: AddMenuSection::Agent,
                    order: order as u16,
                    icon: AddMenuIcon::Element(Box::new(agent_icon(*kind).into_element())),
                    label: UiText::verbatim(agent_product_name(*kind)),
                    disabled,
                })
                .collect(),
        };
        entries.extend(agent_entries);
        entries
    }

    fn invoke_add_menu(&self, id: &str, placement: PlacementHint, host: HostBridge) {
        let agent = if id == "open-terminal" {
            None
        } else {
            match active_terminal_agents(&host) {
                Some(snapshot) => {
                    let Some(entry) = snapshot
                        .terminal_agents
                        .iter()
                        .find(|agent| agent.id == id && agent.enabled)
                    else {
                        return;
                    };
                    match TerminalAgentKind::ALL
                        .iter()
                        .copied()
                        .find(|kind| kind.name() == entry.id)
                    {
                        Some(kind) => Some(kind),
                        None => {
                            eprintln!(
                                "custom terminal agent {} cannot be launched directly yet; opening a plain terminal",
                                entry.id
                            );
                            None
                        }
                    }
                }
                None => {
                    let Some(kind) = TerminalAgentKind::ALL
                        .iter()
                        .find(|kind| kind.name() == id)
                        .copied()
                    else {
                        return;
                    };
                    Some(kind)
                }
            }
        };
        let state = shared_state(&self.state);
        if let Err(error) = state.open_terminal(&host, agent, placement) {
            let phase = host.snapshot.link_phase.get_untracked();
            match morino_ui_surface::plugin::evaluate_error_text(
                RequestKind::Mutation,
                &error,
                phase,
            ) {
                FailureDisposition::Silent => {}
                FailureDisposition::WakeSilently => {
                    host.dispatch(HostCommand::RequestReconnect);
                }
                FailureDisposition::WakeAndNotify(message) => {
                    host.dispatch(HostCommand::RequestReconnect);
                    host.dispatch(HostCommand::ShowToast {
                        message,
                        level: FeedbackLevel::Error,
                    });
                }
                FailureDisposition::Notify(message) => {
                    host.dispatch(HostCommand::ShowToast {
                        message,
                        level: FeedbackLevel::Error,
                    });
                }
            }
        }
    }

    fn instantiate(&self, resource: ResourceKey, host: HostBridge) -> Box<dyn PanelInstance> {
        let state = shared_state(&self.state);
        let (request, resource_terminal_id) =
            resolve_terminal_resource(&resource.key, state.backend.as_deref()).unwrap_or((0, None));
        let saved_label = host.saved_label().map(str::to_owned);
        let restored = restored_terminal(saved_label.as_deref());

        // The IME guard follows the native composition pin for this window.
        let composing = state.mounts.composing();
        let lease = Rc::new(RefCell::new(None::<GuardLease>));
        let guard_owner = host.clone();
        let guard_slot = lease.clone();
        effect(move || {
            if composing.get() {
                if guard_slot.borrow().is_none() {
                    *guard_slot.borrow_mut() =
                        Some(guard_owner.acquire_guard(GuardKind::ImeComposition));
                }
            } else {
                guard_slot.borrow_mut().take();
            }
        });

        let projections = state.mounts.projections();
        let binding_version = state.binding_version;
        let intent_state = state.clone();
        let copy = host.snapshot.locale;
        let synced_meta = self.synced.clone();
        let synced_id = resource_terminal_id.clone();
        let synced_restored_ws = restored.as_ref().map(|entry| entry.workspace.clone());
        let synced_host_ws = host.snapshot.workspace_id;
        let labels = computed(move || {
            let _ = binding_version.get();
            let shell_cwd = intent_state.mounts.cwd(request);
            let synced_info = synced_id.as_ref().and_then(|id| {
                let ws = intent_state
                    .backend
                    .as_ref()
                    .and_then(|backend| backend.binding(request))
                    .map(|binding| binding.scope.workspace().clone())
                    .or_else(|| synced_restored_ws.clone())
                    .or_else(|| {
                        synced_host_ws
                            .get()
                            .and_then(|raw| serde_json::from_str::<WorkspaceKey>(&raw).ok())
                    })?;
                synced_meta.get(&ws, id)
            });
            let local_agent_kind = intent_state
                .backend
                .as_ref()
                .and_then(|backend| backend.binding(request))
                .and_then(|binding| {
                    binding
                        .agent_intent
                        .as_ref()
                        .and_then(|restore| restore.kind())
                });
            let agent_kind = local_agent_kind.or_else(|| synced_info.as_ref()?.agent_kind);
            projections.with(|map| {
                let projection = map.get(&request).cloned();
                let has_local_projection = projection.is_some();
                let mut label = TerminalTab {
                    projection,
                    agent_kind,
                    copy: Some(copy),
                }
                .labels();
                if !has_local_projection && let Some(info) = synced_info {
                    let remote_title = info
                        .osc_title
                        .as_deref()
                        .map(morino_domain::workspace::normalize_osc_title)
                        .filter(|value| !value.is_empty())
                        .or_else(|| {
                            let normalized =
                                morino_domain::workspace::normalize_osc_title(&info.title);
                            (!normalized.is_empty()).then_some(normalized)
                        });
                    if let Some(remote_title) = remote_title {
                        label.agent = ui_kit::brand::match_osc_title(&remote_title);
                        label.title = remote_title.clone();
                        label.close_title = remote_title.clone();
                        label.accessibility = remote_title;
                    }
                }
                if label.title == crate::view::DEFAULT_TERMINAL_TAB_TITLE
                    && let Some(dir_name) = shell_cwd.as_deref().and_then(cwd_basename)
                {
                    label.title = dir_name.to_owned();
                    label.close_title = dir_name.to_owned();
                    label.accessibility = dir_name.to_owned();
                }
                label
            })
        });
        let title = computed(move || labels.with(|l| l.title.clone()));
        let close_title = computed(move || labels.with(|l| l.close_title.clone()));
        let accessibility = computed(move || labels.with(|l| l.accessibility.clone()));
        let agent = computed(move || labels.with(|l| l.agent));
        let dirty: Memo<bool> = computed(|| false);
        let status = state.tab_status(request);
        let reading_guard = Rc::new(Cell::new(true));
        {
            let focused = host.snapshot.focused;
            let foreground = host.snapshot.window_foreground;
            let reading_state = state.clone();
            let guard_ref = Rc::downgrade(&reading_guard);
            effect(move || {
                let Some(guard) = guard_ref.upgrade() else {
                    return;
                };
                if !guard.get() {
                    return;
                }
                let is_reading = focused.get() && foreground.get();
                reading_state.set_reading(request, is_reading);
            });
        }
        if state.backend.is_some() {
            let retire_state = state.clone();
            let retire_host = host.clone();
            let retire_resource = resource.clone();
            let retire_restored = restored.clone();
            let retire_terminal_id = resource_terminal_id.clone();
            let retired_once = Rc::new(Cell::new(false));
            let retire_guard = Rc::downgrade(&reading_guard);
            effect(move || {
                let Some(guard) = retire_guard.upgrade() else {
                    return;
                };
                if !guard.get() || retired_once.get() {
                    return;
                }
                let _ = retire_state.binding_version.get();
                let scope = retire_state.scope.get();
                if !retire_host.snapshot.connected.get() {
                    return;
                }
                let Some(backend) = retire_state.backend.as_deref() else {
                    return;
                };
                let live_binding = backend.binding(request);
                // Case 1: attach-only lookup proved the daemon PTY no longer exists.
                if live_binding
                    .as_ref()
                    .and_then(|binding| binding.controller.latest())
                    .is_some_and(|view| {
                        view.state == crate::controller::TerminalState::Failed && view.no_process
                    })
                {
                    retired_once.set(true);
                    backend.retire_binding(request);
                    retire_state.close_activity(request);
                    retire_host.dispatch(HostCommand::RetirePanel(retire_resource.clone()));
                    return;
                }
                // Case 2: authoritative `pty.list.v1` omits this terminal.
                let Some(service) = scope.service.as_ref() else {
                    return;
                };
                let target_ws = live_binding
                    .as_ref()
                    .map(|binding| binding.scope.workspace())
                    .or_else(|| retire_restored.as_ref().map(|entry| &entry.workspace))
                    .or(scope.workspace.as_ref());
                let Some(workspace) = target_ws else {
                    return;
                };
                if scope.workspace.as_ref() != Some(workspace) {
                    return;
                }
                if live_binding.as_ref().is_some_and(|binding| {
                    binding.scope.workspace() == workspace
                        && binding.controller.latest().is_some_and(|view| {
                            matches!(
                                view.state,
                                crate::controller::TerminalState::Launching
                                    | crate::controller::TerminalState::Running
                                    | crate::controller::TerminalState::Exited
                            )
                        })
                }) {
                    return;
                }
                let terminal_id = live_binding
                    .as_ref()
                    .map(|binding| binding.scope.terminal().clone())
                    .or_else(|| {
                        retire_restored
                            .as_ref()
                            .map(|entry| entry.saved.id().clone())
                    })
                    .or_else(|| retire_terminal_id.clone());
                let Some(terminal_id) = terminal_id else {
                    return;
                };
                if backend
                    .authoritative_live_terminals(workspace, service)
                    .is_some_and(|live_set| !live_set.contains(&terminal_id))
                {
                    retired_once.set(true);
                    backend.retire_binding(request);
                    retire_state.close_activity(request);
                    retire_host.dispatch(HostCommand::RetirePanel(retire_resource.clone()));
                }
            });
        }

        Box::new(TerminalInstance {
            request,
            saved_label,
            restored,
            resource_terminal_id,
            synced: self.synced.clone(),
            state,
            host,
            title,
            close_title,
            accessibility,
            agent,
            dirty,
            status,
            reading_guard,
            _guard: lease,
        })
    }

    fn close_summary(&self, targets: &[&dyn PanelInstance]) -> Option<ClosePromptItem> {
        let count = targets
            .iter()
            .filter(|panel| !matches!(panel.close_kind(), CloseKind::Direct))
            .count();
        close_summary_for_count(count)
    }

    fn workspace_statuses(&self) -> HashMap<WorkspaceKey, StatusLight> {
        let Some(state) = self.state.get() else {
            return HashMap::new();
        };
        state.workspace_statuses()
    }

    fn accepts_persisted(
        &self,
        resource: &ResourceKey,
        workspace_scope: Option<&str>,
        label: Option<&str>,
    ) -> bool {
        let backend = self.state.get().and_then(|state| state.backend.as_deref());
        let Some((request, terminal_id)) = resolve_terminal_resource(&resource.key, backend) else {
            return false;
        };
        if let Some(backend) = backend
            && let Some(binding) = backend.binding(request)
        {
            if let Some(scope_raw) = workspace_scope
                && let Ok(target_ws) = serde_json::from_str::<WorkspaceKey>(scope_raw)
            {
                return binding.scope.workspace() == &target_ws;
            }
            return true;
        }
        let Some(restored) = restored_terminal(label) else {
            return false;
        };
        if let Some(id) = terminal_id
            && restored.saved.id() != &id
        {
            return false;
        }
        if let Some(scope_raw) = workspace_scope {
            match serde_json::from_str::<WorkspaceKey>(scope_raw) {
                Ok(target_ws) => restored.workspace == target_ws,
                Err(_) => false,
            }
        } else {
            true
        }
    }
}

struct TerminalInstance {
    request: u64,
    saved_label: Option<String>,
    restored: Option<RestoredTerminal>,
    resource_terminal_id: Option<WorkspaceTerminalId>,
    synced: SyncedTerminalMetadata,
    state: Rc<TerminalBinding>,
    host: HostBridge,
    title: Memo<String>,
    close_title: Memo<String>,
    accessibility: Memo<String>,
    agent: Memo<Option<&'static ui_kit::brand::AgentMark>>,
    dirty: Memo<bool>,
    status: Memo<StatusLight>,
    reading_guard: Rc<Cell<bool>>,
    _guard: Rc<RefCell<Option<GuardLease>>>,
}

impl Drop for TerminalInstance {
    fn drop(&mut self) {
        self.reading_guard.set(false);
        self.state.set_reading(self.request, false);
    }
}

impl PanelInstance for TerminalInstance {
    fn header_divider(&self) -> PaneHeaderDivider {
        PaneHeaderDivider::None
    }

    fn mount(&self) -> AnyElement {
        let request = self.request;
        let state = self.state.clone();
        let host = self.host.clone();
        let binding_signal = signal_with(
            state
                .backend
                .as_ref()
                .and_then(|backend| backend.binding(request)),
            SignalEquals::Never,
        );
        let restored = self.restored.clone();
        let resource_terminal_id = self.resource_terminal_id.clone();
        let synced = self.synced.clone();
        if state.backend.is_some() || restored.is_some() || resource_terminal_id.is_some() {
            let watch_state = state.clone();
            let last_restore: Rc<RefCell<Option<(u64, ServiceId)>>> = Rc::new(RefCell::new(None));
            effect(move || {
                let _ = watch_state.binding_version.get();
                let current_incarnation =
                    binding_signal.with_untracked(|b| b.as_ref().map(|b| b.incarnation));
                let Some(backend) = watch_state.backend.as_ref() else {
                    return;
                };
                if let Some(next) = backend.binding(request) {
                    if current_incarnation != Some(next.incarnation) {
                        if watch_state.mounts.composing().get_untracked() {
                            return;
                        }
                        untracked(|| binding_signal.set(Some(next)));
                    }
                    return;
                }
                if current_incarnation.is_some() {
                    return;
                }
                if watch_state.mounts.composing().get_untracked() {
                    return;
                }
                let scope = watch_state.scope.get();
                let effective_restored = restored.clone().or_else(|| {
                    let id = resource_terminal_id.clone()?;
                    let workspace = scope.workspace.clone()?;
                    let synced_agent = synced.get(&workspace, &id).and_then(|info| info.agent_kind);
                    Some(RestoredTerminal {
                        workspace,
                        saved: SavedTerminal::from_parts(
                            id,
                            synced_agent.map(TerminalAgentRestore::new),
                        ),
                    })
                });
                let Some(restored) = effective_restored else {
                    return;
                };
                if scope.workspace.as_ref() != Some(&restored.workspace) {
                    return;
                }
                let Some(service) = scope.service.as_ref() else {
                    return;
                };
                let stamp = (scope.request, service.clone());
                if last_restore.borrow().as_ref() == Some(&stamp) {
                    return;
                }
                match backend.restore(
                    request,
                    scope.request,
                    &restored.workspace,
                    service,
                    restored.saved.clone(),
                ) {
                    Ok(Some(next)) if next.request == request => {
                        *last_restore.borrow_mut() = Some(stamp);
                        untracked(|| binding_signal.set(Some(next)));
                    }
                    Ok(_) => {
                        *last_restore.borrow_mut() = Some(stamp);
                    }
                    Err(_) => {}
                }
            });
        }

        view()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .h_full()
            .child(each(
                move || binding_signal.get().into_iter().collect::<Vec<_>>(),
                |binding| (binding.request, binding.incarnation),
                move |live_binding, _| {
                    let binding = live_binding.get_untracked();
                    let req = binding.request;
                    untracked(|| {
                        let theme = crate::view::presentation::Theme::for_current_preset(dark());
                        binding
                            .controller
                            .set_default_colors(theme.foreground, theme.background);
                    });
                    if let Some(backend) = &state.backend {
                        let _ = backend.launch_if_idle(req);
                    }
                    let mount = state.mounts.mount(req);
                    let composing = mount.composing();
                    let visible = host.snapshot.visible;
                    let focused = host.snapshot.focused;
                    let compact = host.snapshot.compact;
                    let copy = host.snapshot.locale;
                    let prefs = host.service::<ClientPreferencesService>();
                    let font_tokens = host.snapshot.font_tokens;
                    let font = computed(move || {
                        let is_compact = compact.get();
                        if let Some(prefs) = &prefs {
                            let (size, line_height) = prefs.mono_typography.get();
                            let size = if is_compact {
                                size.saturating_sub(2).max(11)
                            } else {
                                size
                            };
                            TerminalFont {
                                family: Some(prefs.mono_font_family.get()),
                                size: Some(f64::from(size)),
                                line_height_scale: line_height,
                            }
                        } else {
                            let mono = font_tokens.get().mono;
                            let size = if is_compact {
                                (mono.size - 2.0).max(11.0)
                            } else {
                                mono.size
                            };
                            TerminalFont {
                                family: Some(ui_kit::fonts::DEFAULT_MONO_FONT_STACK.to_owned()),
                                size: Some(f64::from(size)),
                                ..TerminalFont::default()
                            }
                        }
                    });
                    let focus_bridge = PanelFocus::current()
                        .unwrap_or_else(|| PanelFocus::new(move || visible.get() && focused.get()));
                    let open_file_host = host.clone();
                    let toast_host = host.clone();
                    let close_host = host.clone();
                    let leaf_id = host.snapshot.leaf_id;
                    let shell_cwd = mount.cwd();
                    let shell_progress = mount.progress();
                    let body = KIND.retained_body(
                        binding,
                        |leaf: TerminalLeaf| {
                            leaf.with_file_open(Rc::new(move |target| {
                                open_file_link(&open_file_host, target)
                            }))
                            .with_focus(focus_bridge)
                            .with_composing(composing)
                            .with_visibility(move || visible.get())
                            .with_touch_keys(compact)
                            .with_shell_cwd(shell_cwd)
                            .with_shell_progress(shell_progress)
                            .with_font(move || font.get())
                        },
                        RetainedTerminalHost {
                            copy,
                            recovery: Box::new(move |recovery| {
                                let last_failure = Cell::new(None::<u64>);
                                effect(move || {
                                    if let Some(failure) = recovery.failure.get()
                                        && last_failure.get() != Some(failure.id)
                                    {
                                        last_failure.set(Some(failure.id));
                                        let phase = toast_host.snapshot.link_phase.get_untracked();
                                        match morino_ui_surface::plugin::evaluate_error_text(
                                            RequestKind::Mutation,
                                            &failure.message,
                                            phase,
                                        ) {
                                            FailureDisposition::Silent => {}
                                            FailureDisposition::WakeSilently => {
                                                toast_host.dispatch(HostCommand::RequestReconnect);
                                            }
                                            FailureDisposition::WakeAndNotify(message) => {
                                                toast_host.dispatch(HostCommand::RequestReconnect);
                                                toast_host.dispatch(HostCommand::ShowToast {
                                                    message,
                                                    level: FeedbackLevel::Error,
                                                });
                                            }
                                            FailureDisposition::Notify(message) => {
                                                toast_host.dispatch(HostCommand::ShowToast {
                                                    message,
                                                    level: FeedbackLevel::Error,
                                                });
                                            }
                                        }
                                    }
                                });
                            }),
                            publish: Box::new(move |projection| mount.publish(projection)),
                            placement: leaf_id,
                            close_settled: Box::new(move |_| {
                                close_host.dispatch(HostCommand::CloseSelf);
                            }),
                        },
                    );
                    let focus = element_ref();
                    view()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.0))
                        .min_h(px(0.0))
                        .h_full()
                        .element_ref(&focus)
                        .child(ui_kit::native::clip_scope(focus, || 0.0, body))
                },
            ))
            .into_element()
    }

    fn persisted_label(&self) -> Option<String> {
        let Some(backend) = self.state.backend.as_ref() else {
            return self.saved_label.clone();
        };
        let Some(saved) = backend.saved(self.request) else {
            // The binding may not be restored yet; keep the label that was
            // restored from disk instead of dropping it on the first capture.
            return self.saved_label.clone();
        };
        let workspace = backend
            .binding(self.request)
            .map(|binding| binding.scope.workspace().clone())
            .or_else(|| {
                self.restored
                    .as_ref()
                    .map(|restored| restored.workspace.clone())
            })
            .or_else(|| {
                let raw = self.host.snapshot.workspace_id.get_untracked()?;
                serde_json::from_str::<WorkspaceKey>(&raw).ok()
            })?;
        encode_saved_terminal(&workspace, saved).or_else(|| self.saved_label.clone())
    }

    fn tab_presentation(&self) -> Option<TabPresentation> {
        let agent = self.agent;
        let status = self.status;
        let state = self.state.clone();
        let request = self.request;
        Some(TabPresentation {
            title: self.title,
            close_title: self.close_title,
            accessibility: self.accessibility,
            dirty: self.dirty,
            decoration: Rc::new(move || {
                let visible = computed(move || agent.get().is_some());
                let last = Cell::new(None::<&'static ui_kit::brand::AgentMark>);
                let retained = computed(move || {
                    if let Some(mark) = agent.get() {
                        last.set(Some(mark));
                    }
                    last.get()
                });
                let mark_slot = style::animated_leading_slot(
                    visible,
                    style::dimension::ICON,
                    style::dimension::ICON,
                    TAB_MARK_GAP,
                    0.0,
                    dynamic(move || match retained.get() {
                        Some(mark) => ui_kit::brand::mark_icon(mark).into_element(),
                        None => view().into_element(),
                    }),
                );
                let progress_state = state.clone();
                let progress = computed(move || progress_state.mounts.progress(request));
                let progress_bar = when(
                    move || progress.get().is_some(),
                    move || {
                        use crate::view::TerminalProgress;
                        view()
                            .w(px(18.0))
                            .h(px(2.0))
                            .ml(px(TAB_MARK_GAP))
                            .rounded(px(1.0))
                            .overflow_hidden()
                            .bg(style::surface_border())
                            .child(
                                view()
                                    .h_full()
                                    .w(move || {
                                        let width_pct = match progress.get() {
                                            Some(TerminalProgress::Normal(p))
                                            | Some(TerminalProgress::Error(Some(p)))
                                            | Some(TerminalProgress::Paused(Some(p))) => {
                                                f32::from(p).clamp(8.0, 100.0)
                                            }
                                            _ => 100.0,
                                        };
                                        Length::from(percentage(width_pct / 100.0))
                                    })
                                    .bg(move || {
                                        use morino_ui_kit::design::ColorRole;
                                        match progress.get() {
                                            Some(TerminalProgress::Error(_)) => {
                                                style::color(ColorRole::Danger)
                                            }
                                            Some(TerminalProgress::Paused(_)) => {
                                                style::color(ColorRole::Warning)
                                            }
                                            _ => style::color(ColorRole::Accent),
                                        }
                                    }),
                            )
                    },
                );
                view()
                    .flex_row()
                    .flex_none()
                    .items_center()
                    .child(style::status_glyph(status, "terminal"))
                    .child(mark_slot)
                    .child(progress_bar)
                    .into_element()
            }),
        })
    }

    fn header_badge(&self) -> Option<AnyElement> {
        let vcs = self.host.service::<WorkspaceVcsService>()?;
        let state = self.state.clone();
        let cwd_state = self.state.clone();
        let request = self.request;
        let restored_ws = self.restored.as_ref().map(|r| r.workspace.clone());
        let facts = computed(move || {
            let _ = state.binding_version.get();
            let ws = state
                .backend
                .as_ref()
                .and_then(|backend| backend.binding(request))
                .map(|binding| binding.scope.workspace().clone())
                .or_else(|| restored_ws.clone())
                .or_else(|| state.scope.get().workspace)?;
            vcs.0.summary_for(&ws)
        });
        let subdir = computed(move || {
            let _ = cwd_state.binding_version.get();
            let cwd = cwd_state.mounts.cwd(request)?;
            let root = cwd_state
                .backend
                .as_ref()
                .and_then(|backend| backend.binding(request))
                .map(|binding| binding.scope.root().to_path_buf())?;
            relative_cwd_label(&cwd, &root)
        });
        let branch = move || facts.get().and_then(|summary| summary.branch);
        let worktree = move || {
            facts.get().and_then(|summary| {
                summary.linked_worktree.then(|| {
                    summary
                        .worktree
                        .file_name()
                        .unwrap_or(summary.worktree.as_os_str())
                        .to_string_lossy()
                        .into_owned()
                })
            })
        };
        Some(
            view()
                .flex_row()
                .flex_none()
                .items_center()
                .gap(px(space::XS))
                .pr(px(space::XXS))
                .child(when(
                    move || subdir.get().is_some(),
                    move || {
                        morino_ui_kit::badge::context_chip(
                            "folder",
                            "pane-header-cwd-chip",
                            move || subdir.get().unwrap_or_default(),
                            move || subdir.get().unwrap_or_default(),
                        )
                    },
                ))
                .child(when(
                    move || branch().is_some(),
                    move || {
                        morino_ui_kit::badge::context_chip(
                            "git-branch",
                            "pane-header-branch-chip",
                            move || branch().unwrap_or_default(),
                            move || branch().unwrap_or_default(),
                        )
                    },
                ))
                .child(when(
                    move || worktree().is_some(),
                    move || {
                        morino_ui_kit::badge::context_chip_accent(
                            "worktree",
                            "pane-header-worktree-chip",
                            move || worktree().unwrap_or_default(),
                            move || worktree().unwrap_or_default(),
                        )
                    },
                ))
                .into_element(),
        )
    }

    fn tab_status(&self) -> Option<Memo<StatusLight>> {
        Some(self.status)
    }

    fn tab_renders_status(&self) -> bool {
        true
    }

    fn tab_sidebar_decoration(&self) -> Option<Rc<dyn Fn() -> AnyElement>> {
        let agent = self.agent;
        Some(Rc::new(move || {
            let visible = computed(move || agent.get().is_some());
            let last = Cell::new(None::<&'static ui_kit::brand::AgentMark>);
            let retained = computed(move || {
                if let Some(mark) = agent.get() {
                    last.set(Some(mark));
                }
                last.get()
            });
            style::animated_leading_slot(
                visible,
                style::dimension::ICON,
                style::dimension::ICON,
                space::XS,
                0.0,
                dynamic(move || {
                    retained.get().map_or_else(
                        || view().into_element(),
                        |mark| ui_kit::brand::mark_icon(mark).into_element(),
                    )
                }),
            )
            .into_element()
        }))
    }

    fn tab_sidebar_status(&self) -> Option<Rc<dyn Fn() -> AnyElement>> {
        let status = self.status;
        Some(Rc::new(move || {
            style::status_glyph(status, "terminal").into_element()
        }))
    }

    fn close_kind(&self) -> CloseKind {
        let request = self.request;
        let backend = self.state.backend.clone();
        self.state.mounts.projections().with(|projections| {
            close_kind(projections.get(&request), || {
                backend.as_ref().and_then(|b| b.close_state(request))
            })
        })
    }

    fn begin_close(&self) -> Result<Option<Box<dyn CloseJob>>, String> {
        let Some(backend) = &self.state.backend else {
            self.state.close_activity(self.request);
            return Ok(None);
        };
        if backend.unopened(self.request) {
            self.state.close_activity(self.request);
            return Ok(None);
        }
        let prompt = matches!(self.close_kind(), CloseKind::Confirm(_));
        backend.admit_close(self.request, prompt)
    }

    fn handle_action(&self, action: &str, payload: &Value) {
        match action {
            "focus" | "select" => {
                if let Some(key) = payload.as_str() {
                    self.host.dispatch(HostCommand::FocusPanel(ResourceKey::new(
                        TERMINAL_KIND,
                        key.to_owned(),
                    )));
                } else if let Some(request) = payload.as_u64() {
                    self.host.dispatch(HostCommand::FocusPanel(ResourceKey::new(
                        TERMINAL_KIND,
                        request.to_string(),
                    )));
                }
            }
            "open" => {
                let agent: Option<TerminalAgentKind> = payload
                    .get("agent")
                    .and_then(|agent| serde_json::from_value(agent.clone()).ok());
                let _ = self
                    .state
                    .open_terminal(&self.host, agent, PlacementHint::NewStage);
            }
            _ => {}
        }
    }
}

fn cwd_basename(cwd: &str) -> Option<&str> {
    cwd.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
}

fn relative_cwd_label(cwd: &str, root: &std::path::Path) -> Option<String> {
    let rel = std::path::Path::new(cwd).strip_prefix(root).ok()?;
    let parts: Vec<&str> = rel
        .components()
        .filter_map(|component| component.as_os_str().to_str())
        .filter(|part| !part.is_empty())
        .collect();
    if parts.is_empty() {
        return None;
    }
    if parts.len() <= 2 {
        Some(parts.join("/"))
    } else {
        Some(format!(
            "…/{}/{}",
            parts[parts.len() - 2],
            parts[parts.len() - 1]
        ))
    }
}

fn open_file_link(host: &HostBridge, target: &FileTarget) -> bool {
    host.service::<FileOpenHost>()
        .is_some_and(|service| (service.open)(target))
}

#[cfg(test)]
mod tests;
