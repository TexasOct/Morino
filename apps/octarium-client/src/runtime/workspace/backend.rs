//! Workspace-facing owner around one daemon link and its member-activity stream.
//!
//! Connection dialing, handshake, and bootstrap verification live in
//! `crate::daemon`; `BackendOwner` exposes the verified link separately from
//! reading the initial workspace registry so callers control when directory
//! state becomes ready.
#[cfg(test)]
use std::sync::Arc;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use octarium_api::{ServiceId, WorkspaceKey, observe::summary::WorkspaceActivity};

use crate::{
    daemon::{DaemonLink, DaemonTarget},
    ipc::ClientControl,
    runtime::failure::Failure,
};

pub(in crate::runtime) enum MemberUpdate {
    Unchanged,
    Unavailable,
    Inventory(HashMap<WorkspaceKey, WorkspaceActivity>),
}

pub(crate) struct BackendOwner {
    link: DaemonLink,
    client_directory: PathBuf,
    members: Option<octarium_ui_workspace::workspace::Members>,
    next_members: Option<std::time::Instant>,
}

impl BackendOwner {
    pub(crate) fn new(profile: crate::management::LocalProfile, client_directory: PathBuf) -> Self {
        Self::new_target(DaemonTarget::from_local_profile(profile), client_directory)
    }

    #[cfg(test)]
    pub(in crate::runtime) fn new_with_connector(
        connector: Arc<dyn crate::ipc::BusinessConnector>,
        client_directory: PathBuf,
    ) -> Self {
        Self::new_target(DaemonTarget::connector(connector), client_directory)
    }

    pub(in crate::runtime) fn new_target(target: DaemonTarget, client_directory: PathBuf) -> Self {
        Self {
            link: DaemonLink::new(target),
            client_directory,
            members: None,
            next_members: None,
        }
    }

    #[cfg(test)]
    pub(in crate::runtime) fn install_test_control(&mut self, control: ClientControl) {
        self.link.install_test_control(control);
    }

    pub(crate) fn disconnect(&mut self) {
        self.members = None;
        self.next_members = None;
        self.link.disconnect();
    }

    /// Establish only the authenticated, bootstrap-verified daemon link.
    /// Does not read or accept the workspace registry.
    pub(in crate::runtime) fn connect_link(&mut self) -> Result<ServiceId, Failure> {
        self.disconnect();
        self.link.connect().map_err(Failure::from)
    }

    /// Read the initial workspace registry over the already-verified daemon link.
    pub(in crate::runtime) fn read_initial_registry(
        &mut self,
        service: &ServiceId,
    ) -> Result<octarium_api::snapshots::RegistrySnapshot, Failure> {
        let registry = self
            .link
            .control()?
            .registry_snapshot_at(service)
            .map_err(Failure::from)?;
        self.next_members = Some(std::time::Instant::now());
        Ok(registry)
    }

    #[cfg(feature = "service-tests")]
    pub(in crate::runtime) fn connect(
        &mut self,
    ) -> Result<(octarium_api::snapshots::RegistrySnapshot, ServiceId), Failure> {
        let service = self.connect_link()?;
        let registry = self
            .read_initial_registry(&service)
            .inspect_err(|_| self.disconnect())?;
        Ok((registry, service))
    }

    /// Poll only this owner's original control lane. No workspace or UI selection is needed.
    pub(in crate::runtime) fn poll_member_activity(
        &mut self,
        service: Option<&ServiceId>,
    ) -> MemberUpdate {
        let lane = self.link.control().ok().map(ClientControl::client);
        let Some((service, lane)) = service
            .zip(lane)
            .filter(|(_, lane)| lane.closed_reason().is_none())
        else {
            self.members = None;
            return MemberUpdate::Unavailable;
        };
        if let Some(stream) = &mut self.members {
            return match stream.poll_activity() {
                Ok(None) => MemberUpdate::Unchanged,
                Ok(Some(activity)) => MemberUpdate::Inventory(activity),
                Err(()) => {
                    self.members = None;
                    self.next_members = Some(Instant::now() + Duration::from_secs(1));
                    MemberUpdate::Unavailable
                }
            };
        }
        if self.next_members.is_some_and(|next| next <= Instant::now()) {
            self.next_members = None;
            self.members = lane.register_members(service).ok();
            if self.members.is_none() {
                self.next_members = Some(Instant::now() + Duration::from_secs(2));
            }
        }
        MemberUpdate::Unchanged
    }

    pub(crate) fn control(&self) -> Result<&ClientControl, &'static str> {
        self.link.control()
    }

    pub(in crate::runtime) fn local_socket(&self) -> Option<&Path> {
        self.link.local_socket()
    }

    pub(in crate::runtime) fn is_default_local_socket(&self) -> bool {
        self.link.is_default_local_socket()
    }

    pub(in crate::runtime) fn supports_host_pairing(&self) -> bool {
        self.link.supports_host_pairing()
    }

    pub(in crate::runtime) fn endpoint_summary(
        &self,
    ) -> octarium_ui_workspace::snapshot::DaemonEndpointSummary {
        self.link.endpoint_summary()
    }

    pub(in crate::runtime) fn link_health(&self) -> Option<crate::LinkHealthSnapshot> {
        self.link.link_health()
    }

    pub(in crate::runtime) fn probe_wake_now(&self) {
        self.link.probe_wake_now();
    }

    pub(in crate::runtime) fn server_hostname(&self) -> Option<Option<String>> {
        self.link.server_hostname()
    }

    pub(in crate::runtime) fn client_directory(&self) -> &Path {
        &self.client_directory
    }
}

/// Bridges for the `service-tests` facade: they translate the runtime's private
/// `Failure` into a plain detail string so nothing private leaks into the seam.
#[cfg(feature = "service-tests")]
impl BackendOwner {
    pub(crate) fn service_connect(
        &mut self,
    ) -> Result<(octarium_api::snapshots::RegistrySnapshot, ServiceId), String> {
        self.connect().map_err(|error| error.detail)
    }

    pub(crate) fn service_connect_link(&mut self) -> Result<ServiceId, String> {
        self.connect_link().map_err(|error| error.detail)
    }

    pub(crate) fn service_read_initial_registry(
        &mut self,
        service: &ServiceId,
    ) -> Result<octarium_api::snapshots::RegistrySnapshot, String> {
        self.read_initial_registry(service)
            .map_err(|error| error.detail)
    }
}
