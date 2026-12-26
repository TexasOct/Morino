//! Multi-host management, profile CRUD, and pairing bridge exported as `MorinoHosts`.

use std::{sync::mpsc, time::Duration};

use morino_ui_workspace::snapshot::{ATTACHED_DAEMON_ROW, HostChange, LOCAL_DAEMON_ROW};
use morino_wire::pairing::{
    PairingPayload, WireDeviceTransportSync, WirePairingTransportSet, WireRelayProviderConfig,
    WireTransportMode,
};
use nsh_core::prelude::*;

use self::pairing::CLIENT_PAIRING;
use super::runtime::{
    HostSummary, active_connection, host_summary, latest_snapshot, project_path_from_id,
    with_latest_snapshot,
};
use crate::{
    daemon::{ProfileCatalog, ProfileDraft, ProfileEndpoint, ProfileId, ProfileRecord},
    ipc::{
        PairInput, default_device_name, discover_nearby_hosts, pair_with_host,
        pair_with_host_with_relay, parse_host_port_override,
    },
    runtime::{ProfileChange, WorkspaceHandle},
};

mod pairing;

/// Multi-host management and pairing bridge delegating all transport/crypto to Rust.
#[module]
pub struct MorinoHosts;

#[module]
impl MorinoHosts {
    /// Returns the live host list with connection phase and management capabilities.
    pub fn list_hosts() -> Vec<HostSummary> {
        latest_snapshot()
            .map(|snapshot| {
                snapshot
                    .daemons
                    .iter()
                    .enumerate()
                    .map(|(index, daemon)| host_summary(daemon, &snapshot, index))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Schedules a non-disruptive Ping/Pong latency probe on every connected daemon link.
    pub fn probe_latency() -> bool {
        let Some(connection) = active_connection() else {
            return false;
        };
        connection.probe_daemon_latency()
    }

    /// Selects a host by focusing its first available workspace.
    pub fn switch_host(host_key: String) -> bool {
        let Some(connection) = active_connection() else {
            return false;
        };
        let Some(snapshot) = latest_snapshot() else {
            return false;
        };
        let Some(daemon) = snapshot
            .daemons
            .iter()
            .find(|daemon| daemon.key == host_key)
        else {
            return false;
        };
        if let Some(workspace) = daemon.workspaces.first() {
            return connection
                .select_with_hints(workspace.key.clone(), Vec::new())
                .is_ok();
        }
        daemon.connected
    }

    /// Triggers reconnect of an offline host (matching Rust `connection.reconnect()` / `connect_daemon`).
    pub fn reconnect_host(host_key: String) -> bool {
        let Some(connection) = active_connection() else {
            return false;
        };
        let target = with_latest_snapshot(|slot| {
            slot.and_then(|snapshot| {
                snapshot
                    .daemons
                    .iter()
                    .find(|daemon| {
                        daemon.key == host_key
                            || daemon
                                .id
                                .as_ref()
                                .is_some_and(|id| id.as_str() == host_key.as_str())
                    })
                    .map(|daemon| (daemon.primary, daemon.id.clone()))
            })
        });
        if let Some((primary, profile_id)) = target {
            if primary || host_key == LOCAL_DAEMON_ROW || host_key == ATTACHED_DAEMON_ROW {
                let ok = connection.reconnect().is_ok();
                connection.probe_offline_daemons();
                return ok;
            }
            if let Some(id) = profile_id {
                return connection.connect_daemon(id).is_ok();
            }
        }
        if host_key == LOCAL_DAEMON_ROW || host_key == ATTACHED_DAEMON_ROW {
            let ok = connection.reconnect().is_ok();
            connection.probe_offline_daemons();
            return ok;
        }
        if let Ok(profile_id) = ProfileId::parse(&host_key) {
            return connection.connect_daemon(profile_id).is_ok();
        }
        let ok = connection.reconnect().is_ok();
        connection.probe_offline_daemons();
        ok
    }

    /// Starts pairing on the selected host service (all crypto/pinning remains in Rust).
    pub fn pairing_begin(host_key: String) -> String {
        let failure =
            |message: &str| serde_json::json!({ "ok": false, "error": message }).to_string();
        let Some(connection) = active_connection() else {
            return failure("Daemon connection not active");
        };
        let Some(snapshot) = latest_snapshot() else {
            return failure("Host snapshot unavailable");
        };
        let Some(service) = snapshot
            .daemons
            .iter()
            .find(|daemon| daemon.key == host_key)
            .and_then(|daemon| daemon.service.clone())
        else {
            return failure("Host service unavailable");
        };
        let Some(handle) = connection.feature::<WorkspaceHandle>() else {
            return failure("Workspace runtime unavailable");
        };
        match handle.pairing_begin(service) {
            Ok(receiver) => match receiver.recv_timeout(Duration::from_secs(3)) {
                Ok(Ok(session)) => {
                    serde_json::json!({ "ok": true, "session": session }).to_string()
                }
                Ok(Err(error)) => serde_json::json!({ "ok": false, "error": error }).to_string(),
                Err(_) => failure("Pairing timed out"),
            },
            Err(error) => serde_json::json!({ "ok": false, "error": error }).to_string(),
        }
    }

    /// Polls pairing status for the selected host service.
    pub fn pairing_status(host_key: String) -> String {
        let failure =
            |message: &str| serde_json::json!({ "ok": false, "error": message }).to_string();
        let Some(connection) = active_connection() else {
            return failure("Daemon connection not active");
        };
        let Some(snapshot) = latest_snapshot() else {
            return failure("Host snapshot unavailable");
        };
        let Some(service) = snapshot
            .daemons
            .iter()
            .find(|daemon| daemon.key == host_key)
            .and_then(|daemon| daemon.service.clone())
        else {
            return failure("Host service unavailable");
        };
        let Some(handle) = connection.feature::<WorkspaceHandle>() else {
            return failure("Workspace runtime unavailable");
        };
        match handle.pairing_status(service) {
            Ok(receiver) => match receiver.recv_timeout(Duration::from_secs(2)) {
                Ok(Ok(status)) => serde_json::json!({ "ok": true, "status": status }).to_string(),
                Ok(Err(error)) => serde_json::json!({ "ok": false, "error": error }).to_string(),
                Err(_) => failure("Pairing status timed out"),
            },
            Err(error) => serde_json::json!({ "ok": false, "error": error }).to_string(),
        }
    }

    /// Approves or rejects a pending pairing request via the shared Rust state machine.
    pub fn pairing_decide(host_key: String, request_id: String, approve: bool) -> bool {
        let Some(connection) = active_connection() else {
            return false;
        };
        let Some(snapshot) = latest_snapshot() else {
            return false;
        };
        let Some(service) = snapshot
            .daemons
            .iter()
            .find(|d| d.key == host_key)
            .and_then(|d| d.service.clone())
        else {
            return false;
        };
        let Some(handle) = connection.feature::<WorkspaceHandle>() else {
            return false;
        };
        handle
            .pairing_decide(service, request_id, approve)
            .ok()
            .and_then(|receiver| receiver.recv_timeout(Duration::from_secs(2)).ok())
            .is_some_and(|result| result.is_ok())
    }

    /// Cancels the active pairing session on a host.
    pub fn pairing_cancel(host_key: String) -> bool {
        let Some(connection) = active_connection() else {
            return false;
        };
        let Some(snapshot) = latest_snapshot() else {
            return false;
        };
        let Some(service) = snapshot
            .daemons
            .iter()
            .find(|d| d.key == host_key)
            .and_then(|d| d.service.clone())
        else {
            return false;
        };
        let Some(handle) = connection.feature::<WorkspaceHandle>() else {
            return false;
        };
        handle
            .pairing_cancel(service)
            .ok()
            .and_then(|receiver| receiver.recv_timeout(Duration::from_secs(2)).ok())
            .is_some_and(|result| result.is_ok())
    }

    /// Revokes one paired device credential through Rust.
    pub fn pairing_revoke(host_key: String, device_id: String) -> bool {
        let Some(connection) = active_connection() else {
            return false;
        };
        let Some(snapshot) = latest_snapshot() else {
            return false;
        };
        let Some(service) = snapshot
            .daemons
            .iter()
            .find(|d| d.key == host_key)
            .and_then(|d| d.service.clone())
        else {
            return false;
        };
        let Some(handle) = connection.feature::<WorkspaceHandle>() else {
            return false;
        };
        handle
            .pairing_revoke(service, device_id)
            .ok()
            .and_then(|receiver| receiver.recv_timeout(Duration::from_secs(2)).ok())
            .is_some_and(|result| result.is_ok())
    }

    /// Reads current host transport configuration (Direct vs Relay) and provider readiness.
    pub fn pairing_transport_get(host_key: String) -> String {
        let failure =
            |message: &str| serde_json::json!({ "ok": false, "error": message }).to_string();
        let Some(connection) = active_connection() else {
            return failure("Daemon connection not active");
        };
        let Some(snapshot) = latest_snapshot() else {
            return failure("Host snapshot unavailable");
        };
        let Some(service) = snapshot
            .daemons
            .iter()
            .find(|daemon| daemon.key == host_key)
            .and_then(|daemon| daemon.service.clone())
        else {
            return failure("Host service unavailable");
        };
        let Some(handle) = connection.feature::<WorkspaceHandle>() else {
            return failure("Workspace runtime unavailable");
        };
        match handle.pairing_transport_get(service) {
            Ok(receiver) => match receiver.recv_timeout(Duration::from_secs(4)) {
                Ok(Ok(transport)) => {
                    serde_json::json!({ "ok": true, "transport": transport }).to_string()
                }
                Ok(Err(error)) => failure(&error),
                Err(_) => failure("Transport status timed out"),
            },
            Err(error) => failure(&error),
        }
    }

    /// Switches host transport mode (Direct vs Relay) with pre-flight verification and
    /// seamless credential/profile migration when called on an already-paired remote host.
    pub fn pairing_transport_set(host_key: String, payload_json: String) -> String {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct TransportSetPayload {
            mode: WireTransportMode,
            #[serde(default)]
            advertise_hosts: Option<Vec<String>>,
            #[serde(default)]
            relay: Option<WireRelayProviderConfig>,
        }

        let failure =
            |message: &str| serde_json::json!({ "ok": false, "error": message }).to_string();
        let payload: TransportSetPayload = match serde_json::from_str(&payload_json) {
            Ok(parsed) => parsed,
            Err(error) => return failure(&format!("Invalid transport payload: {error}")),
        };
        let Some(connection) = active_connection() else {
            return failure("Daemon connection not active");
        };
        let Some(snapshot) = latest_snapshot() else {
            return failure("Host snapshot unavailable");
        };
        let Some(service) = snapshot
            .daemons
            .iter()
            .find(|daemon| daemon.key == host_key)
            .and_then(|daemon| daemon.service.clone())
        else {
            return failure("Host service unavailable");
        };
        let Some(handle) = connection.feature::<WorkspaceHandle>() else {
            return failure("Workspace runtime unavailable");
        };
        let request = WirePairingTransportSet {
            schema: morino_wire::WIRE_SCHEMA_VERSION,
            service: morino_wire::ids::WireServiceId {
                backend: morino_wire::ids::WireBackendId {
                    value: String::new(),
                },
                epoch: 0,
            },
            mode: payload.mode,
            advertise_hosts: payload.advertise_hosts,
            relay: payload.relay,
        };
        match handle.pairing_transport_set(service, request) {
            Ok(receiver) => match receiver.recv_timeout(Duration::from_secs(12)) {
                Ok(Ok(result)) => {
                    let mut synced = false;
                    let mut sync_error: Option<String> = None;
                    if let Some(sync) = result.client_sync {
                        match apply_remote_transport_sync(&connection, &sync) {
                            Ok(()) => synced = true,
                            Err(err) => sync_error = Some(err),
                        }
                    }
                    serde_json::json!({
                        "ok": true,
                        "transport": result.transport,
                        "synced": synced,
                        "syncError": sync_error,
                    })
                    .to_string()
                }
                Ok(Err(error)) => failure(&error),
                Err(_) => failure("Transport switch timed out"),
            },
            Err(error) => failure(&error),
        }
    }

    /// Loads saved remote daemon profiles from the local profile catalog.
    pub fn load_profiles() -> String {
        let Some(connection) = active_connection() else {
            return serde_json::json!({ "ok": false, "error": "Daemon connection not active" })
                .to_string();
        };
        match connection.load_daemon_profiles() {
            Ok(rx) => match rx.recv_timeout(Duration::from_secs(2)) {
                Ok(Ok(catalog)) => serialize_profile_catalog(&catalog),
                Ok(Err(error)) => serde_json::json!({ "ok": false, "error": error }).to_string(),
                Err(_) => serde_json::json!({ "ok": false, "error": "Loading profiles timed out" })
                    .to_string(),
            },
            Err(error) => serde_json::json!({ "ok": false, "error": error }).to_string(),
        }
    }

    /// Connects a saved remote daemon profile (or reconnects local/primary host).
    pub fn connect_host(host_key_or_profile_id: String) -> bool {
        let Some(connection) = active_connection() else {
            return false;
        };
        let is_primary = with_latest_snapshot(|slot| {
            slot.is_some_and(|snapshot| {
                snapshot.daemons.iter().any(|daemon| {
                    daemon.primary
                        && (daemon.key == host_key_or_profile_id
                            || daemon
                                .id
                                .as_ref()
                                .is_some_and(|id| id.as_str() == host_key_or_profile_id.as_str()))
                })
            })
        });
        if is_primary
            || host_key_or_profile_id == LOCAL_DAEMON_ROW
            || host_key_or_profile_id == ATTACHED_DAEMON_ROW
        {
            let ok = connection.reconnect().is_ok();
            connection.probe_offline_daemons();
            return ok;
        }
        let Ok(profile_id) = ProfileId::parse(host_key_or_profile_id) else {
            let ok = connection.reconnect().is_ok();
            connection.probe_offline_daemons();
            return ok;
        };
        connection.connect_daemon(profile_id).is_ok()
    }

    /// Disconnects a saved remote daemon profile.
    pub fn disconnect_host(profile_id: String) -> bool {
        let Some(connection) = active_connection() else {
            return false;
        };
        let Ok(id) = ProfileId::parse(profile_id) else {
            return false;
        };
        connection.disconnect_daemon(id).is_ok()
    }

    /// Updates a saved remote daemon profile (honoring address-locked TLS profiles).
    pub fn edit_profile(
        revision: u64,
        profile_id: String,
        label: String,
        address: String,
    ) -> String {
        let failure = |msg: &str| serde_json::json!({ "ok": false, "error": msg }).to_string();
        let Some(connection) = active_connection() else {
            return failure("Daemon connection not active");
        };
        let Ok(id) = ProfileId::parse(profile_id) else {
            return failure("Invalid profile id");
        };
        let catalog = match connection.load_daemon_profiles() {
            Ok(rx) => match rx.recv_timeout(Duration::from_secs(2)) {
                Ok(Ok(catalog)) => catalog,
                Ok(Err(err)) => return failure(&err),
                Err(_) => return failure("Loading profiles timed out"),
            },
            Err(err) => return failure(&err),
        };
        let Some(record) = catalog.get(&id) else {
            return failure("Profile not found");
        };
        let endpoint = &record.configuration.endpoint;
        let credentials_dir = crate::persistence::preferences::paired_credentials_directory();
        let draft = if profile_address_locked(record)
            || address.trim() == profile_endpoint_text(endpoint, &credentials_dir)
        {
            Ok(ProfileDraft {
                label: label.trim().to_owned(),
                endpoint: endpoint.clone(),
            })
        } else {
            ProfileDraft::from_url(label.trim(), address.trim())
        };
        let draft = match draft {
            Ok(draft) => draft,
            Err(err) => return failure(&err.to_string()),
        };
        match connection.edit_daemon_profiles(revision, ProfileChange::Update(id, draft)) {
            Ok(rx) => match rx.recv_timeout(Duration::from_secs(3)) {
                Ok(Ok(updated)) => serialize_profile_catalog(&updated),
                Ok(Err(err)) => failure(&err),
                Err(_) => failure("Saving profile timed out"),
            },
            Err(err) => failure(&err),
        }
    }

    /// Removes a saved remote daemon profile.
    pub fn delete_profile(revision: u64, profile_id: String) -> String {
        let failure = |msg: &str| serde_json::json!({ "ok": false, "error": msg }).to_string();
        let Some(connection) = active_connection() else {
            return failure("Daemon connection not active");
        };
        let Ok(id) = ProfileId::parse(profile_id) else {
            return failure("Invalid profile id");
        };
        match connection.edit_daemon_profiles(revision, ProfileChange::Remove(id)) {
            Ok(rx) => match rx.recv_timeout(Duration::from_secs(3)) {
                Ok(Ok(updated)) => serialize_profile_catalog(&updated),
                Ok(Err(err)) => failure(&err),
                Err(_) => failure("Removing profile timed out"),
            },
            Err(err) => failure(&err),
        }
    }

    /// Renames a host through `WorkspaceHandle::change_host`.
    pub fn rename_host(host_key: String, name: String) -> String {
        send_host_change(&host_key, HostChange::Name(name.trim().to_owned()))
    }

    /// Renames a project scoped to one host through `WorkspaceHandle::change_host`.
    pub fn rename_host_project(host_key: String, project_id: String, name: String) -> String {
        let Some(project) = project_path_from_id(&project_id) else {
            return serde_json::json!({ "ok": false, "error": "Invalid project id" }).to_string();
        };
        send_host_change(
            &host_key,
            HostChange::ProjectName {
                project,
                name: name.trim().to_owned(),
            },
        )
    }

    /// Archives or restores a project scoped to one host through `WorkspaceHandle::change_host`.
    pub fn archive_host_project(host_key: String, project_id: String, archived: bool) -> String {
        let Some(project) = project_path_from_id(&project_id) else {
            return serde_json::json!({ "ok": false, "error": "Invalid project id" }).to_string();
        };
        send_host_change(&host_key, HostChange::ProjectArchived { project, archived })
    }

    /// Returns the default client device name used when pairing with a remote host.
    pub fn default_device_name() -> String {
        default_device_name()
    }

    /// Resets transient client-side pairing wizard state.
    pub fn client_pairing_reset() -> bool {
        CLIENT_PAIRING.with(|slot| slot.borrow_mut().reset());
        true
    }

    /// Starts LAN discovery for nearby pairing hosts.
    pub fn client_pairing_discover() -> String {
        CLIENT_PAIRING.with(|slot| {
            let mut bridge = slot.borrow_mut();
            if !bridge.discovering {
                bridge.discovering = true;
                let (tx, rx) = mpsc::sync_channel(1);
                bridge.discover_rx = Some(rx);
                std::thread::spawn(move || {
                    let found = discover_nearby_hosts(Duration::from_millis(1200));
                    let _ = tx.send(found);
                });
            }
            bridge.to_json()
        })
    }

    /// Submits a 6-digit pairing code for a discovered nearby host.
    pub fn client_pairing_submit_code(pin: String, code: String, device_name: String) -> String {
        let failure = |msg: &str| serde_json::json!({ "ok": false, "error": msg }).to_string();
        let digits: String = code.chars().filter(char::is_ascii_digit).collect();
        if digits.len() != 6 {
            return failure("Enter a 6-digit pairing code");
        }
        CLIENT_PAIRING.with(|slot| {
            let mut bridge = slot.borrow_mut();
            if bridge.waiting_host.is_some() {
                return failure("Already waiting for approval");
            }
            let selected = bridge
                .hosts
                .iter()
                .find(|h| h.pin == pin)
                .cloned()
                .or_else(|| (bridge.hosts.len() == 1).then(|| bridge.hosts[0].clone()));
            let Some(host) = selected else {
                return failure("No nearby host selected");
            };
            let label = host.host_name.clone();
            let resolved_name = if device_name.trim().is_empty() {
                default_device_name()
            } else {
                device_name.trim().to_owned()
            };
            bridge.error = None;
            bridge.completed_host = None;
            bridge.waiting_host = Some(label.clone());
            let dir = crate::persistence::preferences::paired_credentials_directory();
            let (tx, rx) = mpsc::sync_channel(1);
            bridge.pair_rx = Some((label, rx));
            std::thread::spawn(move || {
                let result = pair_with_host(
                    PairInput {
                        endpoints: host.endpoints,
                        port: host.port,
                        pin: host.pin,
                        code: Some(digits),
                        token: None,
                        device_name: resolved_name,
                    },
                    &dir,
                );
                let _ = tx.send(result);
            });
            serde_json::json!({ "ok": true }).to_string()
        })
    }

    /// Submits a `morino-pair://` URI with an optional remote address override.
    pub fn client_pairing_submit_link(
        uri: String,
        remote_address: String,
        device_name: String,
    ) -> String {
        let failure = |msg: &str| serde_json::json!({ "ok": false, "error": msg }).to_string();
        let Ok(payload) = PairingPayload::decode_uri(uri.trim()) else {
            return failure("Invalid pairing link");
        };
        let (endpoints, port) = if remote_address.trim().is_empty() {
            (payload.endpoints, payload.port)
        } else {
            let Ok((host, port)) = parse_host_port_override(&remote_address, payload.port) else {
                return failure("Invalid remote address");
            };
            if port == payload.port {
                let mut merged = vec![host];
                for ep in payload.endpoints {
                    let trimmed = ep.trim();
                    if !trimmed.is_empty() && !merged.iter().any(|existing| existing == trimmed) {
                        merged.push(trimmed.to_owned());
                    }
                }
                (merged, port)
            } else {
                (vec![host], port)
            }
        };
        CLIENT_PAIRING.with(|slot| {
            let mut bridge = slot.borrow_mut();
            if bridge.waiting_host.is_some() {
                return failure("Already waiting for approval");
            }
            let label = payload.name.clone();
            let resolved_name = if device_name.trim().is_empty() {
                default_device_name()
            } else {
                device_name.trim().to_owned()
            };
            bridge.error = None;
            bridge.completed_host = None;
            bridge.waiting_host = Some(label.clone());
            let dir = crate::persistence::preferences::paired_credentials_directory();
            let (tx, rx) = mpsc::sync_channel(1);
            bridge.pair_rx = Some((label, rx));
            let relay = payload.relay;
            std::thread::spawn(move || {
                let result = pair_with_host_with_relay(
                    PairInput {
                        endpoints,
                        port,
                        pin: payload.pin,
                        code: Some(payload.code),
                        token: Some(payload.token),
                        device_name: resolved_name,
                    },
                    relay,
                    &dir,
                );
                let _ = tx.send(result);
            });
            serde_json::json!({ "ok": true }).to_string()
        })
    }

    /// Polls in-progress discovery/pairing tasks and returns current JSON state.
    pub fn client_pairing_poll() -> String {
        let connection = active_connection();
        CLIENT_PAIRING.with(|slot| {
            let mut bridge = slot.borrow_mut();
            bridge.poll(connection.as_ref());
            bridge.to_json()
        })
    }
}

fn profile_address_locked(record: &ProfileRecord) -> bool {
    record.expected_backend.is_some() || record.configuration.endpoint.is_unsupported()
}

fn profile_endpoint_text(endpoint: &ProfileEndpoint, credentials_dir: &std::path::Path) -> String {
    match endpoint {
        ProfileEndpoint::Unix { socket } => format!("unix://{}", socket.display()),
        ProfileEndpoint::Url { url } => url.clone(),
        ProfileEndpoint::Remote { host, port, .. }
            if host.contains(':') && !host.starts_with('[') =>
        {
            format!("tcp://[{host}]:{port}")
        }
        ProfileEndpoint::Remote { host, port, .. } => format!("tcp://{host}:{port}"),
        ProfileEndpoint::PairedTls {
            port: 0, device_id, ..
        } => crate::daemon::credentials::relay_address_for_device(credentials_dir, device_id)
            .unwrap_or_else(|| "Relay".to_owned()),
        ProfileEndpoint::PairedTls { host, port, .. }
            if host.contains(':') && !host.starts_with('[') =>
        {
            format!("tls://[{host}]:{port}")
        }
        ProfileEndpoint::PairedTls { host, port, .. } => format!("tls://{host}:{port}"),
    }
}

fn profile_endpoint_hint(
    record: &ProfileRecord,
    credentials_dir: &std::path::Path,
) -> Option<String> {
    match &record.configuration.endpoint {
        ProfileEndpoint::PairedTls {
            port: 0, device_id, ..
        } => crate::daemon::credentials::relay_address_for_device(credentials_dir, device_id),
        ProfileEndpoint::PairedTls { host, port, .. }
        | ProfileEndpoint::Remote { host, port, .. } => Some(format!("{host}:{port}")),
        ProfileEndpoint::Url { url } => Some(url.clone()),
        ProfileEndpoint::Unix { .. } => None,
    }
}

fn serialize_profile_catalog(catalog: &ProfileCatalog) -> String {
    let credentials_dir = crate::persistence::preferences::paired_credentials_directory();
    let profiles: Vec<_> = catalog
        .profiles
        .iter()
        .map(|record| {
            let is_paired = matches!(
                record.configuration.endpoint,
                ProfileEndpoint::PairedTls { .. }
            );
            let is_relay = matches!(
                record.configuration.endpoint,
                ProfileEndpoint::PairedTls { port: 0, .. }
            );
            serde_json::json!({
                "id": record.id.as_str(),
                "label": record.configuration.label,
                "endpointText": profile_endpoint_text(&record.configuration.endpoint, &credentials_dir),
                "endpointHint": profile_endpoint_hint(record, &credentials_dir),
                "addressLocked": profile_address_locked(record),
                "isPaired": is_paired,
                "isRelay": is_relay,
            })
        })
        .collect();
    serde_json::json!({
        "ok": true,
        "revision": catalog.revision,
        "profiles": profiles,
    })
    .to_string()
}

fn send_host_change(host_key: &str, change: HostChange) -> String {
    let failure = |msg: &str| serde_json::json!({ "ok": false, "error": msg }).to_string();
    let Some(connection) = active_connection() else {
        return failure("Daemon connection unavailable");
    };
    let Some(snapshot) = latest_snapshot() else {
        return failure("Host snapshot unavailable");
    };
    let Some(row) = snapshot.daemons.iter().find(|d| d.key == host_key) else {
        return failure("Host not found");
    };
    if !row.connected || !row.can_manage_host {
        return failure("Host cannot be edited while disconnected");
    }
    let (Some(service), Some(version)) = (row.service.clone(), row.registry_version.clone()) else {
        return failure("Host registry version unavailable");
    };
    let Some(handle) = connection.feature::<WorkspaceHandle>() else {
        return failure("Workspace runtime unavailable");
    };
    match handle.change_host(service, version, change) {
        Ok(rx) => match rx.recv_timeout(Duration::from_secs(3)) {
            Ok(Ok(())) => serde_json::json!({ "ok": true }).to_string(),
            Ok(Err(err)) => failure(&err),
            Err(_) => failure("Host update timed out"),
        },
        Err(err) => failure(&err),
    }
}

fn apply_remote_transport_sync(
    connection: &std::rc::Rc<crate::runtime::Connection>,
    sync: &WireDeviceTransportSync,
) -> Result<(), String> {
    let dir = crate::persistence::preferences::paired_credentials_directory();
    let store = crate::daemon::credentials::CredentialStore::new(&dir);
    let mut creds = store
        .load(&sync.device_id)
        .map_err(|error| format!("Could not load local device credentials: {error}"))?;
    creds.relay = sync.relay.clone();
    store
        .save(&creds)
        .map_err(|error| format!("Could not save updated device credentials: {error}"))?;

    let catalog = connection
        .load_daemon_profiles()
        .map_err(|error| error.to_string())?
        .recv_timeout(Duration::from_secs(2))
        .map_err(|_| "Loading profiles timed out".to_owned())??;
    let Some(record) = catalog.profiles.iter().find(|entry| {
        matches!(
            &entry.configuration.endpoint,
            ProfileEndpoint::PairedTls { device_id, .. } if device_id == &sync.device_id
        )
    }) else {
        return Ok(());
    };
    let ProfileEndpoint::PairedTls {
        server_pin,
        device_id,
        ..
    } = &record.configuration.endpoint
    else {
        return Ok(());
    };
    let primary_host = if sync.port == 0 && sync.endpoints.is_empty() {
        "relay".to_owned()
    } else {
        sync.endpoints
            .first()
            .cloned()
            .unwrap_or_else(|| "127.0.0.1".to_owned())
    };
    let updated = ProfileDraft {
        label: record.configuration.label.clone(),
        endpoint: ProfileEndpoint::PairedTls {
            host: primary_host,
            port: sync.port,
            server_pin: server_pin.clone(),
            device_id: device_id.clone(),
            endpoints: if sync.port == 0 {
                Vec::new()
            } else {
                sync.endpoints.clone()
            },
        },
    };
    let profile_id = record.id.clone();
    connection
        .edit_daemon_profiles(
            catalog.revision,
            ProfileChange::Update(profile_id.clone(), updated),
        )?
        .recv_timeout(Duration::from_secs(3))
        .map_err(|_| "Updating host profile timed out".to_owned())??;
    let _ = connection.disconnect_daemon(profile_id.clone());
    let _ = connection.connect_daemon(profile_id);
    Ok(())
}
