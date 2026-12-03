//! Captured connection policy and control authority for exactly one backend.
//!
//! This owner never stores workspace leases, request receipts, drafts or PTY
//! observers. Withdrawing/replacing its control cannot migrate those originals.
//! The runtime still owns foreground selection and publication sequencing.
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use octarium_api::observe::summary::WorkspaceActivity;

use crate::runtime::*;

pub(in crate::runtime) enum MemberUpdate {
    Unchanged,
    Unavailable,
    Inventory(HashMap<WorkspaceKey, WorkspaceActivity>),
}

enum BackendTarget {
    Local(crate::management::LocalProfile),
    #[cfg(test)]
    Connector(Arc<dyn crate::ipc::BusinessConnector>),
    Remote {
        host: String,
        port: u16,
        expected_backend: Option<String>,
    },
}

pub(in crate::runtime) struct BackendOwner {
    target: BackendTarget,
    client_directory: PathBuf,
    control: Option<ClientControl>,
    members: Option<crate::ipc::remote::members::Members>,
    next_members: Option<std::time::Instant>,
    activity: session::lane::activity::ActivityLanes,
}

impl BackendOwner {
    pub(in crate::runtime) fn new(
        profile: crate::management::LocalProfile,
        client_directory: PathBuf,
    ) -> Self {
        Self::with_target(BackendTarget::Local(profile), client_directory)
    }

    #[cfg(test)]
    pub(in crate::runtime) fn new_with_connector(
        connector: Arc<dyn crate::ipc::BusinessConnector>,
        client_directory: PathBuf,
    ) -> Self {
        Self::with_target(BackendTarget::Connector(connector), client_directory)
    }

    fn with_target(target: BackendTarget, client_directory: PathBuf) -> Self {
        Self {
            target,
            client_directory,
            control: None,
            members: None,
            next_members: None,
            activity: Default::default(),
        }
    }

    pub(in crate::runtime) fn new_remote(
        host: String,
        port: u16,
        expected_backend: Option<String>,
        client_directory: PathBuf,
    ) -> Self {
        Self::with_target(
            BackendTarget::Remote {
                host,
                port,
                expected_backend,
            },
            client_directory,
        )
    }

    #[cfg(test)]
    pub(in crate::runtime) fn install_test_control(&mut self, control: ClientControl) {
        self.control = Some(control);
    }

    pub(in crate::runtime) fn disconnect(&mut self) {
        self.members = None;
        self.next_members = None;
        self.activity = Default::default();
        self.control = None;
    }

    pub(in crate::runtime) fn connect(
        &mut self,
    ) -> Result<(octarium_api::snapshots::RegistrySnapshot, ServiceId), Failure> {
        self.disconnect();
        let control = match &self.target {
            #[cfg(test)]
            BackendTarget::Connector(connector) => {
                ClientControl::connect_with_connector(connector.clone())?
            }
            BackendTarget::Local(profile) => ClientControl::connect_profile(
                profile.clone(),
                "octarium-ui",
                env!("CARGO_PKG_VERSION"),
            )?,
            BackendTarget::Remote {
                host,
                port,
                expected_backend,
            } => ClientControl::connect_remote(
                host.clone(),
                *port,
                expected_backend.clone(),
                "octarium-ui",
                env!("CARGO_PKG_VERSION"),
            )?,
        };
        let service = control.daemon_service_id()?;
        let registry = control.registry_snapshot_at(&service)?;
        // Install only after validating both catalog and daemon identity. No
        // half-initialized connection becomes a registry/mutation authority.
        self.control = Some(control);
        self.next_members = Some(std::time::Instant::now());
        Ok((registry, service))
    }

    /// Poll only this owner's original control lane. No workspace or UI selection is needed.
    pub(in crate::runtime) fn poll_member_activity(
        &mut self,
        service: Option<&ServiceId>,
    ) -> MemberUpdate {
        let Some(lane) = service
            .and(self.control.as_ref())
            .map(ClientControl::client)
            .filter(|lane| lane.closed_reason().is_none())
        else {
            self.members = None;
            self.activity = Default::default();
            return MemberUpdate::Unavailable;
        };
        if let Some(stream) = &mut self.members {
            return match stream.poll() {
                Ok(None) => MemberUpdate::Unchanged,
                Ok(Some(inventory)) => MemberUpdate::Inventory(self.activity.replace(inventory)),
                Err(()) => {
                    self.members = None;
                    self.activity = Default::default();
                    self.next_members = Some(Instant::now() + Duration::from_secs(1));
                    MemberUpdate::Unavailable
                }
            };
        }
        if let Some(service) = service
            && self.next_members.is_some_and(|next| next <= Instant::now())
        {
            self.next_members = None;
            self.members = crate::ipc::remote::members::Members::open(lane, service).ok();
            if self.members.is_none() {
                self.next_members = Some(Instant::now() + Duration::from_secs(2));
            }
        }
        MemberUpdate::Unchanged
    }

    pub(in crate::runtime) fn control(&self) -> Result<&ClientControl, &'static str> {
        self.control.as_ref().ok_or("Connect to the daemon first")
    }

    pub(in crate::runtime) fn local_socket(&self) -> Option<&Path> {
        match &self.target {
            BackendTarget::Local(profile) => Some(profile.socket()),
            #[cfg(test)]
            BackendTarget::Connector(_) => None,
            BackendTarget::Remote { .. } => None,
        }
    }

    pub(in crate::runtime) fn link_health(&self) -> Option<crate::LinkHealthSnapshot> {
        self.control
            .as_ref()
            .map(|control| control.client().link_health())
    }

    pub(in crate::runtime) fn server_hostname(&self) -> Option<Option<String>> {
        self.control
            .as_ref()
            .and_then(|control| control.server_hostname_snapshot())
    }

    pub(in crate::runtime) fn client_directory(&self) -> &Path {
        &self.client_directory
    }
}

#[cfg(test)]
mod tests;
