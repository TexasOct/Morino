//! Per-daemon link state, heartbeat dead-link policy, and connection custody.
//!
//! Owns establishing and replacing one daemon's verified control connection
//! without holding workspace leases, registry snapshots, or request receipts.
use std::path::Path;

use octarium_api::ServiceId;

use super::{dial, target::DaemonTarget};
use crate::ipc::{ClientControl, LinkHealth, LinkHealthSnapshot, RemoteError};

/// Three consecutive unanswered `Ping` probes with zero inbound frames and no
/// writer congestion means the physical link is dead and must be recovered.
pub(crate) const DEAD_LINK_MISSES: u32 = 3;

pub(crate) fn is_dead_link(health: Option<LinkHealthSnapshot>) -> bool {
    health.is_some_and(|snapshot| {
        snapshot.health == LinkHealth::Suspect && snapshot.consecutive_misses >= DEAD_LINK_MISSES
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

    pub(crate) fn endpoint_summary(
        &self,
    ) -> octarium_ui_workspace::snapshot::DaemonEndpointSummary {
        self.target.endpoint_summary()
    }

    pub(crate) fn link_health(&self) -> Option<LinkHealthSnapshot> {
        self.control
            .as_ref()
            .map(|control| control.client().link_health())
    }

    pub(crate) fn server_hostname(&self) -> Option<Option<String>> {
        self.control
            .as_ref()
            .and_then(|control| control.server_hostname_snapshot())
    }
}

#[cfg(test)]
mod tests {
    //! Test-only control injection for daemon link scenarios.
    use super::{ClientControl, DaemonLink};

    impl DaemonLink {
        pub(crate) fn install_test_control(&mut self, control: ClientControl) {
            self.control = Some(control);
        }
    }
}
