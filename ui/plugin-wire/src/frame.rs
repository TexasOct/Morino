//! What a plugin is told at a frame boundary.
//!
//! The phase order is part of the contract: a plugin learns which stage it is
//! being called for, and the host drives the stages in one fixed order each
//! frame. The input is owned facts, never a window type, so a plugin outside the
//! process sees the same shape as a compiled-in one.

use crate::facts::HostFacts;

/// The stage a plugin is called for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FramePhase {
    /// Before the window takes its snapshot.
    Pre,
    /// While the window's snapshot is being taken.
    Snapshot,
    /// Before the accepted model is published.
    PublishBefore,
    /// After the accepted model is published.
    PublishAfter,
    /// After publication, while the frame is polled.
    Frame,
    /// The window is being released.
    Cleanup,
}

/// One stage's facts.
#[derive(Clone, Copy, Debug)]
pub struct FrameFacts<'a> {
    pub host: HostFacts<'a>,
    pub phase: FramePhase,
}

impl FrameFacts<'_> {
    /// Whether a plugin may change state for this stage. Cleanup and a
    /// disconnected frame are read-only.
    pub fn writable(&self) -> bool {
        self.host.writable() && self.phase != FramePhase::Cleanup
    }

    /// Whether this stage follows an accepted worker snapshot.
    pub fn after_accepted_snapshot(&self) -> bool {
        self.host.accepted_snapshot
            && matches!(self.phase, FramePhase::PublishAfter | FramePhase::Frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(connected: bool, accepting: bool) -> HostFacts<'static> {
        HostFacts {
            request: 3,
            service: None,
            selected: None,
            connected,
            observing: true,
            accepted_snapshot: accepting,
        }
    }

    #[test]
    fn cleanup_is_never_writable() {
        let cleanup = FrameFacts {
            host: facts(true, true),
            phase: FramePhase::Cleanup,
        };
        assert!(!cleanup.writable());
    }

    #[test]
    fn a_disconnected_frame_is_not_writable_at_any_stage() {
        for phase in [
            FramePhase::Pre,
            FramePhase::Snapshot,
            FramePhase::PublishBefore,
            FramePhase::PublishAfter,
            FramePhase::Frame,
        ] {
            let frame = FrameFacts {
                host: facts(false, true),
                phase,
            };
            assert!(!frame.writable(), "{phase:?} in a disconnected frame");
        }
        assert!(
            FrameFacts {
                host: facts(true, false),
                phase: FramePhase::Pre,
            }
            .writable()
        );
    }

    #[test]
    fn only_the_stages_after_publication_see_an_accepted_snapshot() {
        let accepted = facts(true, true);
        assert!(
            FrameFacts {
                host: accepted,
                phase: FramePhase::PublishAfter,
            }
            .after_accepted_snapshot()
        );
        assert!(
            FrameFacts {
                host: accepted,
                phase: FramePhase::Frame,
            }
            .after_accepted_snapshot()
        );
        for phase in [
            FramePhase::Pre,
            FramePhase::Snapshot,
            FramePhase::PublishBefore,
            FramePhase::Cleanup,
        ] {
            assert!(
                !FrameFacts {
                    host: accepted,
                    phase,
                }
                .after_accepted_snapshot(),
                "{phase:?} runs before the accepted snapshot is public"
            );
        }
    }
}
