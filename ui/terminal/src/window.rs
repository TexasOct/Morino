//! Window close, restore, persistence, activity, and toast recovery adapters for Terminal bindings.

use std::collections::HashMap;

use octarium_api::{ServiceId, WorkspaceKey};
use octarium_domain::workspace::WorkspacePanelPayload;
use octarium_ui_theme::occlusion::PopupExit;
use octarium_ui_window::{
    dock::tiling::LeafId,
    notifications::ToastContent,
    pane::PaneItem,
    placement::{Placements, ResourceIdentity},
    window::{
        close::{CloseHandle, CloseKind, ClosePromptItem},
        resource::ResourceKey,
        tab::activity::Observation,
    },
};

use crate::{
    binding::{BindingOwner, SavedTerminal, TerminalHandle},
    focus::WindowFocus,
    view::{
        ActivityScope, CloseSnapshot, ControllerSnapshot, KIND, TabProjection,
        TerminalInputRecovery, WindowMounts, close_kind, close_summary, tab_activity,
    },
};

/// Window-scoped terminal state registered in `WindowFeatureHandles`.
pub struct TerminalWindowState<C: Clone + PartialEq + 'static> {
    pub mounts: WindowMounts,
    pub focus: WindowFocus<C, PopupExit>,
}

impl<C: Clone + PartialEq + 'static> Clone for TerminalWindowState<C> {
    fn clone(&self) -> Self {
        Self {
            mounts: self.mounts,
            focus: self.focus,
        }
    }
}

impl<C: Clone + PartialEq + 'static> Default for TerminalWindowState<C> {
    fn default() -> Self {
        Self {
            mounts: WindowMounts::default(),
            focus: WindowFocus::default(),
        }
    }
}

pub fn confirms_terminal_close<O: BindingOwner>(
    terminal: Option<&TerminalHandle<O>>,
    projections: &HashMap<u64, TabProjection>,
    identity: &ResourceIdentity,
) -> bool {
    let ResourceIdentity::Terminal { binding_request } = identity else {
        return false;
    };
    terminal
        .and_then(|terminal| terminal.retained(*binding_request))
        .map(|binding| binding.request)
        .or_else(|| {
            projections
                .get(binding_request)
                .map(|binding| binding.request)
        })
        == Some(*binding_request)
}

pub fn admit_terminal_close<O: BindingOwner + 'static>(
    terminal: &TerminalHandle<O>,
    id: u64,
    identity: &ResourceIdentity,
) -> Result<Option<CloseHandle>, String> {
    let ResourceIdentity::Terminal { binding_request } = identity else {
        return Err("Terminal close identity mismatch".into());
    };
    let binding = terminal
        .retained(*binding_request)
        .ok_or("Terminal owner is unavailable")?;
    binding.close(id)
}

pub fn terminal_close_requirement<O: BindingOwner>(
    item: &PaneItem,
    terminal: Option<&TerminalHandle<O>>,
    projections: &HashMap<u64, TabProjection>,
) -> CloseKind {
    let Some(request) = item.as_terminal() else {
        return CloseKind::Direct;
    };
    let projection = projections.get(&request);
    close_kind(projection, || {
        let binding = terminal?.retained(request)?;
        binding.controller.latest().map(|view| view.state)
    })
}

pub fn terminal_close_summary<O: BindingOwner>(
    pane: Option<&[PaneItem]>,
    terminal: Option<&TerminalHandle<O>>,
    projections: &HashMap<u64, TabProjection>,
) -> Option<ClosePromptItem> {
    let snapshot = match pane {
        Some(items) => CloseSnapshot {
            tabs: items
                .iter()
                .filter_map(PaneItem::as_terminal)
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

impl<C: Clone + PartialEq + 'static> TerminalWindowState<C> {
    /// Whether an active terminal IME composition blocks window navigation.
    pub fn blocks_navigation(&self) -> bool {
        self.mounts.composing().get()
    }

    pub fn confirms_close<O: BindingOwner>(
        &self,
        terminal: Option<&TerminalHandle<O>>,
        identity: &ResourceIdentity,
    ) -> bool {
        self.mounts
            .projections()
            .with_untracked(|projections| confirms_terminal_close(terminal, projections, identity))
    }

    pub fn close_requirement<O: BindingOwner>(
        &self,
        item: &PaneItem,
        terminal: Option<&TerminalHandle<O>>,
    ) -> CloseKind {
        self.mounts
            .projections()
            .with_untracked(|projections| terminal_close_requirement(item, terminal, projections))
    }

    pub fn close_summary<O: BindingOwner>(
        &self,
        pane: Option<&[PaneItem]>,
        terminal: Option<&TerminalHandle<O>>,
    ) -> Option<ClosePromptItem> {
        self.mounts
            .projections()
            .with_untracked(|projections| terminal_close_summary(pane, terminal, projections))
    }

    /// Collect terminal tab activity observations and released keys for the window ledger.
    pub fn collect_activity<S>(
        &self,
        map_scope: impl Fn(ActivityScope) -> S,
        mut on_observed: impl FnMut((WorkspaceKey, ResourceKey), Observation<S>),
        mut on_released: impl FnMut((WorkspaceKey, ResourceKey)),
    ) {
        self.mounts.projections().with(|projections| {
            for (&binding, projection) in projections {
                let agent = projection.agent.get();
                let program = projection.program_status.and_then(|status| status.get());
                let key = (
                    projection.workspace.clone(),
                    PaneItem::terminal(binding).resource_key(),
                );
                match tab_activity(agent.as_deref(), program.as_ref()) {
                    Some(observed) => {
                        on_observed(key, observed.map_scope(&map_scope));
                    }
                    // An interrupted program reports nothing. Without this
                    // the last "working" state would outlive its source.
                    None => on_released(key),
                }
            }
        });
    }
}

/// Encode a retained terminal binding tab into its saved panel payload.
pub fn save_terminal_tab<O: BindingOwner>(
    terminal: Option<&TerminalHandle<O>>,
    item: &PaneItem,
) -> Option<WorkspacePanelPayload> {
    let request = item.as_terminal()?;
    let binding = terminal?.retained(request)?;
    Some(binding.saved().encode())
}

/// Decode and admit a saved terminal payload onto the observed workspace binding owner.
pub fn restore_terminal_tab<O: BindingOwner>(
    terminal: Option<&TerminalHandle<O>>,
    request: u64,
    workspace: &WorkspaceKey,
    service: &ServiceId,
    payload: WorkspacePanelPayload,
) -> Result<Option<PaneItem>, String> {
    let Some(saved) = SavedTerminal::decode(payload) else {
        return Ok(None);
    };
    let terminal = terminal.ok_or("Terminal workspace unavailable")?;
    let binding = terminal.restore(request, workspace, service, saved)?;
    Ok(Some(PaneItem::terminal(binding.request)))
}

/// Admit a restored terminal tab's native host when the workspace placement does not yet hold it.
pub fn restore_terminal_host(
    item: &PaneItem,
    workspace: &WorkspaceKey,
    leaf: LeafId,
    placements: &Placements,
    admit: impl FnOnce(PaneItem),
) {
    let Some(request) = item.as_terminal() else {
        return;
    };
    let placed = placements.resources.iter().any(|(resource, owner)| {
        &resource.workspace == workspace
            && *owner == leaf
            && matches!(
                resource.identity,
                ResourceIdentity::Terminal { binding_request } if binding_request == request
            )
    });
    if !placed {
        admit(PaneItem::terminal(request));
    }
}

/// Bridge one mounted terminal binding's input recovery state to window toast storage.
pub fn register_input_recovery_toast(
    recovery: TerminalInputRecovery,
    push: impl Fn(u64, ToastContent) + 'static,
    dismiss: impl Fn(u64) + 'static,
) {
    KIND.register_input_recovery(recovery, push, dismiss);
}
