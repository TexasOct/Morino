//! Window-local focus capabilities, keyed by logical tab and exact content kind.
use std::{cell::RefCell, rc::Rc, time::Instant};

use nsh_core::prelude::*;
use octarium_api::WorkspaceKey;
use octarium_domain::workspace::{FocusTarget, LayoutFocus};
use octarium_ui_terminal::focus::{Handoff, PopupStatus};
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
pub(crate) struct Request {
    workspace: WorkspaceKey,
    target: u64,
    authority: u64,
    service: Option<octarium_api::ServiceId>,
    leaf: super::LeafId,
    // A popup command additionally captures an exact projected resource.
    // Retain the authority fence even after the popup releases.
    resource: Option<ResourcePlacementId>,
    handoff: Handoff<PopupExit>,
}

fn popup_status(exit: &PopupExit) -> PopupStatus {
    match exit.state() {
        ExitState::Waiting => PopupStatus::Waiting,
        ExitState::Released => PopupStatus::Released,
        ExitState::Canceled => PopupStatus::Canceled,
    }
}

impl ViewState {
    /// Only an explicit command can await its own popup. Another acquisition
    /// (including a transient popup) revokes the exact exit witness.
    pub(crate) fn request_terminal_focus_after_popup(
        &self,
        request: u64,
        resource: ResourcePlacementId,
        exit: PopupExit,
    ) {
        if !self.navigation_blocked()
            && let Some(handoff) = Handoff::after_popup(exit, popup_status)
        {
            self.arm_terminal_focus(request, Some(resource), handoff);
        }
    }
    fn arm_terminal_focus(
        &self,
        target: u64,
        resource: Option<ResourcePlacementId>,
        handoff: Handoff<PopupExit>,
    ) {
        if let Some(workspace) = self.model.with_untracked(|m| m.selected.clone()) {
            self.focused_content.set(None);
            self.terminal_focus_request.set(Some(Request {
                workspace,
                target,
                authority: self.model.with_untracked(|m| m.request),
                service: self.model.with_untracked(|m| m.service.clone()),
                leaf: self.leaf_id(),
                resource,
                handoff,
            }));
        }
    }
    pub(crate) fn update_terminal_focus_blockers(&self, occlusion: Occlusion, other: bool) {
        let blocked = occlusion.blocked() || other;
        self.terminal_focus_blocked.set(blocked);
        if let Some(mut intent) = self.terminal_focus_request.get() {
            intent.handoff.update_blockers(
                blocked,
                || other || self.navigation_blocked(),
                popup_status,
            );
            if !intent.handoff.pending() {
                self.terminal_focus_request.set(None);
            }
        }
    }
    /// An explicit terminal command may hand focus to its native host once.
    /// Mount/restore/visibility changes alone never create this intent.
    pub(crate) fn request_terminal_focus(&self, request: u64) {
        if self.terminal_focus_blocked.get_untracked() {
            return;
        }
        self.arm_terminal_focus(request, None, Handoff::ready(Instant::now()));
    }

    pub(crate) fn try_terminal_focus(&self, request: u64, visible: bool) {
        let Some(mut intent) = self.terminal_focus_request.get_untracked() else {
            return;
        };
        if intent.target != request {
            return;
        }
        let workspace = intent.workspace.clone();
        let current = self.model.with_untracked(|m| {
            m.selected.as_ref() == Some(&workspace)
                && m.request == intent.authority
                && m.service == intent.service
        }) && !self.for_leaf(intent.leaf.0).primary_surface.get_untracked()
            && self
                .topology
                .with_untracked(|tree| tree.contains(intent.leaf) && tree.active() == intent.leaf)
            && self.placements.with_untracked(|p| {
                p.destinations
                    .get(&(workspace.clone(), intent.leaf))
                    .is_some_and(|d| d.selected == Some(PaneItem::terminal(request)))
            })
            && intent.resource.as_ref().is_none_or(|resource| {
                self.terminal_mounts
                    .projections()
                    .with_untracked(|p| p.get(&request).is_some_and(|p| p.request == request))
                    && self.connection.as_ref().is_none_or(|connection| {
                        connection
                            .retained_terminal(request)
                            .is_some_and(|binding| {
                                binding.scope.workspace() == &workspace
                                    && !binding.retired.load(std::sync::atomic::Ordering::Acquire)
                            })
                    })
                    && self
                        .observed_drag_resource(&PaneItem::terminal(request))
                        .is_some_and(|current| current.same_close_owner(resource))
                    && self.placements.with_untracked(|p| {
                        p.resources.iter().any(|(current, leaf)| {
                            *leaf == intent.leaf && current.same_close_owner(resource)
                        })
                    })
            });
        if !current
            || self.page.get_untracked() != Page::Workspace
            || self.navigation_blocked()
            || self
                .closes
                .with_untracked(|q| q.unavailable || !q.requests.is_empty())
        {
            self.terminal_focus_request.set(None);
            return;
        }
        let before = intent.handoff.clone();
        let attempt = intent.handoff.poll(
            Instant::now(),
            visible,
            self.terminal_focus_blocked.get_untracked(),
            popup_status,
        );
        if !intent.handoff.pending() {
            self.terminal_focus_request.set(None);
        }
        if !attempt {
            return;
        }
        if intent.handoff != before {
            // Publish popup release even if the registry has no callback yet:
            // blockers now cancel it as ready, and retries share one deadline.
            self.terminal_focus_request.set(Some(intent.clone()));
            if self.terminal_focus_blocked.get_untracked() {
                self.terminal_focus_request.set(None);
                return;
            }
        }
        let leaf = self.placements.with_untracked(|p| {
            p.destinations.iter().find_map(|((w, leaf), d)| {
                (w == &workspace && d.selected == Some(PaneItem::terminal(request)))
                    .then_some(*leaf)
            })
        });
        if let Some(leaf) = leaf.filter(|leaf| {
            *leaf == intent.leaf
                && self
                    .topology
                    .with_untracked(|tree| tree.contains(*leaf) && tree.active() == *leaf)
        }) {
            let focus = LayoutFocus {
                leaf: leaf.0 as u32,
                target: FocusTarget::Terminal,
            };
            intent
                .handoff
                .acknowledge(self.restore_content_focus(&workspace, &focus));
            if !intent.handoff.pending() {
                self.terminal_focus_request.set(None);
            }
        } else {
            self.terminal_focus_request.set(None);
        }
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
