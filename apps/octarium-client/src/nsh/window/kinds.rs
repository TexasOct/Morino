//! The client's one dispatch over the window plugin kernel.
//!
//! Every question the Shell asks about a Dock tab goes through here: find the
//! installed plugin for the kind, build the call's context, and ask the one
//! capability that owns the answer. No caller sees a plugin's fields.

use super::{
    ViewState,
    drag::{Activation, Capture},
    feature_states,
    model::Status,
    tabs::{
        TabCopy,
        persistence::{SavedPayload, UNSUPPORTED_TAB},
        unsupported_close,
    },
};
use nsh_core::prelude::Memo;
use octarium_api::WorkspaceKey;
use octarium_domain::workspace::{BrowserTabId, BrowserUrl, WorkspacePanelPayload};
use octarium_ui_plugin_wire::{HostFacts, KindId};
use octarium_ui_theme::style::StatusLight;
use octarium_ui_window::{
    dock::{
        menu::DockMenuEntry,
        tiling::{Edge, LeafId},
    },
    placement::ResourcePlacementId,
    plugin::{self as kernel, ResourceId, SavedTab, TabItem},
    window::{
        EventBus,
        tab::{PollResult, Preparation, SettlePhase},
    },
};

/// Runs `answer` with the facts of one feature call.
///
/// The facts borrow this call's workspace and service, so they are handed to a
/// closure instead of returned.
/// Runs `answer` with this call's host facts.
fn with_host<R>(state: &ViewState, answer: impl FnOnce(HostFacts<'_>) -> R) -> R {
    let workspace = state.model.with_untracked(|model| model.selected.clone());
    let service = state.model.with_untracked(|model| model.service.clone());
    let host = HostFacts {
        request: state.model.with_untracked(|model| model.request),
        service: service.as_ref(),
        selected: workspace.as_ref(),
        connected: state.model.with_untracked(|model| model.connected),
        observing: state
            .model
            .with_untracked(|model| matches!(model.status, Status::Observing)),
        accepted_snapshot: false,
    };
    answer(host)
}

/// The plugin kernel's tab for `kind`, when the window installed one.
pub(crate) fn plugin_tab<'a>(
    state: &'a ViewState,
    kind: &KindId,
) -> Option<&'a dyn kernel::TabPlugin> {
    state.window.get()?.tab(kind)
}

/// Runs `answer` with the plugin context for one call.
pub(crate) fn with_plugin_tab_cx<R>(
    state: &ViewState,
    _leaf: Option<LeafId>,
    copy: Option<TabCopy>,
    answer: impl FnOnce(&kernel::TabCx<'_>) -> R,
) -> R {
    with_host(state, |host| {
        let commands: std::rc::Rc<dyn kernel::WindowCommands> = std::rc::Rc::new(state.clone());
        answer(&kernel::TabCx::new(host, &state.bus, &commands).with_copy(copy))
    })
}

/// The kernel tab is the only tab identity; no conversion is needed.
pub(crate) fn plugin_item(_state: &ViewState, item: &TabItem) -> Option<TabItem> {
    Some(item.clone())
}

/// The kernel tab is the only tab identity.
pub(crate) fn pane_item(item: &TabItem) -> Option<TabItem> {
    Some(item.clone())
}

/// A plugin-backed tab's merge key is its placement key.
pub(crate) fn merge_key(state: &ViewState, item: &TabItem) -> Option<String> {
    plugin_tab(state, &item.key.kind)?;
    Some(item.key.key.clone())
}

pub(crate) fn tab(
    state: &ViewState,
    item: &TabItem,
    status: Option<Memo<StatusLight>>,
    copy: Option<TabCopy>,
) -> Option<kernel::TabParts> {
    let plugin = plugin_tab(state, &item.key.kind)?;
    with_host(state, |host| {
        let commands: std::rc::Rc<dyn kernel::WindowCommands> = std::rc::Rc::new(state.clone());
        let cx = kernel::TabCx::new(host, &state.bus, &commands)
            .with_copy(copy)
            .with_status(status);
        plugin.presentation(&cx, item)
    })
}

pub(crate) fn requires_backend(state: &ViewState, kind: &KindId) -> bool {
    plugin_tab(state, kind).is_none_or(|plugin| plugin.requires_backend())
}

/// The native host a kind's body mounts, for host identity.
///
/// Body factories still live in the client's own table; the host name is the
/// part the layout and drop logic compare.
pub(crate) fn native_body(_state: &ViewState, kind: &KindId) -> Option<&'static str> {
    if kind == &octarium_ui_terminal::view::KIND_ID {
        Some("terminal")
    } else if kind == &octarium_ui_files::view::files::KIND_ID {
        Some("editor")
    } else {
        None
    }
}

/// Whether two placements share one close owner. The feature registered for the
/// identity answers; an unregistered kind keeps the exact record identity.
pub(crate) fn same_close_owner(
    state: &ViewState,
    a: &ResourcePlacementId,
    b: &ResourcePlacementId,
) -> bool {
    // A resource identity is workspace-local: the same kind and key in
    // another workspace is another owner, never the one being closed.
    if a.workspace != b.workspace {
        return false;
    }
    let Some(plugin) = plugin_tab(state, &a.resource.kind) else {
        return a.same_identity(b);
    };
    plugin.same_close_owner(&a.resource, &b.resource)
}

/// Runs the tab's own selection hook. `false` keeps the window's generic
/// navigation.
pub(crate) fn select(state: &ViewState, item: &TabItem) -> bool {
    let Some(plugin) = plugin_tab(state, &item.kind()) else {
        return false;
    };
    let leaf = Some(state.leaf_id());
    let Some(item) = plugin_item(state, item) else {
        return false;
    };
    with_plugin_tab_cx(state, leaf, None, |tab| {
        plugin.select(&kernel::CommandCx { tab: *tab, leaf }, &item)
    })
}

pub(crate) fn primary(state: &ViewState, workspace: Option<&WorkspaceKey>) -> Option<TabItem> {
    let _ = workspace;
    let host = state.window.get()?;
    // The caller asks for this leaf's primary, so the plugin host must be
    // scoped to the same leaf rather than defaulting to the first one.
    let leaf = Some(state.leaf_id());
    with_plugin_tab_cx(state, leaf, None, |tab| {
        host.tabs().find_map(|plugin| {
            plugin
                .primary(&kernel::CommandCx { tab: *tab, leaf })
                .and_then(|item| pane_item(&item))
        })
    })
}

/// Whether `kind` owns the primary surface, including while its primary tab is
/// absent.
pub(crate) fn is_primary(state: &ViewState, kind: &KindId) -> bool {
    plugin_tab(state, kind).is_some_and(|plugin| plugin.owns_primary())
}

pub(crate) fn restore_selection(state: &ViewState, item: &TabItem) -> bool {
    let Some(plugin) = plugin_tab(state, &item.kind()) else {
        return false;
    };
    let leaf = Some(state.leaf_id());
    let Some(item) = plugin_item(state, item) else {
        return false;
    };
    with_plugin_tab_cx(state, leaf, None, |tab| {
        plugin.restore_selection(&kernel::CommandCx { tab: *tab, leaf }, &item)
    })
}

pub(crate) fn restore_host(state: &ViewState, item: &TabItem, workspace: &WorkspaceKey) {
    let _ = workspace;
    let Some(plugin) = plugin_tab(state, &item.kind()) else {
        return;
    };
    let leaf = Some(state.leaf_id());
    let Some(item) = plugin_item(state, item) else {
        return;
    };
    with_plugin_tab_cx(state, leaf, None, |tab| {
        plugin.restore_host(&kernel::CommandCx { tab: *tab, leaf }, &item)
    });
}

pub(crate) fn pre_close(state: &ViewState, item: &TabItem) -> bool {
    let Some(plugin) = plugin_tab(state, &item.kind()) else {
        return false;
    };
    let leaf = Some(state.leaf_id());
    let Some(item) = plugin_item(state, item) else {
        return false;
    };
    with_plugin_tab_cx(state, leaf, None, |tab| {
        plugin.pre_close(&kernel::CommandCx { tab: *tab, leaf }, &item)
    })
}

pub(crate) fn after_drop(state: &ViewState, item: &TabItem) {
    let Some(plugin) = plugin_tab(state, &item.kind()) else {
        return;
    };
    let leaf = Some(state.leaf_id());
    let Some(item) = plugin_item(state, item) else {
        return;
    };
    with_plugin_tab_cx(state, leaf, None, |tab| {
        plugin.after_drop(&kernel::CommandCx { tab: *tab, leaf }, &item)
    });
}

/// Runs the feature's cleanup after a tab with no backend job left its
/// placement.
pub(crate) fn settle_local_close(state: &ViewState, item: &TabItem, _workspace: &WorkspaceKey) {
    let Some(plugin) = plugin_tab(state, &item.kind()) else {
        return;
    };
    let leaf = Some(state.leaf_id());
    let Some(item) = plugin_item(state, item) else {
        return;
    };
    with_plugin_tab_cx(state, leaf, None, |tab| {
        plugin.local_close(&kernel::CommandCx { tab: *tab, leaf }, &item)
    });
}

pub(crate) fn any_blocks_navigation(state: &ViewState) -> bool {
    let Some(host) = state.window.get() else {
        return false;
    };
    with_plugin_tab_cx(state, None, None, |tab| {
        host.tabs().any(|plugin| {
            plugin.blocks_navigation(&kernel::CommandCx {
                tab: *tab,
                leaf: None,
            })
        })
    })
}

/// The opaque authority a captured drag carries, if any.
pub(crate) fn drag_authority(
    state: &ViewState,
    item: &TabItem,
    workspace: &WorkspaceKey,
) -> Option<std::sync::Arc<dyn std::any::Any>> {
    let item = plugin_item(state, item)?;
    let plugin = plugin_tab(state, &item.key.kind)?;
    with_plugin_tab_cx(state, None, None, |tab| {
        plugin
            .authority(
                &kernel::DragCx {
                    tab: *tab,
                    workspace,
                    leaf: state.leaf_id(),
                },
                &item,
            )
            .map(kernel::DragAuthority::into_any)
    })
}

/// Whether a captured authority still matches live state.
pub(crate) fn drag_authority_is_current(state: &ViewState, capture: &Capture) -> bool {
    let (Some(item), Some(authority)) = (capture.item.as_ref(), capture.authority.clone()) else {
        return true;
    };
    let Some(item) = plugin_item(state, item) else {
        return true;
    };
    let Some(plugin) = plugin_tab(state, &item.key.kind) else {
        return true;
    };
    let authority = kernel::DragAuthority::from_shared(authority);
    with_plugin_tab_cx(state, None, None, |tab| {
        plugin.authority_current(
            &kernel::DragCx {
                tab: *tab,
                workspace: &capture.workspace,
                leaf: capture.source,
            },
            &authority,
        )
    })
}

pub(crate) fn drag_capture(state: &ViewState, item: &TabItem) -> Option<ResourcePlacementId> {
    let workspace = state.model.with(|model| model.selected.clone())?;
    let item = plugin_item(state, item)?;
    let plugin = plugin_tab(state, &item.key.kind)?;
    let resource = with_plugin_tab_cx(state, None, None, |tab| {
        plugin.identity(
            &kernel::DragCx {
                tab: *tab,
                workspace: &workspace,
                leaf: state.leaf_id(),
            },
            &item,
        )
    })?;
    Some(ResourcePlacementId {
        workspace,
        resource,
    })
}

pub(crate) fn prepare(
    state: &ViewState,
    capture: &Capture,
    target: LeafId,
    edge: Option<Edge>,
    index: Option<usize>,
) -> Preparation {
    let Some(item) = capture.item.as_ref() else {
        return Preparation::Ready;
    };
    let Some(item) = plugin_item(state, item) else {
        return Preparation::Ready;
    };
    let Some(plugin) = plugin_tab(state, &item.key.kind) else {
        return Preparation::Ready;
    };
    with_plugin_tab_cx(state, Some(capture.source), None, |tab| {
        plugin.prepare(
            &kernel::DragCx {
                tab: *tab,
                workspace: &capture.workspace,
                leaf: capture.source,
            },
            target,
            edge,
            index,
            capture,
        )
    })
}

pub(crate) fn poll(state: &ViewState, activation: &Activation) -> PollResult {
    let Some(plugin) = plugin_tab(state, &activation.kind) else {
        return PollResult::Ready;
    };
    with_plugin_tab_cx(state, None, None, |tab| {
        plugin.poll(
            &kernel::DragCx {
                tab: *tab,
                workspace: &activation.capture.workspace,
                leaf: activation.capture.source,
            },
            &kernel::DragPending::new(activation.pending.as_ref()),
            &activation.capture,
        )
    })
}

/// What closing `item` asks before the user is involved.
pub(crate) fn close_requirement(
    state: &ViewState,
    item: &TabItem,
) -> octarium_ui_window::window::close::CloseKind {
    use octarium_ui_window::window::close::CloseKind;
    let Some(item) = plugin_item(state, item) else {
        return CloseKind::Direct;
    };
    let Some(plugin) = plugin_tab(state, &item.key.kind) else {
        return CloseKind::Direct;
    };
    let Some(workspace) = state.selected_workspace.get_untracked() else {
        return CloseKind::Direct;
    };
    with_plugin_tab_cx(state, None, None, |tab| {
        plugin.requirement(
            &kernel::CloseCx {
                tab: *tab,
                workspace: &workspace,
            },
            &item,
        )
    })
}

/// One row per feature that has something to report, in registration order.
pub(crate) fn close_rows(
    state: &ViewState,
    pane: Option<&[TabItem]>,
) -> Vec<octarium_ui_window::window::close::ClosePromptItem> {
    let Some(host) = state.window.get() else {
        return Vec::new();
    };
    let Some(workspace) = state.selected_workspace.get_untracked() else {
        return Vec::new();
    };
    let items: Vec<TabItem> = pane
        .unwrap_or_default()
        .iter()
        .filter_map(|item| plugin_item(state, item))
        .collect();
    let all = pane.is_none();
    with_plugin_tab_cx(state, None, None, |tab| {
        host.tabs()
            .filter(|plugin| all || items.iter().any(|item| item.key.kind == plugin.id()))
            .filter_map(|plugin| {
                plugin.summary(
                    &kernel::CloseCx {
                        tab: *tab,
                        workspace: &workspace,
                    },
                    &items,
                )
            })
            .collect()
    })
}

pub(super) fn window_close_rows(
    state: &ViewState,
) -> Vec<octarium_ui_window::window::close::ClosePromptItem> {
    let mut rows = close_rows(state, None);
    rows.extend(
        octarium_ui_sessions::window::first_prompt::workspace::close_summary(
            state.first_send_pending(),
            || {
                feature_states()
                    .sessions()
                    .workspace_creation
                    .with_untracked(Option::is_some)
            },
        ),
    );
    rows
}

/// Files are asked about before processes are stopped.
pub(crate) fn close_order(
    state: &ViewState,
    resource: &ResourceId,
) -> octarium_ui_window::window::close::CloseOrder {
    plugin_tab(state, &resource.kind).map_or(
        octarium_ui_window::window::close::CloseOrder::Process,
        |plugin| plugin.order(),
    )
}

pub(crate) fn admits_close(state: &ViewState, resource: &ResourceId) -> bool {
    plugin_tab(state, &resource.kind).is_some()
}

/// The exact backend resource behind one item, from its registered feature.
pub(crate) fn resource(state: &ViewState, item: &TabItem) -> Option<ResourceId> {
    let plugin = plugin_tab(state, &item.kind())?;
    let item = plugin_item(state, item)?;
    with_plugin_tab_cx(state, None, None, |tab| {
        plugin.resource(
            &kernel::CommandCx {
                tab: *tab,
                leaf: None,
            },
            &item,
        )
    })
}

/// Whether the feature's tabs move as backend resources.
pub(crate) fn carries_resource(state: &ViewState, kind: &KindId) -> bool {
    plugin_tab(state, kind).is_some_and(|plugin| plugin.requires_backend())
}

/// Whether `item` is the tab for its feature's exact resource identity.
pub(crate) fn owns_resource(state: &ViewState, item: &TabItem, resource: &ResourceId) -> bool {
    let Some(plugin) = plugin_tab(state, &item.kind()) else {
        return false;
    };
    let Some(item) = plugin_item(state, item) else {
        return false;
    };
    plugin.owns_resource(&item, resource)
}

/// Every registered feature's add-menu contributions, in feature order.
pub(crate) fn add_menu(state: &ViewState) -> Vec<DockMenuEntry> {
    let Some(host) = state.window.get() else {
        return Vec::new();
    };
    with_plugin_tab_cx(state, None, None, |tab| {
        host.menus(&kernel::MenuCx {
            tab: *tab,
            leaf: None,
            copy: state.shell_copy(),
        })
        .unwrap_or_default()
        .into_iter()
        .map(|(kind, entry)| DockMenuEntry {
            kind,
            id: entry.id,
            section: entry.section,
            icon: entry.icon,
            label: entry.label,
            disabled: entry.disabled,
        })
        .collect()
    })
}

/// Act on one contribution, back through the feature that made it.
pub(crate) fn menu_action(state: &ViewState, kind: &KindId, id: &'static str) {
    if let Some(plugin) = plugin_tab(state, kind) {
        let leaf = Some(state.leaf_id());
        with_plugin_tab_cx(state, leaf, None, |tab| {
            plugin.menu_action(&kernel::CommandCx { tab: *tab, leaf }, id)
        });
        return;
    }
    let _ = (kind, id);
}

/// Whether `kind` closes only through a captured resource identity.
pub(crate) fn closes_with_captured_identity(state: &ViewState, kind: &KindId) -> bool {
    plugin_tab(state, kind).is_some_and(|plugin| plugin.requires_backend())
}

/// What closing one tab of `kind` leaves in the activity ledger.
pub(crate) fn closed_activity(
    state: &ViewState,
    kind: &KindId,
) -> octarium_ui_window::window::tab::activity::ClosedActivity {
    plugin_tab(state, kind).map_or(
        octarium_ui_window::window::tab::activity::ClosedActivity::Read,
        |plugin| plugin.closed_activity(),
    )
}

/// Every registered feature's observed rows after a model refresh.
pub(crate) fn observed(
    state: &ViewState,
    workspace: &WorkspaceKey,
) -> Vec<octarium_ui_window::window::reconcile::Observed> {
    let Some(host) = state.window.get() else {
        return Vec::new();
    };
    with_plugin_tab_cx(state, None, None, |tab| {
        host.tabs()
            .flat_map(|plugin| plugin.observed(&kernel::ObserveCx { tab: *tab }, workspace))
            .collect()
    })
}

/// The feature's own saved payload for an item.
pub(crate) fn save(
    state: &ViewState,
    workspace: &WorkspaceKey,
    item: &TabItem,
    _labels: &mut octarium_domain::workspace::SessionTabLabels,
) -> Option<SavedPayload> {
    let _ = workspace;
    let plugin = plugin_tab(state, &item.kind())?;
    let item = plugin_item(state, item)?;
    with_plugin_tab_cx(state, None, None, |cx| {
        let saved = plugin.save(&kernel::SaveCx { tab: *cx }, &item)?;
        Some(saved_payload(saved))
    })
}

/// Turn a plugin's opaque saved tab into the client's layout payload.
fn saved_payload(saved: SavedTab) -> SavedPayload {
    if saved.kind == octarium_ui_browser::tab::KIND_ID && saved.schema == 1 {
        let id = saved
            .payload
            .get("id")
            .cloned()
            .and_then(|value| serde_json::from_value::<BrowserTabId>(value).ok());
        if let Some(id) = id {
            let url = saved
                .payload
                .get("url")
                .filter(|value| !value.is_null())
                .cloned()
                .and_then(|value| serde_json::from_value::<BrowserUrl>(value).ok());
            return SavedPayload::Known(WorkspacePanelPayload::Browser { id, url });
        }
    }
    SavedPayload::Raw {
        kind: saved.kind.as_str().to_owned(),
        schema: saved.schema,
        payload: saved.payload,
    }
}

/// The first registered feature that restores this saved payload restores it.
pub(crate) fn restore(
    state: &ViewState,
    workspace: &WorkspaceKey,
    payload: octarium_domain::workspace::WorkspacePanelPayload,
) -> Result<TabItem, String> {
    let WorkspacePanelPayload::Browser { id, url } = &payload else {
        return Err(UNSUPPORTED_TAB.to_owned());
    };
    let saved = SavedTab::new(
        octarium_ui_browser::tab::KIND_ID,
        1,
        serde_json::json!({ "id": id, "url": url }),
    );
    restore_saved(state, workspace, saved)
}

/// The plugin that owns this saved envelope restores it.
pub(crate) fn restore_saved(
    state: &ViewState,
    workspace: &WorkspaceKey,
    saved: SavedTab,
) -> Result<TabItem, String> {
    let plugin = plugin_tab(state, &saved.kind).ok_or_else(|| UNSUPPORTED_TAB.to_owned())?;
    with_plugin_tab_cx(state, None, None, |cx| {
        plugin
            .restore(
                &kernel::RestoreCx {
                    tab: *cx,
                    workspace,
                },
                saved.clone(),
            )
            .and_then(|item| pane_item(&item))
            .ok_or_else(|| UNSUPPORTED_TAB.to_owned())
    })
}

pub(crate) fn checkpoints(state: &ViewState, resource: &ResourceId) -> bool {
    plugin_tab(state, &resource.kind).is_some_and(|plugin| plugin.checkpoint())
}

pub(crate) fn confirms(state: &ViewState, resource: &ResourceId) -> bool {
    let Some(plugin) = plugin_tab(state, &resource.kind) else {
        return true;
    };
    let Some(workspace) = state.selected_workspace.get_untracked() else {
        return true;
    };
    with_plugin_tab_cx(state, None, None, |tab| {
        plugin.confirms(
            &kernel::CloseCx {
                tab: *tab,
                workspace: &workspace,
            },
            resource,
        )
    })
}

pub(crate) fn settle_close(state: &ViewState, resource: &ResourcePlacementId, phase: SettlePhase) {
    let Some(plugin) = plugin_tab(state, &resource.resource.kind) else {
        return;
    };
    let Some(workspace) = state.selected_workspace.get_untracked() else {
        return;
    };
    with_plugin_tab_cx(state, None, None, |tab| {
        plugin.settle(
            &kernel::CloseCx {
                tab: *tab,
                workspace: &workspace,
            },
            resource,
            phase,
        )
    });
}

pub(crate) fn admit(
    state: &ViewState,
    id: u64,
    workspace: &WorkspaceKey,
    resource: &ResourceId,
) -> Result<Option<octarium_ui_window::window::close::CloseHandle>, String> {
    let Some(plugin) = plugin_tab(state, &resource.kind) else {
        return Err(unsupported_close());
    };
    with_plugin_tab_cx(state, None, None, |tab| {
        plugin.admit(
            &kernel::CloseCx {
                tab: *tab,
                workspace,
            },
            id,
            workspace,
            resource,
        )
    })
}

/// The bus, for callers that only pass it on.
pub(crate) fn bus(state: &ViewState) -> &EventBus {
    &state.bus
}

/// One browser tab id from a plugin tab key.
fn browser_id(key: &str) -> Option<BrowserTabId> {
    serde_json::from_value(serde_json::Value::String(key.to_owned())).ok()
}

/// The window actions a plugin may take, answered by this window.
impl kernel::WindowCommands for ViewState {
    fn select(&self, item: &TabItem) {
        if let Some(item) = pane_item(item) {
            super::pane::projection::Pane::new(self).select(item);
        }
    }

    fn place(&self, item: TabItem, leaf: Option<LeafId>) {
        // General placement: the owning feature admitted the item; the window
        // only decides where it lands.
        let leaf = leaf.unwrap_or_else(|| self.leaf_id());
        self.for_leaf(leaf.0).restore_pane_item(item);
    }

    fn toggle_maximized(&self, leaf: LeafId) {
        if self.navigation_blocked() {
            return;
        }
        self.for_leaf(leaf.0).activate();
        self.maximized_leaf.update(|current| {
            *current = if *current == Some(leaf) {
                None
            } else {
                Some(leaf)
            };
        });
    }

    fn request_close(&self, item: &TabItem) {
        if let Some(item) = pane_item(item) {
            super::pane::projection::Pane::new(self).close(&item);
        }
    }

    fn restore_host(&self, item: &TabItem) {
        let Some(item) = pane_item(item) else {
            return;
        };
        let Some(workspace) = self.selected_workspace.get_untracked() else {
            return;
        };
        ViewState::restore_host(self, &item.kind(), &item, &workspace);
    }
}
