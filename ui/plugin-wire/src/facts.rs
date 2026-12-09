//! The facts one frame is driven for.
//!
//! The window owns these; a plugin reads them here rather than through the
//! window model, so closing ownership, drag scope and navigation blocking all
//! keep answering from the same source. An external plugin receives the same
//! struct serialized, which is why it lives below both the window and the
//! plugin crates.

use octarium_api::{ServiceId, WorkspaceKey};

/// The observation identity and connection facts one frame is driven for.
#[derive(Clone, Copy, Debug)]
pub struct HostFacts<'a> {
    pub request: u64,
    pub service: Option<&'a ServiceId>,
    pub selected: Option<&'a WorkspaceKey>,
    pub connected: bool,
    pub observing: bool,
    /// The worker snapshot for this frame was accepted and published.
    pub accepted_snapshot: bool,
}

impl HostFacts<'_> {
    /// Whether a plugin's answer for this frame may be applied at all.
    pub fn writable(&self) -> bool {
        self.connected && self.observing
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_without_a_connection_is_not_writable() {
        let disconnected = HostFacts {
            request: 1,
            service: None,
            selected: None,
            connected: false,
            observing: true,
            accepted_snapshot: false,
        };
        assert!(!disconnected.writable());
        assert!(
            HostFacts {
                connected: true,
                ..disconnected
            }
            .writable()
        );
        assert!(
            !HostFacts {
                observing: false,
                ..disconnected
            }
            .writable()
        );
    }
}
