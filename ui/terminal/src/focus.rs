//! One explicit focus handoff to a retained terminal host. The client owns the
//! target and revalidates its authority before polling; this state owns waiting,
//! expiry and completion. Time and popup observations are supplied by the caller.
use std::time::{Duration, Instant};

mod window;
pub use window::WindowFocus;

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
