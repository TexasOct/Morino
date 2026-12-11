//! One explicit focus handoff to a retained terminal host. The client owns the
//! target and the window facts; this crate owns waiting, expiry, revalidation
//! and completion. Time and popup observations are supplied by the caller.

use std::time::{Duration, Instant};

use octarium_api::{ServiceId, WorkspaceKey};
use octarium_domain::workspace::{FocusTarget, LayoutFocus};
use octarium_ui_theme::occlusion::{ExitState, PopupExit};
use octarium_ui_window::{dock::tiling::LeafId, placement::ResourcePlacementId};

mod window;
pub use window::{FocusProgress, FocusTask, WindowFocus};

#[cfg(test)]
mod tests;

const READY_TIMEOUT: Duration = Duration::from_secs(3);

/// The observation of the exact popup exit witness captured by the command.
#[derive(Clone, Copy)]
pub enum PopupStatus {
    Waiting,
    Released,
    Canceled,
}

/// The exit witness of the popup whose release this handoff waits for.
pub fn popup_status(exit: &PopupExit) -> PopupStatus {
    match exit.state() {
        ExitState::Waiting => PopupStatus::Waiting,
        ExitState::Released => PopupStatus::Released,
        ExitState::Canceled => PopupStatus::Canceled,
    }
}

/// What the window knows when a command arms one handoff.
///
/// The window owns observation identity and layout, so it supplies these; the
/// absent workspace is its own refusal to arm anything.
pub struct Arming<'a> {
    pub workspace: Option<&'a WorkspaceKey>,
    pub request: u64,
    pub service: Option<&'a ServiceId>,
    pub leaf: LeafId,
}

impl Arming<'_> {
    pub fn capture(&self, resource: Option<ResourcePlacementId>) -> Option<Capture> {
        Some(Capture {
            workspace: self.workspace?.clone(),
            authority: self.request,
            service: self.service.cloned(),
            leaf: self.leaf,
            resource,
        })
    }
}

/// The authority one handoff was armed with.
///
/// A popup command additionally captures the exact projected resource and keeps
/// that fence after its popup releases.
#[derive(Clone, PartialEq)]
pub struct Capture {
    pub workspace: WorkspaceKey,
    pub authority: u64,
    pub service: Option<ServiceId>,
    pub leaf: LeafId,
    pub resource: Option<ResourcePlacementId>,
}

/// Every window fact a captured handoff is revalidated against.
///
/// The window reads one conjunct each and hands them over, so the conjunction
/// lives here instead of in a closure the window happens to write. The
/// workspace, request and service are owned copies because the window's model
/// is a signal value that cannot be borrowed past its read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    /// The workspace the window currently shows.
    pub selected: Option<WorkspaceKey>,
    /// The observation request the window currently accepts.
    pub request: u64,
    /// The daemon the window currently observes.
    pub service: Option<ServiceId>,
    /// The captured leaf shows something other than its primary surface.
    pub primary_surface: bool,
    /// The captured leaf is still in the topology and is the active leaf.
    pub leaf_active: bool,
    /// The captured leaf's selected tab is this terminal.
    pub tab_selected: bool,
    /// The mounted projection still belongs to this terminal request.
    pub mount_current: bool,
    /// The retained binding still belongs to this workspace and is not retired.
    pub retained_live: bool,
    /// The observed and placed resources share this capture's close owner.
    pub same_owner: bool,
    pub workspace_page: bool,
    /// No navigation is blocked.
    pub unblocked: bool,
    /// No close is unavailable or pending.
    pub closes_clear: bool,
}

impl Capture {
    /// Whether every fact still describes the observation this capture came
    /// from. A popup capture additionally pins the exact projected resource.
    pub fn current(&self, facts: &Facts) -> bool {
        facts.selected.as_ref() == Some(&self.workspace)
            && facts.request == self.authority
            && facts.service == self.service
            && !facts.primary_surface
            && facts.leaf_active
            && facts.tab_selected
            && self
                .resource
                .as_ref()
                .is_none_or(|_| facts.mount_current && facts.retained_live && facts.same_owner)
            && facts.workspace_page
            && facts.unblocked
            && facts.closes_clear
    }

    /// The layout focus this capture restores, once `current` accepted it.
    pub fn target(&self) -> LayoutFocus {
        LayoutFocus {
            leaf: self.leaf.0 as u32,
            target: FocusTarget::Terminal,
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct Handoff<Exit>(Phase<Exit>);

#[derive(Clone, PartialEq)]
enum Phase<Exit> {
    Popup(Exit),
    Ready(Instant),
    Finished,
}

impl<Exit> Handoff<Exit> {
    pub fn ready(now: Instant) -> Self {
        Self(Phase::Ready(now))
    }

    pub fn after_popup(
        exit: Exit,
        popup_status: impl FnOnce(&Exit) -> PopupStatus,
    ) -> Option<Self> {
        (!matches!(popup_status(&exit), PopupStatus::Canceled)).then_some(Self(Phase::Popup(exit)))
    }

    pub fn pending(&self) -> bool {
        !matches!(self.0, Phase::Finished)
    }

    /// A popup may hold its own overlay lease, but no other blocker is allowed
    /// to intervene. Read those facts only while still waiting for the popup.
    pub fn update_blockers(
        &mut self,
        blocked: bool,
        other_blocker: impl FnOnce() -> bool,
        popup_status: impl FnOnce(&Exit) -> PopupStatus,
    ) {
        let cancel = match &self.0 {
            Phase::Popup(exit) => {
                other_blocker() || matches!(popup_status(exit), PopupStatus::Canceled)
            }
            Phase::Ready(_) => blocked,
            Phase::Finished => false,
        };
        if cancel {
            self.0 = Phase::Finished;
        }
    }

    /// Whether the current, already-authorized host may attempt focus now.
    /// No timeout or visibility check runs until its popup has actually exited
    /// and the window is unblocked. Once ready, hidden or blocked cancels it.
    pub fn poll(
        &mut self,
        now: Instant,
        visible: bool,
        blocked: bool,
        popup_status: impl FnOnce(&Exit) -> PopupStatus,
    ) -> bool {
        if let Phase::Popup(exit) = &self.0 {
            match popup_status(exit) {
                PopupStatus::Canceled => self.0 = Phase::Finished,
                PopupStatus::Released if !blocked => self.0 = Phase::Ready(now),
                PopupStatus::Waiting | PopupStatus::Released => return false,
            }
        }
        let Phase::Ready(at) = self.0 else {
            return false;
        };
        if !visible || blocked || now.duration_since(at) > READY_TIMEOUT {
            self.0 = Phase::Finished;
            return false;
        }
        true
    }

    /// Only observed focus completes a handoff. A missing registration or an
    /// unacknowledged dispatch can retry, without extending the ready timeout.
    pub fn acknowledge(&mut self, observed: bool) {
        if observed && matches!(self.0, Phase::Ready(_)) {
            self.0 = Phase::Finished;
        }
    }
}
