//! Window-local focus capabilities, keyed by logical tab and exact content kind.
//!
//! The window owns the registry of restore callbacks and the placement lookup;
//! the terminal crate owns when a captured handoff stops being current.
use crate::nsh::window::feature_states;
use std::{cell::RefCell, rc::Rc};

use nsh_core::prelude::*;
use octarium_api::WorkspaceKey;
use octarium_domain::workspace::{FocusTarget, LayoutFocus};
use octarium_ui_terminal::focus::{Arming, Capture, Facts};
use octarium_ui_theme::occlusion::{Occlusion, PopupExit};

use super::{
    Page, ViewState,
    pane::{placement::ResourcePlacementId, projection::Pane},
};
use octarium_ui_window::plugin::TabItem;

#[cfg(test)]
mod tests;

pub(crate) type Restore = Rc<dyn Fn()>;
pub(crate) type Registry = Rc<RefCell<Vec<(WorkspaceKey, TabItem, FocusTarget, Restore)>>>;

impl ViewState {
    /// Only an explicit command can await its own popup.
    pub(crate) fn request_terminal_focus_after_popup(
        &self,
        request: u64,
        resource: ResourcePlacementId,
        exit: PopupExit,
    ) {
        feature_states().terminal().focus.request_after_popup(
            request,
            exit,
            self.navigation_blocked(),
            || self.terminal_focus_capture(Some(resource)),
        );
    }

    /// The authority one command arms its handoff with, or none without an
    /// observed workspace.
    fn terminal_focus_capture(&self, resource: Option<ResourcePlacementId>) -> Option<Capture> {
        let leaf = self.leaf_id();
        let capture = self.model.with_untracked(|model| {
            Arming {
                workspace: model.selected.as_ref(),
                request: model.request,
                service: model.service.as_ref(),
                leaf,
            }
            .capture(resource)
        });
        if capture.is_some() {
            self.focused_content.set(None);
        }
        capture
    }

    pub(crate) fn update_terminal_focus_blockers(&self, occlusion: Occlusion, other: bool) {
        feature_states()
            .terminal()
            .focus
            .update_blockers(occlusion.blocked() || other, || {
                other || self.navigation_blocked()
            });
    }

    pub(crate) fn request_terminal_focus(&self, request: u64) {
        feature_states()
            .terminal()
            .focus
            .request(request, || self.terminal_focus_capture(None));
    }

    pub(crate) fn try_terminal_focus(&self, request: u64, visible: bool) {
        // One frame's poll of the retained intent, through the task protocol.
        use octarium_ui_window::window::task::{Task, TaskCx};

        let task = octarium_ui_terminal::focus::FocusTask::new(
            feature_states().terminal().focus,
            request,
            move || visible,
            {
                let state = self.clone();
                move |capture: &octarium_ui_terminal::focus::Capture| {
                    capture.current(&state.terminal_focus_facts(request, capture))
                }
            },
            {
                let state = self.clone();
                move |capture: &octarium_ui_terminal::focus::Capture| {
                    Some(state.restore_content_focus(&capture.workspace, &capture.target()))
                }
            },
        );
        let cancelled = || false;
        let _ = task.poll(&TaskCx {
            phase: octarium_ui_window::window::FramePhase::Frame,
            cancelled: &cancelled,
        });
    }

    /// One handoff's facts.
    ///
    /// Identity and layout stay with the window and the conjunction over them
    /// lives in `octarium-ui-terminal`. The pinned-resource facts are only read
    /// when the capture has a resource, and `current` only reads them then too.
    fn terminal_focus_facts(&self, request: u64, capture: &Capture) -> Facts {
        let workspace = capture.workspace.clone();
        let leaf = capture.leaf;
        let tab = octarium_ui_terminal::kernel::TerminalTabs::item(request, None);
        let (selected, observation, service) = self
            .model
            .with_untracked(|model| (model.selected.clone(), model.request, model.service.clone()));
        let (mount_current, retained_live, same_owner) =
            capture
                .resource
                .as_ref()
                .map_or((false, false, false), |resource| {
                    (
                        feature_states()
                            .terminal()
                            .mounts()
                            .projections()
                            .with_untracked(|projections| {
                                projections
                                    .get(&request)
                                    .is_some_and(|projection| projection.request == request)
                            }),
                        self.connection.as_ref().is_none_or(|connection| {
                            connection
                                .feature::<crate::nsh::window::TerminalHandle>()
                                .and_then(|terminal| terminal.retained(request))
                                .is_some_and(|binding| {
                                    binding.scope.workspace() == &workspace
                                        && !binding
                                            .retired
                                            .load(std::sync::atomic::Ordering::Acquire)
                                })
                        }),
                        self.observed_drag_resource(&tab).is_some_and(|current| {
                            crate::nsh::window::kinds::same_close_owner(self, &current, resource)
                        }) && self.placements.with_untracked(|placements| {
                            placements.resources.iter().any(|(current, owner)| {
                                *owner == leaf
                                    && crate::nsh::window::kinds::same_close_owner(
                                        self, current, resource,
                                    )
                            })
                        }),
                    )
                });
        Facts {
            selected,
            request: observation,
            service,
            primary_surface: self.for_leaf(leaf.0).primary_surface.get_untracked(),
            leaf_active: self
                .topology
                .with_untracked(|tree| tree.contains(leaf) && tree.active() == leaf),
            tab_selected: self.placements.with_untracked(|placements| {
                placements
                    .destinations
                    .get(&(workspace, leaf))
                    .is_some_and(|destination| destination.selected.as_ref() == Some(&tab))
            }),
            mount_current,
            retained_live,
            same_owner,
            workspace_page: self.page.get_untracked() == Page::Workspace,
            unblocked: !self.navigation_blocked(),
            closes_clear: !self
                .closes
                .with_untracked(|queue| queue.unavailable || !queue.requests.is_empty()),
        }
    }

    pub(crate) fn register_content_focus(
        &self,
        workspace: WorkspaceKey,
        item: TabItem,
        target: FocusTarget,
        restore: Restore,
    ) {
        let mut refs = self.content_focus.borrow_mut();
        refs.retain(|(w, i, t, _)| w != &workspace || i != &item || *t != target);
        refs.push((workspace.clone(), item.clone(), target, restore.clone()));
        let refs = self.content_focus.clone();
        cleanup(move || {
            refs.borrow_mut().retain(|(w, i, t, callback)| {
                w != &workspace || i != &item || *t != target || !Rc::ptr_eq(callback, &restore)
            })
        });
    }

    pub(crate) fn observe_content_focus(
        &self,
        workspace: &WorkspaceKey,
        item: &TabItem,
        target: FocusTarget,
    ) {
        if self
            .model
            .with_untracked(|m| m.selected.as_ref() != Some(workspace))
        {
            return;
        }
        let owner = self.placements.with_untracked(|p| {
            p.destinations.iter().find_map(|((w, leaf), d)| {
                (w == workspace && d.selected.as_ref() == Some(item)).then_some(*leaf)
            })
        });
        if let Some(leaf) = owner.filter(|leaf| self.topology.with_untracked(|t| t.contains(*leaf)))
        {
            self.for_leaf(leaf.0).activate();
            self.focused_content.set(Some((
                workspace.clone(),
                LayoutFocus {
                    leaf: leaf.0 as u32,
                    target,
                },
            )));
        }
    }

    pub(crate) fn restore_content_focus(
        &self,
        workspace: &WorkspaceKey,
        focus: &LayoutFocus,
    ) -> bool {
        if self.page.get_untracked() != Page::Workspace || self.navigation_blocked() {
            return false;
        }
        let owner = self.for_leaf(focus.leaf as usize);
        let selected = Pane::new(&owner).selected().get_untracked();
        let restore = self
            .content_focus
            .borrow()
            .iter()
            .find_map(|(w, item, target, restore)| {
                (w == workspace && Some(item) == selected.as_ref() && target == &focus.target)
                    .then(|| restore.clone())
            });
        if let Some(restore) = restore {
            restore();
            return self.focused_content.with_untracked(|current| {
                current
                    .as_ref()
                    .is_some_and(|(w, observed)| w == workspace && observed == focus)
            });
        }
        if focus.target == FocusTarget::Pane
            && let Some(element) = self
                .leaf_focus
                .with_untracked(|refs| refs.get(&owner.leaf_id()).copied())
        {
            element.focus();
            return true;
        }
        false
    }
}
