//! Window close behavior adapters for Terminal bindings.

use std::collections::HashMap;

use octarium_ui_surface::window::close::{CloseHandle, CloseKind, ClosePromptItem};
use octarium_ui_theme::occlusion::PopupExit;
use octarium_ui_window::{feature::WindowFeature, pane::PaneItem, placement::ResourceIdentity};

use crate::{
    binding::{BindingOwner, TerminalHandle},
    focus::WindowFocus,
    view::{
        CloseSnapshot, ControllerSnapshot, TabProjection, WindowMounts, close_kind, close_summary,
    },
};

/// Window-scoped terminal state registered as a `WindowFeature` plugin.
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

impl<C: Clone + PartialEq + 'static> WindowFeature for TerminalWindowState<C> {
    fn id(&self) -> &'static str {
        "terminal"
    }

    fn blocks_navigation(&self) -> bool {
        self.mounts.composing().get()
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
