//! Pure client presentation policy shared by toolkit adapters. Execution
//! admission and receipts remain Backend-owned; these facts grant no authority.
use octarium_domain::session::{catalog::RuntimeState, prompt::DraftMode};

use crate::{commands::PromptMode, snapshots::InputCapabilities};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionDelivery {
    slot: DraftMode,
    mode: Option<PromptMode>,
    sendable: bool,
    defer_until_idle: bool,
}
impl SessionDelivery {
    pub fn slot(self) -> DraftMode {
        self.slot
    }
    pub fn mode(self) -> Option<PromptMode> {
        self.mode
    }
    pub fn sendable(self) -> bool {
        self.sendable
    }
    /// The session cannot take queued input, but the draft may be captured now
    /// and delivered when the current turn settles. Blocked/stopping states
    /// are deliberately excluded: those are real refusals, not turn timing.
    pub fn defer_until_idle(self) -> bool {
        self.defer_until_idle
    }
}

/// Resolve editor slot and implemented operation from observed capabilities.
/// Unknown capabilities never enable optional queue operations.
pub fn session_delivery(
    state: &RuntimeState,
    requested: DraftMode,
    capabilities: Option<InputCapabilities>,
    pending_follow_up: bool,
    blocked: bool,
) -> SessionDelivery {
    let active = state.blocks_archive() && !matches!(state, RuntimeState::Starting);
    let capabilities = capabilities.unwrap_or_default();
    let slot = if !active {
        DraftMode::Prompt
    } else {
        match requested {
            // An explicit steering choice is an immediate cut-in request; an
            // existing follow-up queue must not silently rewrite it.
            DraftMode::Steer if capabilities.queue_steering => DraftMode::Steer,
            DraftMode::FollowUp if capabilities.queue_follow_up => DraftMode::FollowUp,
            _ if pending_follow_up && capabilities.queue_follow_up => DraftMode::FollowUp,
            _ if capabilities.queue_follow_up => DraftMode::FollowUp,
            _ if capabilities.queue_steering => DraftMode::Steer,
            _ => DraftMode::Prompt,
        }
    };
    let mode = if active && slot == DraftMode::Prompt {
        None
    } else {
        Some(match slot {
            DraftMode::Prompt => PromptMode::Prompt,
            DraftMode::Steer => PromptMode::Steer,
            DraftMode::FollowUp => PromptMode::FollowUp,
        })
    };
    let stopping = matches!(state, RuntimeState::Stopping);
    SessionDelivery {
        slot,
        mode,
        sendable: mode.is_some() && !blocked && !stopping,
        defer_until_idle: active && slot == DraftMode::Prompt && !blocked && !stopping,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NO_QUEUE: InputCapabilities = InputCapabilities {
        queue_steering: false,
        queue_follow_up: false,
        compaction: false,
        command_targets: false,
        queue_resume: false,
        model_switch: false,
        thinking_levels: false,
    };

    #[test]
    fn running_without_queue_capability_defers_instead_of_refusing() {
        let delivery = session_delivery(
            &RuntimeState::Running,
            DraftMode::Prompt,
            Some(NO_QUEUE),
            false,
            false,
        );
        assert_eq!(delivery.mode(), None);
        assert!(!delivery.sendable());
        assert!(delivery.defer_until_idle());
    }

    #[test]
    fn blocked_or_stopping_sessions_never_defer() {
        for state in [RuntimeState::Running, RuntimeState::WaitingForInput] {
            assert!(
                !session_delivery(&state, DraftMode::Prompt, Some(NO_QUEUE), false, true)
                    .defer_until_idle()
            );
        }
        assert!(
            !session_delivery(
                &RuntimeState::Stopping,
                DraftMode::Prompt,
                Some(NO_QUEUE),
                false,
                false,
            )
            .defer_until_idle()
        );
    }

    #[test]
    fn queue_capability_still_wins_over_deferral() {
        let caps = InputCapabilities::new(false, true, false);
        let delivery = session_delivery(
            &RuntimeState::Running,
            DraftMode::Prompt,
            Some(caps),
            false,
            false,
        );
        assert_eq!(delivery.mode(), Some(PromptMode::FollowUp));
        assert!(delivery.sendable());
        assert!(!delivery.defer_until_idle());
    }

    #[test]
    fn explicit_steering_cut_in_is_not_rewritten_by_a_pending_follow_up_queue() {
        let caps = InputCapabilities::new(true, true, false);
        let delivery = session_delivery(
            &RuntimeState::Running,
            DraftMode::Steer,
            Some(caps),
            true,
            false,
        );
        assert_eq!(delivery.slot(), DraftMode::Steer);
        assert_eq!(delivery.mode(), Some(PromptMode::Steer));
        assert!(delivery.sendable());
    }
}
