//! Window-local focus capabilities, keyed by logical tab and exact content kind.
use std::{cell::RefCell, rc::Rc};

use nsh_core::prelude::*;
use octarium_api::WorkspaceKey;
use octarium_domain::workspace::{FocusTarget, LayoutFocus};
use octarium_ui_terminal::focus::PopupStatus;
use octarium_ui_theme::occlusion::{ExitState, Occlusion, PopupExit};

use super::{
    Page, ViewState,
    pane::{item::PaneItem, placement::ResourcePlacementId, projection::Pane},
};

#[cfg(test)]
mod tests;

pub(crate) type Restore = Rc<dyn Fn()>;
pub(crate) type Registry = Rc<RefCell<Vec<(WorkspaceKey, PaneItem, FocusTarget, Restore)>>>;

#[derive(Clone, PartialEq)]
pub(crate) struct Capture {
    workspace: WorkspaceKey,
    authority: u64,
    service: Option<octarium_api::ServiceId>,
    leaf: super::LeafId,
    // A popup command additionally captures an exact projected resource.
    // Retain the authority fence even after the popup releases.
    resource: Option<ResourcePlacementId>,
}

fn popup_status(exit: &PopupExit) -> PopupStatus {
    match exit.state() {
        ExitState::Waiting => PopupStatus::Waiting,
        ExitState::Released => PopupStatus::Released,
        ExitState::Canceled => PopupStatus::Canceled,
    }
}

impl ViewState {
    /// Only an explicit command can await its own popup.
    pub(crate) fn request_terminal_focus_after_popup(
        &self,
        request: u64,
        resource: ResourcePlacementId,
        exit: PopupExit,
    ) {
        self.terminal_window().focus.request_after_popup(
            request,
            exit,
            popup_status,
            self.navigation_blocked(),
            || self.terminal_focus_capture(Some(resource)),
        );
    }

    fn terminal_focus_capture(&self, resource: Option<ResourcePlacementId>) -> Option<Capture> {
        let workspace = self.model.with_untracked(|m| m.selected.clone())?;
        self.focused_content.set(None);
        Some(Capture {
            workspace,
            authority: self.model.with_untracked(|m| m.request),
            service: self.model.with_untracked(|m| m.service.clone()),
            leaf: self.leaf_id(),
            resource,
        })
    }

    pub(crate) fn update_terminal_focus_blockers(&self, occlusion: Occlusion, other: bool) {
        self.terminal_window().focus.update_blockers(
            occlusion.blocked() || other,
            || other || self.navigation_blocked(),
            popup_status,
        );
    }

    pub(crate) fn request_terminal_focus(&self, request: u64) {
        self.terminal_window()
            .focus
            .request(request, || self.terminal_focus_capture(None));
    }

    pub(crate) fn try_terminal_focus(&self, request: u64, visible: bool) {
        self.terminal_window().focus.poll(
            request,
            visible,
            popup_status,
            |intent| {
                let workspace = &intent.workspace;
                let current = self.model.with_untracked(|m| {
                    m.selected.as_ref() == Some(workspace)
                        && m.request == intent.authority
                        && m.service == intent.service
                }) && !self.for_leaf(intent.leaf.0).primary_surface.get_untracked()
                    && self.topology.with_untracked(|tree| {
                        tree.contains(intent.leaf) && tree.active() == intent.leaf
                    })
                    && self.placements.with_untracked(|p| {
                        p.destinations
                            .get(&(workspace.clone(), intent.leaf))
                            .is_some_and(|d| d.selected == Some(PaneItem::terminal(request)))
                    })
                    && intent.resource.as_ref().is_none_or(|resource| {
                        self.terminal_window()
                            .mounts
                            .projections()
                            .with_untracked(|p| {
                                p.get(&request).is_some_and(|p| p.request == request)
                            })
                            && self.connection.as_ref().is_none_or(|connection| {
                                connection
                                    .feature::<crate::nsh::window::TerminalHandle>()
                                    .and_then(|terminal| terminal.retained(request))
                                    .is_some_and(|binding| {
                                        binding.scope.workspace() == workspace
                                            && !binding
                                                .retired
                                                .load(std::sync::atomic::Ordering::Acquire)
                                    })
                            })
                            && self
                                .observed_drag_resource(&PaneItem::terminal(request))
                                .is_some_and(|current| {
                                    crate::nsh::window::kinds::same_close_owner(
                                        self, &current, resource,
                                    )
                                })
                            && self.placements.with_untracked(|p| {
                                p.resources.iter().any(|(current, leaf)| {
                                    *leaf == intent.leaf
                                        && crate::nsh::window::kinds::same_close_owner(
                                            self, current, resource,
                                        )
                                })
                            })
                    });
                current
                    && self.page.get_untracked() == Page::Workspace
                    && !self.navigation_blocked()
                    && !self
                        .closes
                        .with_untracked(|q| q.unavailable || !q.requests.is_empty())
            },
            |intent| {
                let workspace = &intent.workspace;
                let leaf = self.placements.with_untracked(|p| {
                    p.destinations.iter().find_map(|((w, leaf), d)| {
                        (w == workspace && d.selected == Some(PaneItem::terminal(request)))
                            .then_some(*leaf)
                    })
                });
                let leaf = leaf.filter(|leaf| {
                    *leaf == intent.leaf
                        && self
                            .topology
                            .with_untracked(|tree| tree.contains(*leaf) && tree.active() == *leaf)
                })?;
                let focus = LayoutFocus {
                    leaf: leaf.0 as u32,
                    target: FocusTarget::Terminal,
                };
                Some(self.restore_content_focus(workspace, &focus))
            },
        );
    }

    pub(crate) fn register_content_focus(
        &self,
        workspace: WorkspaceKey,
        item: PaneItem,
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
        item: &PaneItem,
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
