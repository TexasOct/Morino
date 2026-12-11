//! Close, restore, persistence and activity helpers for Terminal bindings.
//!
//! The plugin owns the tab capability ([`crate::kernel`]); this module is the
//! shared logic a client uses when it implements the narrow
//! [`crate::kernel::TerminalServices`] port over its own window state. Nothing here
//! names a window type, a store slot or a placement identity enum.

use std::collections::HashMap;

use octarium_api::{ServiceId, WorkspaceKey};
use octarium_ui_window::{
    dock::tiling::LeafId,
    notifications::ToastContent,
    placement::{Placements, ResourcePlacementId},
    plugin::{ResourceId, TabItem},
    window::{
        close::{CloseHandle, CloseKind, ClosePromptItem},
        tab::activity::Observation,
    },
};

use crate::{
    binding::{BindingOwner, SavedTerminal, TerminalHandle},
    kernel::TerminalTabs,
    view::{
        ActivityScope, CloseSnapshot, ControllerSnapshot, KIND, TabProjection,
        TerminalInputRecovery, WindowMounts, close_kind, close_summary, tab_activity,
    },
};

/// The binding request a Terminal resource names, if it is one.
pub fn request_of(resource: &ResourceId) -> Option<u64> {
    if resource.kind != crate::view::KIND_ID {
        return None;
    }
    resource.key.parse().ok()
}

/// Whether the captured resource still matches the retained or projected owner.
pub fn confirms_terminal_close<O: BindingOwner>(
    terminal: Option<&TerminalHandle<O>>,
    projections: &HashMap<u64, TabProjection>,
    resource: &ResourceId,
) -> bool {
    let Some(request) = request_of(resource) else {
        return false;
    };
    terminal
        .and_then(|terminal| terminal.retained(request))
        .map(|binding| binding.request)
        .or_else(|| projections.get(&request).map(|binding| binding.request))
        == Some(request)
}

/// Admit the backend close for one exact Terminal resource.
pub fn admit_terminal_close<O: BindingOwner + 'static>(
    terminal: &TerminalHandle<O>,
    id: u64,
    resource: &ResourceId,
) -> Result<Option<CloseHandle>, String> {
    let Some(request) = request_of(resource) else {
        return Err("Terminal close resource mismatch".into());
    };
    let binding = terminal
        .retained(request)
        .ok_or("Terminal owner is unavailable")?;
    binding.close(id)
}

/// What closing one Terminal tab means before the user is asked.
pub fn terminal_close_requirement<O: BindingOwner>(
    item: &TabItem,
    terminal: Option<&TerminalHandle<O>>,
    projections: &HashMap<u64, TabProjection>,
) -> CloseKind {
    let Some(request) = TerminalTabs::request(item) else {
        return CloseKind::Direct;
    };
    let projection = projections.get(&request);
    close_kind(projection, || {
        let binding = terminal?.retained(request)?;
        binding.controller.latest().map(|view| view.state)
    })
}

/// One structured row for a window or pane close summary.
pub fn terminal_close_summary<O: BindingOwner>(
    items: Option<&[TabItem]>,
    terminal: Option<&TerminalHandle<O>>,
    projections: &HashMap<u64, TabProjection>,
) -> Option<ClosePromptItem> {
    let snapshot = match items {
        Some(items) => CloseSnapshot {
            tabs: items
                .iter()
                .filter_map(TerminalTabs::request)
                .filter_map(|request| projections.get(&request))
                .map(|entry| entry.state.get_untracked())
                .collect(),
            controllers: Vec::new(),
        },
        None => {
            let controllers = terminal.and_then(|terminal| {
                terminal.active_bindings().map(|bindings| {
                    bindings
                        .iter()
                        .map(|binding| ControllerSnapshot {
                            state: binding.controller.latest().map(|view| view.state),
                            generation: binding.controller.generation(),
                        })
                        .collect::<Vec<_>>()
                })
            });
            match controllers {
                Some(controllers) => CloseSnapshot {
                    tabs: Vec::new(),
                    controllers,
                },
                None => CloseSnapshot {
                    tabs: projections
                        .values()
                        .map(|entry| entry.state.get_untracked())
                        .collect(),
                    controllers: Vec::new(),
                },
            }
        }
    };
    close_summary(&snapshot)
}

/// The saved identity of one retained terminal tab.
pub fn saved_terminal<O: BindingOwner>(
    terminal: Option<&TerminalHandle<O>>,
    item: &TabItem,
) -> Option<SavedTerminal> {
    let request = TerminalTabs::request(item)?;
    terminal?.retained(request).map(|binding| binding.saved())
}

/// Admit a saved identity onto the observed workspace binding owner.
pub fn restore_terminal_tab<O: BindingOwner>(
    terminal: Option<&TerminalHandle<O>>,
    request: u64,
    workspace: &WorkspaceKey,
    service: &ServiceId,
    saved: SavedTerminal,
) -> Result<Option<TabItem>, String> {
    let terminal = terminal.ok_or("Terminal workspace unavailable")?;
    let binding = terminal.restore(request, workspace, service, saved)?;
    Ok(Some(TerminalTabs::item(binding.request, None)))
}

/// Admit a restored terminal tab's native host when the workspace placement
/// does not yet hold it.
pub fn restore_terminal_host(
    item: &TabItem,
    workspace: &WorkspaceKey,
    leaf: LeafId,
    placements: &Placements,
    admit: impl FnOnce(TabItem),
) {
    let Some(request) = TerminalTabs::request(item) else {
        return;
    };
    let resource = ResourcePlacementId {
        workspace: workspace.clone(),
        resource: TerminalTabs::resource(request),
    };
    if placements.resources.get(&resource) != Some(&leaf) {
        admit(item.clone());
    }
}

/// Collect terminal tab activity observations and released resources for the
/// window ledger.
pub fn collect_activity<S>(
    mounts: &WindowMounts,
    map_scope: impl Fn(ActivityScope) -> S,
    mut on_observed: impl FnMut((WorkspaceKey, ResourceId), Observation<S>),
    mut on_released: impl FnMut((WorkspaceKey, ResourceId)),
) {
    mounts.projections().with(|projections| {
        for (&binding, projection) in projections {
            let agent = projection.agent.get();
            let program = projection.program_status.and_then(|status| status.get());
            let key = (
                projection.workspace.clone(),
                TerminalTabs::resource(binding),
            );
            match tab_activity(agent.as_deref(), program.as_ref()) {
                Some(observed) => {
                    on_observed(key, observed.map_scope(&map_scope));
                }
                // An interrupted program reports nothing. Without this the
                // last "working" state would outlive its source.
                None => on_released(key),
            }
        }
    });
}

/// Bridge one mounted terminal binding's input recovery state to window toast storage.
pub fn register_input_recovery_toast(
    recovery: TerminalInputRecovery,
    push: impl Fn(u64, ToastContent) + 'static,
    dismiss: impl Fn(u64) + 'static,
) {
    KIND.register_input_recovery(recovery, push, dismiss);
}
