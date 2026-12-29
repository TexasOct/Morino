//! Multi-host management, profile CRUD, multi-transport configuration, host
//! upgrade, and pairing bridge exported as `MorinoHosts`.
//!
//! Every RPC and disk-I/O method is `pub async fn`: the main thread only reads
//! memory snapshots and enqueues work (calling `connection.wake_worker()`), and
//! waits exclusively inside `nsh_core::element::blocking(...)`.

use std::time::Duration;

use morino_ui_workspace::snapshot::{ATTACHED_DAEMON_ROW, HostChange, LOCAL_DAEMON_ROW};
use morino_wire::{
    catalog::WireUpdateChannel,
    host_agents::{
        WireAgentPreset, WireHostAgentPresetUpsertRequest, WireHostSessionAgentUpsertRequest,
        WireHostTerminalAgentReorderRequest, WireHostTerminalAgentUpsertRequest,
        WireSessionAgentConfig, WireTerminalAgentConfig,
    },
    host_update::{WireHostUpdateApplyRequest, WireHostUpdateSetChannelRequest},
    pairing::{
        PairingPayload, WireRelayProviderConfig, WireStandbyPolicy, WireTransportDirectSet,
        WireTransportUpdate, WireTransportUpsert,
    },
};
use nsh_core::prelude::*;

use self::pairing::CLIENT_PAIRING;
use super::runtime::{
    HostSummary, active_connection, host_summary, latest_snapshot, project_path_from_id,
    with_latest_snapshot,
};
use crate::{
    daemon::{
        DirectEndpointOverride, HostColor, ProfileCatalog, ProfileDraft, ProfileEndpoint,
        ProfileId, ProfileRecord,
    },
    ipc::{
        PairInput, default_device_name, pair_with_host, pair_with_host_with_relays,
        parse_host_port_override,
    },
    runtime::{ProfileChange, WorkspaceHandle},
};

mod pairing;
#[cfg(test)]
mod tests;

/// Multi-host management and pairing bridge delegating all transport/crypto to Rust.
#[module]
pub struct MorinoHosts;

fn err_json(message: &str) -> String {
    serde_json::json!({ "ok": false, "error": message }).to_string()
}

fn lookup_service(host_key: &str) -> Result<morino_api::ServiceId, String> {
    let snapshot = latest_snapshot().ok_or_else(|| "Host snapshot unavailable".to_owned())?;
    snapshot
        .daemons
        .iter()
        .find(|daemon| daemon.key == host_key)
        .and_then(|daemon| daemon.service.clone())
        .ok_or_else(|| "Host service unavailable".to_owned())
}

fn empty_service() -> morino_wire::ids::WireServiceId {
    morino_wire::ids::WireServiceId {
        backend: morino_wire::ids::WireBackendId {
            value: String::new(),
        },
        epoch: 0,
    }
}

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
    pub async fn pairing_begin(host_key: String) -> String {
        let Some(connection) = active_connection() else {
            return err_json("Daemon connection not active");
        };
        let service = match lookup_service(&host_key) {
            Ok(service) => service,
            Err(err) => return err_json(&err),
        };
        let Some(handle) = connection.feature::<WorkspaceHandle>() else {
            return err_json("Workspace runtime unavailable");
        };
        let receiver = match handle.pairing_begin(service) {
            Ok(rx) => rx,
            Err(error) => return err_json(&error),
        };
        connection.wake_worker();
        nsh_core::element::blocking(
            move || match receiver.recv_timeout(Duration::from_secs(5)) {
                Ok(Ok(session)) => {
                    serde_json::json!({ "ok": true, "session": session }).to_string()
                }
                Ok(Err(error)) => err_json(&error),
                Err(_) => err_json("Pairing timed out"),
            },
        )
        .await
        .unwrap_or_else(|_| err_json("Pairing task interrupted"))
    }

    /// Fetches pairing status for the selected host service.
    pub async fn pairing_status(host_key: String) -> String {
        let Some(connection) = active_connection() else {
            return err_json("Daemon connection not active");
        };
        let service = match lookup_service(&host_key) {
            Ok(service) => service,
            Err(err) => return err_json(&err),
        };
        let Some(handle) = connection.feature::<WorkspaceHandle>() else {
            return err_json("Workspace runtime unavailable");
        };
        let receiver = match handle.pairing_status(service) {
            Ok(rx) => rx,
            Err(error) => return err_json(&error),
        };
        connection.wake_worker();
        nsh_core::element::blocking(
            move || match receiver.recv_timeout(Duration::from_secs(4)) {
                Ok(Ok(status)) => serde_json::json!({ "ok": true, "status": status }).to_string(),
                Ok(Err(error)) => err_json(&error),
                Err(_) => err_json("Pairing status timed out"),
            },
        )
        .await
        .unwrap_or_else(|_| err_json("Pairing status task interrupted"))
    }

    /// Approves or rejects a pending pairing request via the shared Rust state machine.
    pub async fn pairing_decide(host_key: String, request_id: String, approve: bool) -> bool {
        let Some(connection) = active_connection() else {
            return false;
        };
        let Ok(service) = lookup_service(&host_key) else {
            return false;
        };
        let Some(handle) = connection.feature::<WorkspaceHandle>() else {
            return false;
        };
        let Ok(receiver) = handle.pairing_decide(service, request_id, approve) else {
            return false;
        };
        connection.wake_worker();
        nsh_core::element::blocking(move || {
            receiver
                .recv_timeout(Duration::from_secs(5))
                .ok()
                .is_some_and(|result| result.is_ok())
        })
        .await
        .unwrap_or(false)
    }

    /// Cancels the active pairing session on a host without blocking the UI thread.
    pub async fn pairing_cancel(host_key: String) -> bool {
        let Some(connection) = active_connection() else {
            return false;
        };
        let Ok(service) = lookup_service(&host_key) else {
            return false;
        };
        let Some(handle) = connection.feature::<WorkspaceHandle>() else {
            return false;
        };
        let Ok(receiver) = handle.pairing_cancel(service) else {
            return false;
        };
        connection.wake_worker();
        nsh_core::element::blocking(move || {
            receiver
                .recv_timeout(Duration::from_secs(3))
                .ok()
                .is_some_and(|result| result.is_ok())
        })
        .await
        .unwrap_or(false)
    }

    /// Revokes one paired device credential through Rust.
    pub async fn pairing_revoke(host_key: String, device_id: String) -> bool {
        let Some(connection) = active_connection() else {
            return false;
        };
        let Ok(service) = lookup_service(&host_key) else {
            return false;
        };
        let Some(handle) = connection.feature::<WorkspaceHandle>() else {
            return false;
        };
        let Ok(receiver) = handle.pairing_revoke(service, device_id) else {
            return false;
        };
        connection.wake_worker();
        nsh_core::element::blocking(move || {
            receiver
                .recv_timeout(Duration::from_secs(5))
                .ok()
                .is_some_and(|result| result.is_ok())
        })
        .await
        .unwrap_or(false)
    }

    /// Reads the sanitized multi-transport catalog for a host (`host.transports_get`).
    pub async fn transports_get(host_key: String) -> String {
        let Some(connection) = active_connection() else {
            return err_json("Daemon connection not active");
        };
        let service = match lookup_service(&host_key) {
            Ok(service) => service,
            Err(err) => return err_json(&err),
        };
        let Some(handle) = connection.feature::<WorkspaceHandle>() else {
            return err_json("Workspace runtime unavailable");
        };
        let receiver = match handle.transports_get(service) {
            Ok(rx) => rx,
            Err(error) => return err_json(&error),
        };
        connection.wake_worker();
        nsh_core::element::blocking(
            move || match receiver.recv_timeout(Duration::from_secs(5)) {
                Ok(Ok(transports)) => {
                    serde_json::json!({ "ok": true, "transports": transports }).to_string()
                }
                Ok(Err(error)) => err_json(&error),
                Err(_) => err_json("Loading host transports timed out"),
            },
        )
        .await
        .unwrap_or_else(|_| err_json("Transport query interrupted"))
    }

    /// Updates host direct listener enablement or advertised hosts (`host.transport_direct_set`).
    pub async fn transport_direct_set(host_key: String, payload_json: String) -> String {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct DirectSetPayload {
            #[serde(default)]
            enabled: Option<bool>,
            #[serde(default)]
            advertise_hosts: Option<Vec<String>>,
        }

        let payload: DirectSetPayload = match serde_json::from_str(&payload_json) {
            Ok(parsed) => parsed,
            Err(error) => return err_json(&format!("Invalid direct transport payload: {error}")),
        };
        let Some(connection) = active_connection() else {
            return err_json("Daemon connection not active");
        };
        let service = match lookup_service(&host_key) {
            Ok(service) => service,
            Err(err) => return err_json(&err),
        };
        let Some(handle) = connection.feature::<WorkspaceHandle>() else {
            return err_json("Workspace runtime unavailable");
        };
        let req = WireTransportDirectSet {
            schema: morino_wire::WIRE_SCHEMA_VERSION,
            service: empty_service(),
            enabled: payload.enabled,
            advertise_hosts: payload.advertise_hosts,
        };
        let receiver = match handle.transport_direct_set(service, req) {
            Ok(rx) => rx,
            Err(error) => return err_json(&error),
        };
        connection.wake_worker();
        nsh_core::element::blocking(
            move || match receiver.recv_timeout(Duration::from_secs(8)) {
                Ok(Ok(transports)) => {
                    serde_json::json!({ "ok": true, "transports": transports }).to_string()
                }
                Ok(Err(error)) => err_json(&error),
                Err(_) => err_json("Direct transport update timed out"),
            },
        )
        .await
        .unwrap_or_else(|_| err_json("Direct transport update interrupted"))
    }

    /// Upserts one relay/overlay transport entry on a host (`host.transport_upsert`).
    pub async fn transport_upsert(host_key: String, payload_json: String) -> String {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct UpsertPayload {
            label: String,
            #[serde(default = "default_true")]
            enabled: bool,
            #[serde(default)]
            priority: Option<u16>,
            #[serde(default)]
            standby_policy: WireStandbyPolicy,
            config: WireRelayProviderConfig,
        }
        fn default_true() -> bool {
            true
        }

        let payload: UpsertPayload = match serde_json::from_str(&payload_json) {
            Ok(parsed) => parsed,
            Err(error) => return err_json(&format!("Invalid transport payload: {error}")),
        };
        let Some(connection) = active_connection() else {
            return err_json("Daemon connection not active");
        };
        let service = match lookup_service(&host_key) {
            Ok(service) => service,
            Err(err) => return err_json(&err),
        };
        let Some(handle) = connection.feature::<WorkspaceHandle>() else {
            return err_json("Workspace runtime unavailable");
        };
        let req = WireTransportUpsert {
            schema: morino_wire::WIRE_SCHEMA_VERSION,
            service: empty_service(),
            label: payload.label,
            enabled: payload.enabled,
            priority: payload.priority,
            standby_policy: payload.standby_policy,
            config: payload.config,
        };
        let receiver = match handle.transport_upsert(service, req) {
            Ok(rx) => rx,
            Err(error) => return err_json(&error),
        };
        connection.wake_worker();
        nsh_core::element::blocking(
            move || match receiver.recv_timeout(Duration::from_secs(15)) {
                Ok(Ok(result)) => serde_json::json!({
                    "ok": true,
                    "endpointId": result.endpoint_id,
                    "reused": result.reused,
                    "transports": result.transports,
                })
                .to_string(),
                Ok(Err(error)) => err_json(&error),
                Err(_) => err_json("Adding transport timed out"),
            },
        )
        .await
        .unwrap_or_else(|_| err_json("Add transport interrupted"))
    }

    /// Updates one existing host transport entry (`host.transport_update`).
    pub async fn transport_update(host_key: String, payload_json: String) -> String {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct UpdatePayload {
            endpoint_id: String,
            #[serde(default)]
            label: Option<String>,
            #[serde(default)]
            enabled: Option<bool>,
            #[serde(default)]
            priority: Option<u16>,
            #[serde(default)]
            allow_p2p: Option<bool>,
            #[serde(default)]
            standby_policy: Option<WireStandbyPolicy>,
            #[serde(default)]
            url: Option<String>,
            #[serde(default)]
            public_url: Option<String>,
        }

        let payload: UpdatePayload = match serde_json::from_str(&payload_json) {
            Ok(parsed) => parsed,
            Err(error) => return err_json(&format!("Invalid transport update payload: {error}")),
        };
        let Some(connection) = active_connection() else {
            return err_json("Daemon connection not active");
        };
        let service = match lookup_service(&host_key) {
            Ok(service) => service,
            Err(err) => return err_json(&err),
        };
        let Some(handle) = connection.feature::<WorkspaceHandle>() else {
            return err_json("Workspace runtime unavailable");
        };
        let req = WireTransportUpdate {
            schema: morino_wire::WIRE_SCHEMA_VERSION,
            service: empty_service(),
            endpoint_id: payload.endpoint_id,
            label: payload.label,
            enabled: payload.enabled,
            priority: payload.priority,
            allow_p2p: payload.allow_p2p,
            standby_policy: payload.standby_policy,
            url: payload.url,
            public_url: payload.public_url,
        };
        let receiver = match handle.transport_update(service, req) {
            Ok(rx) => rx,
            Err(error) => return err_json(&error),
        };
        connection.wake_worker();
        nsh_core::element::blocking(
            move || match receiver.recv_timeout(Duration::from_secs(8)) {
                Ok(Ok(transports)) => {
                    serde_json::json!({ "ok": true, "transports": transports }).to_string()
                }
                Ok(Err(error)) => err_json(&error),
                Err(_) => err_json("Transport update timed out"),
            },
        )
        .await
        .unwrap_or_else(|_| err_json("Transport update interrupted"))
    }

    /// Removes a non-env-managed host transport entry (`host.transport_remove`).
    pub async fn transport_remove(host_key: String, endpoint_id: String) -> String {
        let Some(connection) = active_connection() else {
            return err_json("Daemon connection not active");
        };
        let service = match lookup_service(&host_key) {
            Ok(service) => service,
            Err(err) => return err_json(&err),
        };
        let Some(handle) = connection.feature::<WorkspaceHandle>() else {
            return err_json("Workspace runtime unavailable");
        };
        let receiver = match handle.transport_remove(service, endpoint_id) {
            Ok(rx) => rx,
            Err(error) => return err_json(&error),
        };
        connection.wake_worker();
        nsh_core::element::blocking(
            move || match receiver.recv_timeout(Duration::from_secs(8)) {
                Ok(Ok(transports)) => {
                    serde_json::json!({ "ok": true, "transports": transports }).to_string()
                }
                Ok(Err(error)) => err_json(&error),
                Err(_) => err_json("Removing transport timed out"),
            },
        )
        .await
        .unwrap_or_else(|_| err_json("Remove transport interrupted"))
    }

    /// Reads the host upgrade status (`host.update_status`).
    pub async fn host_update_status(host_key: String) -> String {
        let Some(connection) = active_connection() else {
            return err_json("Daemon connection not active");
        };
        let service = match lookup_service(&host_key) {
            Ok(service) => service,
            Err(err) => return err_json(&err),
        };
        let Some(handle) = connection.feature::<WorkspaceHandle>() else {
            return err_json("Workspace runtime unavailable");
        };
        let receiver = match handle.host_update_status(service) {
            Ok(rx) => rx,
            Err(error) => return err_json(&error),
        };
        connection.wake_worker();
        nsh_core::element::blocking(
            move || match receiver.recv_timeout(Duration::from_secs(5)) {
                Ok(Ok(update)) => serde_json::json!({ "ok": true, "update": update }).to_string(),
                Ok(Err(error)) => err_json(&error),
                Err(_) => err_json("Host update status timed out"),
            },
        )
        .await
        .unwrap_or_else(|_| err_json("Host update status interrupted"))
    }

    /// Triggers a signed release manifest check on the host (`host.update_check`).
    pub async fn host_update_check(host_key: String) -> String {
        let Some(connection) = active_connection() else {
            return err_json("Daemon connection not active");
        };
        let service = match lookup_service(&host_key) {
            Ok(service) => service,
            Err(err) => return err_json(&err),
        };
        let Some(handle) = connection.feature::<WorkspaceHandle>() else {
            return err_json("Workspace runtime unavailable");
        };
        let receiver = match handle.host_update_check(service) {
            Ok(rx) => rx,
            Err(error) => return err_json(&error),
        };
        connection.wake_worker();
        nsh_core::element::blocking(
            move || match receiver.recv_timeout(Duration::from_secs(20)) {
                Ok(Ok(update)) => serde_json::json!({ "ok": true, "update": update }).to_string(),
                Ok(Err(error)) => err_json(&error),
                Err(_) => err_json("Checking for host updates timed out"),
            },
        )
        .await
        .unwrap_or_else(|_| err_json("Host update check interrupted"))
    }

    /// Switches the target daemon's release channel (`host.update_set_channel`).
    pub async fn host_update_set_channel(host_key: String, channel: String) -> String {
        let channel = match channel.trim().to_ascii_lowercase().as_str() {
            "stable" => WireUpdateChannel::Stable,
            "nightly" => WireUpdateChannel::Nightly,
            _ => return err_json("Invalid update channel"),
        };
        let Some(connection) = active_connection() else {
            return err_json("Daemon connection not active");
        };
        let service = match lookup_service(&host_key) {
            Ok(service) => service,
            Err(err) => return err_json(&err),
        };
        let Some(handle) = connection.feature::<WorkspaceHandle>() else {
            return err_json("Workspace runtime unavailable");
        };
        let req = WireHostUpdateSetChannelRequest {
            schema: morino_wire::WIRE_SCHEMA_VERSION,
            service: empty_service(),
            channel,
        };
        let receiver = match handle.host_update_set_channel(service, req) {
            Ok(rx) => rx,
            Err(error) => return err_json(&error),
        };
        connection.wake_worker();
        nsh_core::element::blocking(
            move || match receiver.recv_timeout(Duration::from_secs(20)) {
                Ok(Ok(update)) => serde_json::json!({ "ok": true, "update": update }).to_string(),
                Ok(Err(error)) => err_json(&error),
                Err(_) => err_json("Switching host update channel timed out"),
            },
        )
        .await
        .unwrap_or_else(|_| err_json("Host update channel switch interrupted"))
    }

    /// Starts a supervised in-place host upgrade (`host.update_apply`).
    pub async fn host_update_apply(host_key: String, target_version: String) -> String {
        let Some(connection) = active_connection() else {
            return err_json("Daemon connection not active");
        };
        let service = match lookup_service(&host_key) {
            Ok(service) => service,
            Err(err) => return err_json(&err),
        };
        let Some(handle) = connection.feature::<WorkspaceHandle>() else {
            return err_json("Workspace runtime unavailable");
        };
        let req = WireHostUpdateApplyRequest {
            schema: morino_wire::WIRE_SCHEMA_VERSION,
            service: empty_service(),
            target_version,
        };
        let receiver = match handle.host_update_apply(service, req) {
            Ok(rx) => rx,
            Err(error) => return err_json(&error),
        };
        connection.wake_worker();
        nsh_core::element::blocking(
            move || match receiver.recv_timeout(Duration::from_secs(10)) {
                Ok(Ok(update)) => serde_json::json!({ "ok": true, "update": update }).to_string(),
                Ok(Err(error)) => err_json(&error),
                Err(_) => err_json("Starting host upgrade timed out"),
            },
        )
        .await
        .unwrap_or_else(|_| err_json("Host upgrade request interrupted"))
    }

    /// Reads the host's session Agent, preset, and terminal Agent snapshot.
    pub async fn host_agents_get(host_key: String) -> String {
        call_host_agents(
            &host_key,
            Duration::from_secs(5),
            "Host agents query timed out",
            "Host agents query interrupted",
            |handle, service| handle.host_agents_get(service),
        )
        .await
    }

    /// Creates or updates a session Agent on the host.
    pub async fn host_session_agent_upsert(host_key: String, agent_json: String) -> String {
        let agent: WireSessionAgentConfig = match serde_json::from_str(&agent_json) {
            Ok(agent) => agent,
            Err(_) => return err_json("Invalid session agent payload"),
        };
        let request = WireHostSessionAgentUpsertRequest {
            schema: morino_wire::WIRE_SCHEMA_VERSION,
            service: empty_service(),
            agent,
        };
        call_host_agents(
            &host_key,
            Duration::from_secs(8),
            "Saving session agent timed out",
            "Saving session agent interrupted",
            move |handle, service| handle.host_session_agent_upsert(service, request),
        )
        .await
    }

    /// Removes a custom session Agent from the host.
    pub async fn host_session_agent_remove(host_key: String, id: String) -> String {
        call_host_agents(
            &host_key,
            Duration::from_secs(8),
            "Removing session agent timed out",
            "Removing session agent interrupted",
            move |handle, service| handle.host_session_agent_remove(service, id),
        )
        .await
    }

    /// Probes a session Agent executable on the host.
    pub async fn host_session_agent_probe(host_key: String, id: String) -> String {
        call_host_agents(
            &host_key,
            Duration::from_secs(12),
            "Probing session agent timed out",
            "Probing session agent interrupted",
            move |handle, service| handle.host_session_agent_probe(service, id),
        )
        .await
    }

    /// Creates or updates an optional session preset on the host.
    pub async fn host_agent_preset_upsert(host_key: String, preset_json: String) -> String {
        let preset: WireAgentPreset = match serde_json::from_str(&preset_json) {
            Ok(preset) => preset,
            Err(_) => return err_json("Invalid agent preset payload"),
        };
        let request = WireHostAgentPresetUpsertRequest {
            schema: morino_wire::WIRE_SCHEMA_VERSION,
            service: empty_service(),
            preset,
        };
        call_host_agents(
            &host_key,
            Duration::from_secs(8),
            "Saving agent preset timed out",
            "Saving agent preset interrupted",
            move |handle, service| handle.host_agent_preset_upsert(service, request),
        )
        .await
    }

    /// Removes a saved session preset from the host.
    pub async fn host_agent_preset_remove(host_key: String, id: String) -> String {
        call_host_agents(
            &host_key,
            Duration::from_secs(8),
            "Removing agent preset timed out",
            "Removing agent preset interrupted",
            move |handle, service| handle.host_agent_preset_remove(service, id),
        )
        .await
    }

    /// Creates or updates a terminal Agent on the host.
    pub async fn host_terminal_agent_upsert(host_key: String, agent_json: String) -> String {
        let agent: WireTerminalAgentConfig = match serde_json::from_str(&agent_json) {
            Ok(agent) => agent,
            Err(_) => return err_json("Invalid terminal agent payload"),
        };
        let request = WireHostTerminalAgentUpsertRequest {
            schema: morino_wire::WIRE_SCHEMA_VERSION,
            service: empty_service(),
            agent,
        };
        call_host_agents(
            &host_key,
            Duration::from_secs(8),
            "Saving terminal agent timed out",
            "Saving terminal agent interrupted",
            move |handle, service| handle.host_terminal_agent_upsert(service, request),
        )
        .await
    }

    /// Removes a custom terminal Agent from the host.
    pub async fn host_terminal_agent_remove(host_key: String, id: String) -> String {
        call_host_agents(
            &host_key,
            Duration::from_secs(8),
            "Removing terminal agent timed out",
            "Removing terminal agent interrupted",
            move |handle, service| handle.host_terminal_agent_remove(service, id),
        )
        .await
    }

    /// Reorders the host's terminal Agents according to the given id list.
    pub async fn host_terminal_agent_reorder(host_key: String, ids_json: String) -> String {
        let ids: Vec<String> = match serde_json::from_str(&ids_json) {
            Ok(ids) => ids,
            Err(_) => return err_json("Invalid terminal agent order"),
        };
        let request = WireHostTerminalAgentReorderRequest {
            schema: morino_wire::WIRE_SCHEMA_VERSION,
            service: empty_service(),
            ids,
        };
        call_host_agents(
            &host_key,
            Duration::from_secs(8),
            "Reordering terminal agents timed out",
            "Reordering terminal agents interrupted",
            move |handle, service| handle.host_terminal_agent_reorder(service, request),
        )
        .await
    }

    /// Probes a terminal Agent executable on the host.
    pub async fn host_terminal_agent_probe(host_key: String, id: String) -> String {
        call_host_agents(
            &host_key,
            Duration::from_secs(12),
            "Probing terminal agent timed out",
            "Probing terminal agent interrupted",
            move |handle, service| handle.host_terminal_agent_probe(service, id),
        )
        .await
    }

    /// Loads saved remote daemon profiles and local color from the catalog.
    pub async fn load_profiles() -> String {
        let Some(connection) = active_connection() else {
            return err_json("Daemon connection not active");
        };
        let receiver = match connection.load_daemon_profiles() {
            Ok(rx) => rx,
            Err(error) => return err_json(&error),
        };
        connection.wake_worker();
        nsh_core::element::blocking(
            move || match receiver.recv_timeout(Duration::from_secs(3)) {
                Ok(Ok(catalog)) => serialize_profile_catalog(&catalog),
                Ok(Err(error)) => err_json(&error),
                Err(_) => err_json("Loading profiles timed out"),
            },
        )
        .await
        .unwrap_or_else(|_| err_json("Loading profiles interrupted"))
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

    /// Updates a saved remote daemon profile label/address asynchronously.
    pub async fn edit_profile(
        revision: u64,
        profile_id: String,
        label: String,
        address: String,
    ) -> String {
        let Some(connection) = active_connection() else {
            return err_json("Daemon connection not active");
        };
        let Ok(id) = ProfileId::parse(profile_id) else {
            return err_json("Invalid profile id");
        };
        let load_rx = match connection.load_daemon_profiles() {
            Ok(rx) => rx,
            Err(err) => return err_json(&err),
        };
        connection.wake_worker();
        let draft_result = nsh_core::element::blocking(move || {
            let catalog = load_rx
                .recv_timeout(Duration::from_secs(3))
                .map_err(|_| "Loading profiles timed out".to_owned())??;
            let record = catalog
                .get(&id)
                .ok_or_else(|| "Profile not found".to_owned())?;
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
            }
            .map_err(|err| err.to_string())?;
            Ok::<(ProfileId, ProfileDraft), String>((id, draft))
        })
        .await;
        let (id, draft) = match draft_result {
            Ok(Ok(pair)) => pair,
            Ok(Err(err)) => return err_json(&err),
            Err(_) => return err_json("Profile update interrupted"),
        };
        let save_rx =
            match connection.edit_daemon_profiles(revision, ProfileChange::Update(id, draft)) {
                Ok(rx) => rx,
                Err(err) => return err_json(&err),
            };
        connection.wake_worker();
        nsh_core::element::blocking(move || match save_rx.recv_timeout(Duration::from_secs(4)) {
            Ok(Ok(updated)) => serialize_profile_catalog(&updated),
            Ok(Err(err)) => err_json(&err),
            Err(_) => err_json("Saving profile timed out"),
        })
        .await
        .unwrap_or_else(|_| err_json("Saving profile interrupted"))
    }

    /// Saves the client-local accent color for the primary local host.
    pub async fn edit_local_color(color: String) -> String {
        let parsed = if color.trim().is_empty() {
            None
        } else {
            match HostColor::parse(&color) {
                Ok(c) => Some(c),
                Err(err) => return err_json(&err.to_string()),
            }
        };
        let Some(connection) = active_connection() else {
            return err_json("Daemon connection not active");
        };
        let load_rx = match connection.load_daemon_profiles() {
            Ok(rx) => rx,
            Err(err) => return err_json(&err),
        };
        connection.wake_worker();
        let revision = match nsh_core::element::blocking(move || {
            load_rx
                .recv_timeout(Duration::from_secs(3))
                .map_err(|_| "Loading profiles timed out".to_owned())?
                .map(|catalog| catalog.revision)
        })
        .await
        {
            Ok(Ok(rev)) => rev,
            Ok(Err(err)) => return err_json(&err),
            Err(_) => return err_json("Saving local color interrupted"),
        };
        let save_rx =
            match connection.edit_daemon_profiles(revision, ProfileChange::SetLocalColor(parsed)) {
                Ok(rx) => rx,
                Err(err) => return err_json(&err),
            };
        connection.wake_worker();
        nsh_core::element::blocking(move || match save_rx.recv_timeout(Duration::from_secs(4)) {
            Ok(Ok(updated)) => serialize_profile_catalog(&updated),
            Ok(Err(err)) => err_json(&err),
            Err(_) => err_json("Saving local color timed out"),
        })
        .await
        .unwrap_or_else(|_| err_json("Saving local color interrupted"))
    }

    /// Saves a remote profile's display label and client-local identification color
    /// without touching its endpoint or address override.
    pub async fn edit_host_appearance(profile_id: String, label: String, color: String) -> String {
        let Ok(id) = ProfileId::parse(profile_id) else {
            return err_json("Invalid profile id");
        };
        let parsed_color = if color.trim().is_empty() {
            Some(None)
        } else {
            match HostColor::parse(&color) {
                Ok(c) => Some(Some(c)),
                Err(err) => return err_json(&err.to_string()),
            }
        };
        let next_label = (!label.trim().is_empty()).then(|| label.trim().to_owned());
        let Some(connection) = active_connection() else {
            return err_json("Daemon connection not active");
        };
        let load_rx = match connection.load_daemon_profiles() {
            Ok(rx) => rx,
            Err(err) => return err_json(&err),
        };
        connection.wake_worker();
        let revision = match nsh_core::element::blocking(move || {
            load_rx
                .recv_timeout(Duration::from_secs(3))
                .map_err(|_| "Loading profiles timed out".to_owned())?
                .map(|catalog| catalog.revision)
        })
        .await
        {
            Ok(Ok(rev)) => rev,
            Ok(Err(err)) => return err_json(&err),
            Err(_) => return err_json("Saving host appearance interrupted"),
        };
        let save_rx = match connection.edit_daemon_profiles(
            revision,
            ProfileChange::UpdateAppearance {
                id,
                label: next_label,
                color: parsed_color,
            },
        ) {
            Ok(rx) => rx,
            Err(err) => return err_json(&err),
        };
        connection.wake_worker();
        nsh_core::element::blocking(move || match save_rx.recv_timeout(Duration::from_secs(4)) {
            Ok(Ok(updated)) => serialize_profile_catalog(&updated),
            Ok(Err(err)) => err_json(&err),
            Err(_) => err_json("Saving host appearance timed out"),
        })
        .await
        .unwrap_or_else(|_| err_json("Saving host appearance interrupted"))
    }

    /// Removes a saved remote daemon profile asynchronously.
    pub async fn delete_profile(revision: u64, profile_id: String) -> String {
        let Some(connection) = active_connection() else {
            return err_json("Daemon connection not active");
        };
        let Ok(id) = ProfileId::parse(profile_id) else {
            return err_json("Invalid profile id");
        };
        let receiver = match connection.edit_daemon_profiles(revision, ProfileChange::Remove(id)) {
            Ok(rx) => rx,
            Err(err) => return err_json(&err),
        };
        connection.wake_worker();
        nsh_core::element::blocking(
            move || match receiver.recv_timeout(Duration::from_secs(4)) {
                Ok(Ok(updated)) => serialize_profile_catalog(&updated),
                Ok(Err(err)) => err_json(&err),
                Err(_) => err_json("Removing profile timed out"),
            },
        )
        .await
        .unwrap_or_else(|_| err_json("Removing profile interrupted"))
    }

    /// Renames a host through `WorkspaceHandle::change_host`.
    pub async fn rename_host(host_key: String, name: String) -> String {
        send_host_change(&host_key, HostChange::Name(name.trim().to_owned())).await
    }

    /// Renames a project scoped to one host through `WorkspaceHandle::change_host`.
    pub async fn rename_host_project(host_key: String, project_id: String, name: String) -> String {
        let Some(project) = project_path_from_id(&project_id) else {
            return err_json("Invalid project id");
        };
        send_host_change(
            &host_key,
            HostChange::ProjectName {
                project,
                name: name.trim().to_owned(),
            },
        )
        .await
    }

    /// Archives or restores a project scoped to one host through `WorkspaceHandle::change_host`.
    pub async fn archive_host_project(
        host_key: String,
        project_id: String,
        archived: bool,
    ) -> String {
        let Some(project) = project_path_from_id(&project_id) else {
            return err_json("Invalid project id");
        };
        send_host_change(&host_key, HostChange::ProjectArchived { project, archived }).await
    }

    /// Returns the default client device name used when pairing with a remote host.
    pub fn default_device_name() -> String {
        default_device_name()
    }

    /// Resets transient client-side pairing wizard state and stops discovery.
    pub fn client_pairing_reset() -> bool {
        CLIENT_PAIRING.with(|slot| slot.borrow_mut().reset());
        true
    }

    /// Stops continuous nearby discovery without clearing pairing completion state.
    pub fn client_pairing_stop_discovery() -> bool {
        CLIENT_PAIRING.with(|slot| slot.borrow_mut().stop_discovery());
        true
    }

    /// Starts (or keeps alive) continuous mDNS/Bonjour + UDP `:47878` LAN discovery.
    pub fn client_pairing_discover() -> String {
        CLIENT_PAIRING.with(|slot| {
            let mut bridge = slot.borrow_mut();
            bridge.start_discovery();
            bridge.to_json()
        })
    }

    /// Submits a 6-digit pairing code for a discovered nearby host.
    pub fn client_pairing_submit_code(pin: String, code: String, device_name: String) -> String {
        let digits: String = code.chars().filter(char::is_ascii_digit).collect();
        if digits.len() != 6 {
            return err_json("Enter a 6-digit pairing code");
        }
        CLIENT_PAIRING.with(|slot| {
            let mut bridge = slot.borrow_mut();
            if bridge.waiting_host.is_some() {
                return err_json("Already waiting for approval");
            }
            let hosts = bridge.hosts_snapshot();
            let selected = hosts
                .iter()
                .find(|h| h.pin == pin)
                .cloned()
                .or_else(|| (hosts.len() == 1).then(|| hosts[0].clone()));
            let Some(host) = selected else {
                return err_json("No nearby host selected");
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
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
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
                        user_override: None,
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
        let Ok(payload) = PairingPayload::decode_uri(uri.trim()) else {
            return err_json("Invalid pairing link");
        };
        let relays = payload.effective_relays();
        let (endpoints, port, user_override) = if remote_address.trim().is_empty() {
            (payload.endpoints, payload.port, None)
        } else {
            let Ok((host, port)) = parse_host_port_override(&remote_address, payload.port) else {
                return err_json("Invalid remote address");
            };
            let ov = Some(DirectEndpointOverride {
                host: host.clone(),
                port,
            });
            if port == payload.port {
                let mut merged = vec![host];
                for ep in payload.endpoints {
                    let trimmed = ep.trim();
                    if !trimmed.is_empty() && !merged.iter().any(|existing| existing == trimmed) {
                        merged.push(trimmed.to_owned());
                    }
                }
                (merged, port, ov)
            } else {
                (vec![host], port, ov)
            }
        };
        CLIENT_PAIRING.with(|slot| {
            let mut bridge = slot.borrow_mut();
            if bridge.waiting_host.is_some() {
                return err_json("Already waiting for approval");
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
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            bridge.pair_rx = Some((label, rx));
            std::thread::spawn(move || {
                let result = pair_with_host_with_relays(
                    PairInput {
                        endpoints,
                        port,
                        pin: payload.pin,
                        code: Some(payload.code),
                        token: Some(payload.token),
                        device_name: resolved_name,
                        user_override,
                    },
                    relays,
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
            host,
            port,
            device_id,
            user_override,
            ..
        } => {
            if let Some(ov) = user_override {
                return format!("tls://{}:{}", ov.host, ov.port);
            }
            if *port != 0 && !host.trim().is_empty() && host != "relay" {
                if host.contains(':') && !host.starts_with('[') {
                    return format!("tls://[{host}]:{port}");
                }
                return format!("tls://{host}:{port}");
            }
            crate::daemon::credentials::relay_address_for_device(credentials_dir, device_id)
                .unwrap_or_default()
        }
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
            serde_json::json!({
                "id": record.id.as_str(),
                "label": record.configuration.label,
                "color": record.color.as_ref().map(|c| c.as_str()),
                "endpointText": profile_endpoint_text(&record.configuration.endpoint, &credentials_dir),
                "addressLocked": profile_address_locked(record),
                "isPaired": is_paired,
            })
        })
        .collect();
    serde_json::json!({
        "ok": true,
        "revision": catalog.revision,
        "localColor": catalog.local_color.as_ref().map(|c| c.as_str()),
        "profiles": profiles,
    })
    .to_string()
}

async fn call_host_agents(
    host_key: &str,
    timeout: Duration,
    timeout_message: &'static str,
    interrupted_message: &'static str,
    invoke: impl FnOnce(
        &WorkspaceHandle,
        morino_api::ServiceId,
    ) -> Result<morino_ui_workspace::runtime::HostAgentsReply, String>,
) -> String {
    let Some(connection) = active_connection() else {
        return err_json("Daemon connection not active");
    };
    let service = match lookup_service(host_key) {
        Ok(service) => service,
        Err(err) => return err_json(&err),
    };
    let backend = service.backend.as_str().to_owned();
    let Some(handle) = connection.feature::<WorkspaceHandle>() else {
        return err_json("Workspace runtime unavailable");
    };
    let receiver = match invoke(&handle, service) {
        Ok(rx) => rx,
        Err(error) => return err_json(&error),
    };
    connection.wake_worker();
    let result = nsh_core::element::blocking(move || match receiver.recv_timeout(timeout) {
        Ok(Ok(snapshot)) => Ok(snapshot),
        Ok(Err(error)) => Err(error),
        Err(_) => Err(timeout_message.to_owned()),
    })
    .await
    .unwrap_or_else(|_| Err(interrupted_message.to_owned()));
    match result {
        Ok(snapshot) => {
            if let Ok(value) = serde_json::to_value(&snapshot)
                && let Some(core) = crate::core::client::ClientCore::current()
            {
                core.update_host_agents(&backend, value);
            }
            serde_json::json!({ "ok": true, "agents": snapshot }).to_string()
        }
        Err(error) => err_json(&error),
    }
}

async fn send_host_change(host_key: &str, change: HostChange) -> String {
    let Some(connection) = active_connection() else {
        return err_json("Daemon connection unavailable");
    };
    let Some(snapshot) = latest_snapshot() else {
        return err_json("Host snapshot unavailable");
    };
    let Some(row) = snapshot.daemons.iter().find(|d| d.key == host_key) else {
        return err_json("Host not found");
    };
    if !row.connected || !row.can_manage_host {
        return err_json("Host cannot be edited while disconnected");
    }
    let (Some(service), Some(version)) = (row.service.clone(), row.registry_version.clone()) else {
        return err_json("Host registry version unavailable");
    };
    let Some(handle) = connection.feature::<WorkspaceHandle>() else {
        return err_json("Workspace runtime unavailable");
    };
    let rx = match handle.change_host(service, version, change) {
        Ok(rx) => rx,
        Err(err) => return err_json(&err),
    };
    connection.wake_worker();
    nsh_core::element::blocking(move || match rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(())) => serde_json::json!({ "ok": true }).to_string(),
        Ok(Err(err)) => err_json(&err),
        Err(_) => err_json("Host update timed out"),
    })
    .await
    .unwrap_or_else(|_| err_json("Host update interrupted"))
}
