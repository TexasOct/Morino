//! Workspace-facing owner around one daemon link and its member-activity stream.
//!
//! Connection dialing, handshake, and bootstrap verification live in
//! `crate::daemon`; `BackendOwner` exposes the verified link separately from
//! reading the initial workspace registry so callers control when directory
//! state becomes ready.
#[cfg(test)]
use std::sync::Arc;
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use morino_api::{ServiceId, snapshots::RegistrySnapshot};
use morino_domain::workspace::ClientFormFactor;
#[cfg(any(test, not(any(target_os = "ios", target_os = "android"))))]
use morino_ui_workspace::snapshot::DaemonEndpointSummary;
use morino_ui_workspace::workspace::{MemberInventoryUpdate, Members};
use morino_wire::{host_agents::WireHostAgentsSnapshot, surface::WireSurfaceSnapshot};

use crate::{
    LinkHealthSnapshot,
    daemon::{DaemonLink, DaemonTarget},
    ipc::{
        ClientControl, host_agents::HostAgentsStream,
        notifications::{NotificationStreamUpdate, NotificationsStream},
        surface::SurfaceStream,
    },
    management::LocalProfile,
    runtime::failure::Failure,
};

pub(in crate::runtime) enum MemberUpdate {
    Unchanged,
    Unavailable,
    Inventory(MemberInventoryUpdate),
}

pub(in crate::runtime) enum SurfaceUpdate {
    Unchanged,
    Unavailable,
    Snapshot(WireSurfaceSnapshot),
}

pub(in crate::runtime) enum HostAgentsUpdate {
    Unchanged,
    Unavailable,
    Snapshot(WireHostAgentsSnapshot),
}

pub(crate) struct BackendOwner {
    link: DaemonLink,
    client_directory: PathBuf,
    profiles_directory: PathBuf,
    credentials_directory: PathBuf,
    members: Option<Members>,
    next_members: Option<Instant>,
    surface: Option<SurfaceStream>,
    next_surface: Option<Instant>,
    surface_supported: bool,
    host_agents: Option<HostAgentsStream>,
    next_host_agents: Option<Instant>,
    host_agents_supported: bool,
    notifications: Option<NotificationsStream>,
    next_notifications: Option<Instant>,
    notifications_supported: bool,
    notifications_push_supported: bool,
    form_factor: ClientFormFactor,
}

impl BackendOwner {
    #[cfg(any(test, feature = "service-tests"))]
    pub(crate) fn new(profile: LocalProfile, client_directory: PathBuf) -> Self {
        Self::new_target(DaemonTarget::from_local_profile(profile), client_directory)
    }

    pub(crate) fn new_in(
        profile: LocalProfile,
        client_directory: PathBuf,
        profiles_directory: PathBuf,
        credentials_directory: PathBuf,
    ) -> Self {
        Self::new_target_in(
            DaemonTarget::from_local_profile(profile),
            client_directory,
            profiles_directory,
            credentials_directory,
        )
    }

    #[cfg(test)]
    pub(in crate::runtime) fn new_with_connector(
        connector: Arc<dyn crate::ipc::BusinessConnector>,
        client_directory: PathBuf,
    ) -> Self {
        Self::new_target(DaemonTarget::connector(connector), client_directory)
    }

    pub(in crate::runtime) fn new_target(target: DaemonTarget, client_directory: PathBuf) -> Self {
        let profiles_directory = client_directory.join("hosts");
        let credentials_directory = client_directory.join("paired-credentials");
        Self::new_target_in(
            target,
            client_directory,
            profiles_directory,
            credentials_directory,
        )
    }

    pub(in crate::runtime) fn new_target_in(
        target: DaemonTarget,
        client_directory: PathBuf,
        profiles_directory: PathBuf,
        credentials_directory: PathBuf,
    ) -> Self {
        Self {
            link: DaemonLink::new(target),
            client_directory,
            profiles_directory,
            credentials_directory,
            members: None,
            next_members: None,
            surface: None,
            next_surface: None,
            surface_supported: false,
            host_agents: None,
            next_host_agents: None,
            host_agents_supported: false,
            notifications: None,
            next_notifications: None,
            notifications_supported: false,
            notifications_push_supported: false,
            form_factor: crate::ipc::surface::client_form_factor(),
        }
    }

    #[cfg(test)]
    pub(in crate::runtime) fn install_test_control(&mut self, control: ClientControl) {
        self.link.install_test_control(control);
    }

    pub(crate) fn disconnect(&mut self) {
        self.members = None;
        self.next_members = None;
        self.surface = None;
        self.next_surface = None;
        self.surface_supported = false;
        self.host_agents = None;
        self.next_host_agents = None;
        self.host_agents_supported = false;
        self.notifications = None;
        self.next_notifications = None;
        self.notifications_supported = false;
        self.notifications_push_supported = false;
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
    ) -> Result<RegistrySnapshot, Failure> {
        let registry = self
            .link
            .control()?
            .registry_snapshot_at(service)
            .map_err(Failure::from)?;
        self.next_members = Some(Instant::now());
        self.surface_supported = self.link.control().ok().is_some_and(|control| {
            crate::ipc::surface::daemon_supports_surface_sync(control.bootstrap())
        });
        if self.surface_supported {
            self.next_surface = Some(Instant::now());
        }
        self.host_agents_supported = self.supports_host_pairing()
            && self.link.control().ok().is_some_and(|control| {
                crate::ipc::host_agents::daemon_supports_host_agents_sync(control.bootstrap())
            });
        if self.host_agents_supported {
            self.next_host_agents = Some(Instant::now());
        }
        self.notifications_supported = self.link.control().ok().is_some_and(|control| {
            crate::ipc::notifications::daemon_supports_notifications(control.bootstrap())
        });
        self.notifications_push_supported = self.link.control().ok().is_some_and(|control| {
            crate::ipc::notifications::daemon_supports_notifications_push(control.bootstrap())
        });
        if self.notifications_supported {
            self.next_notifications = Some(Instant::now());
        }
        Ok(registry)
    }

    #[cfg(feature = "service-tests")]
    pub(in crate::runtime) fn connect(&mut self) -> Result<(RegistrySnapshot, ServiceId), Failure> {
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
            return match stream.poll_inventory() {
                Ok(None) => MemberUpdate::Unchanged,
                Ok(Some(inventory)) => MemberUpdate::Inventory(inventory),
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

    pub(in crate::runtime) fn supports_surface_sync(&self) -> bool {
        self.surface_supported
    }

    /// Poll this owner's `observe.surface` stream on its original control lane.
    pub(in crate::runtime) fn poll_surface(
        &mut self,
        service: Option<&ServiceId>,
    ) -> SurfaceUpdate {
        if !self.surface_supported {
            self.surface = None;
            self.next_surface = None;
            return SurfaceUpdate::Unavailable;
        }
        let lane = self.link.control().ok().map(ClientControl::client);
        let Some((service, lane)) = service
            .zip(lane)
            .filter(|(_, lane)| lane.closed_reason().is_none())
        else {
            self.surface = None;
            return SurfaceUpdate::Unavailable;
        };
        if let Some(stream) = &mut self.surface {
            return match stream.poll() {
                Ok(None) => SurfaceUpdate::Unchanged,
                Ok(Some(snapshot)) => SurfaceUpdate::Snapshot(snapshot),
                Err(()) => {
                    self.surface = None;
                    self.next_surface = Some(Instant::now() + Duration::from_secs(1));
                    SurfaceUpdate::Unavailable
                }
            };
        }
        if self.next_surface.is_some_and(|next| next <= Instant::now()) {
            self.next_surface = None;
            self.surface = lane.register_surface(service, self.form_factor).ok();
            if self.surface.is_none() {
                self.next_surface = Some(Instant::now() + Duration::from_secs(2));
            }
        }
        SurfaceUpdate::Unchanged
    }

    pub(in crate::runtime) fn supports_host_agents_sync(&self) -> bool {
        self.host_agents_supported
    }

    /// Poll this owner's `host.agents_observe` stream on its original control lane.
    pub(in crate::runtime) fn poll_host_agents(
        &mut self,
        service: Option<&ServiceId>,
    ) -> HostAgentsUpdate {
        if !self.host_agents_supported {
            self.host_agents = None;
            self.next_host_agents = None;
            return HostAgentsUpdate::Unavailable;
        }
        let lane = self.link.control().ok().map(ClientControl::client);
        let Some((service, lane)) = service
            .zip(lane)
            .filter(|(_, lane)| lane.closed_reason().is_none())
        else {
            self.host_agents = None;
            return HostAgentsUpdate::Unavailable;
        };
        if let Some(stream) = &mut self.host_agents {
            return match stream.poll() {
                Ok(None) => HostAgentsUpdate::Unchanged,
                Ok(Some(snapshot)) => HostAgentsUpdate::Snapshot(snapshot),
                Err(()) => {
                    self.host_agents = None;
                    self.next_host_agents = Some(Instant::now() + Duration::from_secs(1));
                    HostAgentsUpdate::Unavailable
                }
            };
        }
        if self
            .next_host_agents
            .is_some_and(|next| next <= Instant::now())
        {
            self.next_host_agents = None;
            self.host_agents = lane.register_host_agents(service).ok();
            if self.host_agents.is_none() {
                self.next_host_agents = Some(Instant::now() + Duration::from_secs(2));
            }
        }
        HostAgentsUpdate::Unchanged
    }

    pub(in crate::runtime) fn supports_notifications(&self) -> bool {
        self.notifications_supported
    }

    pub(in crate::runtime) fn supports_notifications_push(&self) -> bool {
        self.notifications_push_supported
    }

    /// Poll this owner's `observe.notifications` stream on its original control lane.
    pub(in crate::runtime) fn poll_notifications(
        &mut self,
        service: Option<&ServiceId>,
    ) -> NotificationStreamUpdate {
        if !self.notifications_supported {
            self.notifications = None;
            self.next_notifications = None;
            return NotificationStreamUpdate::Unavailable;
        }
        let lane = self.link.control().ok().map(ClientControl::client);
        let Some((service, lane)) = service
            .zip(lane)
            .filter(|(_, lane)| lane.closed_reason().is_none())
        else {
            self.notifications = None;
            return NotificationStreamUpdate::Unavailable;
        };
        if let Some(stream) = &mut self.notifications {
            return match stream.poll() {
                Ok(update) => update,
                Err(()) => {
                    self.notifications = None;
                    self.next_notifications = Some(Instant::now() + Duration::from_secs(1));
                    NotificationStreamUpdate::Unavailable
                }
            };
        }
        if self
            .next_notifications
            .is_some_and(|next| next <= Instant::now())
        {
            self.next_notifications = None;
            self.notifications = lane.register_notifications(service).ok();
            if self.notifications.is_none() {
                self.next_notifications = Some(Instant::now() + Duration::from_secs(2));
            }
        }
        NotificationStreamUpdate::Unchanged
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

    #[cfg(any(test, not(any(target_os = "ios", target_os = "android"))))]
    pub(in crate::runtime) fn endpoint_summary(&self) -> DaemonEndpointSummary {
        self.link.endpoint_summary()
    }

    pub(in crate::runtime) fn link_health(&self) -> Option<LinkHealthSnapshot> {
        self.link.link_health()
    }

    pub(in crate::runtime) fn probe_wake_now(&self) {
        self.link.probe_wake_now();
    }

    pub(in crate::runtime) fn probe_latency_now(&self) {
        self.link.probe_latency_now();
    }

    pub(in crate::runtime) fn server_hostname(&self) -> Option<Option<String>> {
        self.link.server_hostname()
    }

    pub(in crate::runtime) fn client_directory(&self) -> &Path {
        &self.client_directory
    }

    pub(in crate::runtime) fn profiles_directory(&self) -> &Path {
        &self.profiles_directory
    }

    pub(in crate::runtime) fn credentials_directory(&self) -> &Path {
        &self.credentials_directory
    }

    pub(in crate::runtime) fn profile_store(
        &self,
    ) -> Result<crate::daemon::ProfileStore, crate::daemon::ProfileError> {
        crate::daemon::ProfileStore::new(self.profiles_directory.clone())
            .map(|store| store.with_credentials_dir(self.credentials_directory.clone()))
    }
}

/// Bridges for the `service-tests` facade: they translate the runtime's private
/// `Failure` into a plain detail string so nothing private leaks into the seam.
#[cfg(feature = "service-tests")]
impl BackendOwner {
    pub(crate) fn service_connect(&mut self) -> Result<(RegistrySnapshot, ServiceId), String> {
        self.connect().map_err(|error| error.detail)
    }

    pub(crate) fn service_connect_link(&mut self) -> Result<ServiceId, String> {
        self.connect_link().map_err(|error| error.detail)
    }

    pub(crate) fn service_read_initial_registry(
        &mut self,
        service: &ServiceId,
    ) -> Result<RegistrySnapshot, String> {
        self.read_initial_registry(service)
            .map_err(|error| error.detail)
    }
}
