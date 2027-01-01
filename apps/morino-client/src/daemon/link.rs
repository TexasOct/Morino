//! Per-daemon link state, heartbeat dead-link policy, and connection custody.
//!
//! Owns establishing and replacing one daemon's verified control connection
//! without holding workspace leases, registry snapshots, or request receipts.
use std::path::Path;

use morino_api::ServiceId;
#[cfg(any(test, not(any(target_os = "ios", target_os = "android"))))]
use morino_ui_workspace::snapshot::DaemonEndpointSummary;

use super::{dial, target::DaemonTarget};
use crate::ipc::{ClientControl, LinkHealth, LinkHealthSnapshot, RemoteError};

/// Three consecutive unanswered `Ping` probes with zero inbound frames and no
/// writer congestion means the physical link is dead and must be recovered.
pub(crate) const DEAD_LINK_MISSES: u32 = 3;
/// Fast wake probes use a shorter timeout and retire zombie links after two misses.
pub(crate) const WAKE_DEAD_LINK_MISSES: u32 = 2;

pub(crate) fn is_dead_link(health: Option<LinkHealthSnapshot>) -> bool {
    health.is_some_and(|snapshot| {
        snapshot.health == LinkHealth::Suspect
            && (snapshot.consecutive_misses >= DEAD_LINK_MISSES
                || (snapshot.wake_probe_active
                    && snapshot.consecutive_misses >= WAKE_DEAD_LINK_MISSES))
    })
}

/// Captured connection target and verified control link for one daemon.
pub(crate) struct DaemonLink {
    target: DaemonTarget,
    control: Option<ClientControl>,
}

impl DaemonLink {
    pub(crate) fn new(target: DaemonTarget) -> Self {
        Self {
            target,
            control: None,
        }
    }

    pub(crate) fn disconnect(&mut self) {
        self.control = None;
    }

    /// Establish a `Hello/Ready` + `WireBootstrap` validated connection without
    /// fetching the workspace registry yet.
    pub(crate) fn connect(&mut self) -> Result<ServiceId, RemoteError> {
        self.disconnect();
        let admitted = dial::connect_target(&self.target, "morino-ui", env!("CARGO_PKG_VERSION"))?;
        self.control = Some(admitted.control);
        Ok(admitted.service)
    }

    pub(crate) fn control(&self) -> Result<&ClientControl, &'static str> {
        self.control.as_ref().ok_or("Connect to the daemon first")
    }

    pub(crate) fn local_socket(&self) -> Option<&Path> {
        self.target.local_socket()
    }

    pub(crate) fn is_default_local_socket(&self) -> bool {
        self.target.is_default_local_socket()
    }

    pub(crate) fn supports_host_pairing(&self) -> bool {
        self.target.supports_host_pairing()
    }

    #[cfg(any(test, not(any(target_os = "ios", target_os = "android"))))]
    pub(crate) fn endpoint_summary(&self) -> DaemonEndpointSummary {
        self.target.endpoint_summary()
    }

    pub(crate) fn link_health(&self) -> Option<LinkHealthSnapshot> {
        self.control
            .as_ref()
            .map(|control| control.client().link_health())
    }

    pub(crate) fn probe_wake_now(&self) {
        if let Some(control) = &self.control {
            control.client().probe_wake_now();
        }
    }

    pub(crate) fn probe_latency_now(&self) {
        if let Some(control) = &self.control {
            control.client().probe_latency_now();
        }
    }

    pub(crate) fn server_hostname(&self) -> Option<Option<String>> {
        self.control
            .as_ref()
            .and_then(|control| control.server_hostname_snapshot())
    }
}

#[cfg(test)]
mod tests {
    //! Test-only control injection and dead-link threshold checks for daemon links.
    use super::{
        ClientControl, DEAD_LINK_MISSES, DaemonLink, LinkHealth, LinkHealthSnapshot,
        WAKE_DEAD_LINK_MISSES, is_dead_link,
    };

    impl DaemonLink {
        pub(crate) fn install_test_control(&mut self, control: ClientControl) {
            self.control = Some(control);
        }
    }

    #[test]
    fn wake_fast_probe_retires_dead_link_after_two_misses() {
        let normal_two = LinkHealthSnapshot {
            health: LinkHealth::Suspect,
            consecutive_misses: WAKE_DEAD_LINK_MISSES,
            last_round_trip: None,
            wake_probe_active: false,
            wake_verified_seq: 0,
        };
        assert!(!is_dead_link(Some(normal_two)));

        let normal_three = LinkHealthSnapshot {
            consecutive_misses: DEAD_LINK_MISSES,
            ..normal_two
        };
        assert!(is_dead_link(Some(normal_three)));

        let wake_two = LinkHealthSnapshot {
            wake_probe_active: true,
            ..normal_two
        };
        assert!(is_dead_link(Some(wake_two)));
    }
}
