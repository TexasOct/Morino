//! The frame lifecycle a plugin observes.
//!
//! One phase enum, one observer method. The window drives the phases in a
//! fixed order; a plugin answers whether its scoped publication reached its
//! own state so the window can run the work that follows without knowing
//! which feature produced it.

use octarium_ui_plugin_wire::HostFacts;

use crate::window::EventBus;

use super::WindowCommands;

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
    Poll,
    /// The window is being released.
    Cleanup,
}

impl FramePhase {
    /// Every phase in the order the window drives them.
    pub const ORDER: [Self; 6] = [
        Self::Pre,
        Self::Snapshot,
        Self::PublishBefore,
        Self::PublishAfter,
        Self::Poll,
        Self::Cleanup,
    ];

    /// Whether a plugin may change state for this stage.
    pub fn writable(self, host: &HostFacts<'_>) -> bool {
        host.writable() && self != Self::Cleanup
    }
}

/// What one observer call produced.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameOutcome {
    /// A scoped publication reached this plugin's state.
    published: bool,
}

impl FrameOutcome {
    pub const IDLE: Self = Self { published: false };
    pub const PUBLISHED: Self = Self { published: true };

    pub fn published(self) -> bool {
        self.published
    }

    /// Keep the stronger outcome.
    pub fn or(self, other: Self) -> Self {
        Self {
            published: self.published || other.published,
        }
    }
}

/// One frame stage's facts and window services.
#[derive(Clone, Copy)]
pub struct FrameCx<'a> {
    pub host: HostFacts<'a>,
    pub bus: &'a std::rc::Rc<EventBus>,
    pub commands: &'a std::rc::Rc<dyn WindowCommands>,
}

/// A plugin that participates in the frame lifecycle.
pub trait FrameObserver: 'static {
    fn frame(&self, cx: &FrameCx<'_>, phase: FramePhase) -> FrameOutcome;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(connected: bool) -> HostFacts<'static> {
        HostFacts {
            request: 1,
            service: None,
            selected: None,
            connected,
            observing: true,
            accepted_snapshot: false,
        }
    }

    #[test]
    fn cleanup_and_a_disconnected_frame_are_not_writable() {
        assert!(!FramePhase::Cleanup.writable(&host(true)));
        assert!(!FramePhase::Pre.writable(&host(false)));
        assert!(FramePhase::Poll.writable(&host(true)));
    }

    #[test]
    fn outcomes_keep_the_stronger_answer() {
        assert_eq!(
            FrameOutcome::IDLE.or(FrameOutcome::PUBLISHED),
            FrameOutcome::PUBLISHED
        );
        assert!(!FrameOutcome::default().published());
        assert!(FrameOutcome::PUBLISHED.published());
    }
}
