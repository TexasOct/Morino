//! Secondary daemon connection slot, async dial admission, and health poll state.

use std::{path::Path, time::Instant};

use morino_api::{BackendId, ServiceId, snapshots::RegistrySnapshot};
use morino_ui_core::{
    ipc::outbound::{LinkHealth, LinkHealthSnapshot},
    runtime::{clock::ClockSample, reconnect::ReconnectState},
};
use morino_ui_workspace::snapshot;
use tokio::task::JoinHandle;

use super::{commands::DialReply, registry_cache::CachedRegistry};
use crate::{
    daemon::{DaemonTarget, ProfileEndpoint, ProfileError, ProfileRecord},
    runtime::workspace::backend::BackendOwner,
};

pub(super) struct SecondaryDaemon {
    pub(super) record: ProfileRecord,
    pub(super) owner: Option<BackendOwner>,
    pub(super) relay_address: Option<String>,
    pub(super) cached: CachedRegistry,
    pub(super) hostname: Option<String>,
    pub(super) connected: bool,
    pub(super) link_health: Option<LinkHealthSnapshot>,
    pub(super) wake_verified_seq: u64,
    pub(super) reconnect: ReconnectState,
    pub(super) error: Option<String>,
    pub(super) explicitly_disconnected: bool,
}

impl SecondaryDaemon {
    pub(super) fn from_record(
        record: ProfileRecord,
        client_directory: &Path,
        credentials_directory: &Path,
    ) -> Self {
        let owner = DaemonTarget::from_profile_record_in(&record, credentials_directory)
            .ok()
            .map(|target| BackendOwner::new_target(target, client_directory.to_path_buf()));
        let relay_address = match &record.configuration.endpoint {
            ProfileEndpoint::PairedTls {
                port: 0, device_id, ..
            } => crate::daemon::credentials::relay_address_for_device(
                credentials_directory,
                device_id,
            ),
            _ => None,
        };
        let error = if record.configuration.endpoint.is_unsupported() {
            Some(ProfileError::Unsupported.to_string())
        } else if record.expected_backend.is_none() {
            Some(
                "Registration has not been verified; run daemons check or connect explicitly"
                    .into(),
            )
        } else {
            None
        };
        Self {
            record,
            owner,
            relay_address,
            cached: CachedRegistry::default(),
            hostname: None,
            connected: false,
            link_health: None,
            wake_verified_seq: 0,
            reconnect: ReconnectState::default(),
            error,
            explicitly_disconnected: false,
        }
    }

    pub(super) fn refresh_relay_address(&mut self, credentials_directory: &Path) {
        self.relay_address = match &self.record.configuration.endpoint {
            ProfileEndpoint::PairedTls {
                port: 0, device_id, ..
            } => crate::daemon::credentials::relay_address_for_device(
                credentials_directory,
                device_id,
            ),
            _ => None,
        };
    }

    pub(super) fn backend_id(&self) -> Option<&BackendId> {
        self.cached
            .service
            .as_ref()
            .map(|service| &service.backend)
            .or(self.record.expected_backend.as_ref())
    }

    pub(super) fn to_row(&self, connecting: bool) -> snapshot::DaemonRow {
        let endpoint = match &self.record.configuration.endpoint {
            ProfileEndpoint::Unix { socket } => snapshot::DaemonEndpointSummary::Unix {
                socket: socket.clone(),
            },
            ProfileEndpoint::Remote { host, port, .. } => snapshot::DaemonEndpointSummary::Remote {
                host: host.clone(),
                port: *port,
            },
            ProfileEndpoint::PairedTls {
                host,
                port,
                device_id,
                ..
            } => snapshot::DaemonEndpointSummary::PairedTls {
                host: if *port == 0 {
                    self.relay_address.clone().unwrap_or_else(|| host.clone())
                } else {
                    host.clone()
                },
                port: *port,
                device_id: device_id.clone(),
            },
            endpoint @ ProfileEndpoint::Url { .. } => {
                let (_, host, port) = endpoint
                    .remote_tcp()
                    .unwrap_or_else(|| ("tcp".into(), String::new(), 0));
                snapshot::DaemonEndpointSummary::Remote { host, port }
            }
        };
        let (can_manage_host, can_manage_pairing) = if self.connected {
            self.owner
                .as_ref()
                .and_then(|owner| owner.control().ok())
                .map(|control| {
                    let bootstrap = control.bootstrap();
                    (bootstrap.can_manage_host, bootstrap.can_manage_pairing)
                })
                .unwrap_or((false, false))
        } else {
            (false, false)
        };
        snapshot::DaemonRow {
            id: Some(self.record.id.clone()),
            key: self.record.id.as_str().to_owned(),
            label: self.record.configuration.label.clone(),
            primary: false,
            endpoint,
            service: self.cached.service.clone(),
            hostname: self
                .cached
                .host_name
                .clone()
                .or_else(|| self.hostname.clone()),
            verified_backend: self.record.expected_backend.clone(),
            connecting,
            connected: self.connected,
            connect_supported: !self.record.configuration.endpoint.is_unsupported(),
            can_manage_host,
            can_manage_pairing,
            member_feed: self.cached.member_feed,
            link_health: self.link_health,
            reconnect: self.reconnect.snapshot(),
            error: self.error.clone(),
            registry_version: self.cached.version.clone(),
            projects: self.cached.projects.clone(),
            workspaces: self.cached.workspaces.clone(),
        }
    }

    pub(super) fn disconnect(&mut self, explicit: bool) {
        if let Some(owner) = &mut self.owner {
            owner.disconnect();
        }
        self.connected = false;
        self.link_health = None;
        self.cached.clear_authority();
        self.reconnect.clear();
        self.explicitly_disconnected = explicit;
    }

    /// Gracefully park a secondary link while backgrounded on mobile, keeping
    /// its cached registry rows and clearing explicit disconnect state so resume
    /// immediately reconnects.
    pub(super) fn park(&mut self) {
        if let Some(owner) = &mut self.owner {
            owner.disconnect();
        }
        self.connected = false;
        self.cached.mark_members_stale();
        self.link_health = None;
        self.wake_verified_seq = 0;
        self.reconnect.clear();
        self.reconnect.set_suspended(true);
    }

    pub(super) fn mark_link_lost(&mut self, reason: String) {
        if let Some(owner) = &mut self.owner {
            owner.disconnect();
        }
        self.connected = false;
        self.cached.mark_members_stale();
        self.link_health = Some(LinkHealthSnapshot {
            health: LinkHealth::Closed,
            consecutive_misses: self.link_health.map_or(0, |h| h.consecutive_misses),
            last_round_trip: self.link_health.and_then(|h| h.last_round_trip),
            wake_probe_active: false,
            wake_verified_seq: self.link_health.map_or(0, |h| h.wake_verified_seq),
        });
        self.error = Some(reason);
        if (self.cached.service.is_some() || self.record.expected_backend.is_some())
            && !self.explicitly_disconnected
        {
            self.reconnect.schedule_keepalive(Instant::now());
        }
    }
}

#[derive(Default)]
pub(in crate::runtime) struct PollReport {
    pub(in crate::runtime) changed: bool,
    pub(in crate::runtime) primary_dead_link: Option<String>,
    pub(in crate::runtime) lost_secondary: Vec<(BackendId, String)>,
    pub(in crate::runtime) reconnected_secondary: Vec<BackendId>,
    pub(in crate::runtime) wake_verified_backends: Vec<BackendId>,
}

pub(super) struct DialAdmission {
    pub(super) reconnect: bool,
    pub(super) replies: Vec<DialReply>,
}

pub(super) struct SecondaryDial {
    pub(super) attempted: ProfileRecord,
    pub(super) started_clock: ClockSample,
    // A canceled blocking dial may still be running. Keep its slot until it
    // finishes, but revoke its ability to bind or publish anything.
    pub(super) admission: Option<DialAdmission>,
    pub(super) task: JoinHandle<Result<(BackendOwner, RegistrySnapshot, ServiceId), String>>,
}

impl SecondaryDial {
    pub(super) fn cancel(&mut self, reason: &str) {
        if let Some(admission) = self.admission.take() {
            for reply in admission.replies {
                let _ = reply.try_send(Err(reason.to_owned()));
            }
            self.task.abort();
        }
    }
}
