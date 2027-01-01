//! Multi-host management, profile CRUD, multi-transport configuration, host
//! upgrade, and pairing bridge exported as `MorinoHosts`.
//!
//! Every RPC and disk-I/O method is `pub async fn`: the main thread only reads
//! memory snapshots and enqueues work (calling `connection.wake_worker()`), and
//! waits exclusively inside `nsh_core::element::blocking(...)`.

use std::time::Duration;

use morino_ui_workspace::snapshot::{ATTACHED_DAEMON_ROW, HostChange, LOCAL_DAEMON_ROW};
use morino_wire::pairing::PairingPayload;
use nsh_core::prelude::*;

use self::pairing::CLIENT_PAIRING;
use super::runtime::{
    HostSummary, active_connection, host_summary, latest_snapshot, project_path_from_id,
    with_latest_snapshot,
};
use crate::{
    daemon::{DirectEndpointOverride, ProfileId},
    ipc::{
        PairInput, default_device_name, pair_with_host, pair_with_host_with_relays,
        parse_host_port_override,
    },
    runtime::WorkspaceHandle,
};

mod agents;
mod pairing;
mod profiles;
#[cfg(test)]
mod tests;
mod transports;
mod updates;

/// Monotonic revision bumped whenever any daemon's host-agent snapshot updates.
#[derive(Clone, Debug, Default, PartialEq, Eq, JsObject)]
pub struct HostAgentsSyncState {
    /// Revision counter incremented after each `HostAgentsCache` update.
    pub revision: u64,
}

/// Notifies TSX subscribers (for example an open Host Manager) that at least
/// one daemon's cached host-agent snapshot changed.
pub(crate) fn notify_host_agents_revision() {
    untracked(|| {
        let sig = global::<HostAgentsSyncState>();
        let next = sig.with_untracked(|s| HostAgentsSyncState {
            revision: s.revision.wrapping_add(1),
        });
        let _ = sig.try_set(next);
    });
}

/// Multi-host management and pairing bridge delegating all transport/crypto to Rust.
#[module]
pub struct MorinoHosts;

pub(self) fn err_json(message: &str) -> String {
    serde_json::json!({ "ok": false, "error": message }).to_string()
}

pub(self) fn lookup_service(host_key: &str) -> Result<morino_api::ServiceId, String> {
    let snapshot = latest_snapshot().ok_or_else(|| "Host snapshot unavailable".to_owned())?;
    snapshot
        .daemons
        .iter()
        .find(|daemon| daemon.key == host_key)
        .and_then(|daemon| daemon.service.clone())
        .ok_or_else(|| "Host service unavailable".to_owned())
}

pub(self) fn empty_service() -> morino_wire::ids::WireServiceId {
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
                    .map(|daemon| (daemon.primary, daemon.id.clone(), daemon.connected))
            })
        });
        if let Some((primary, profile_id, connected)) = target {
            if connected {
                return connection.revalidate_now();
            }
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
        transports::transports_get(host_key).await
    }

    /// Updates host direct listener enablement or advertised hosts (`host.transport_direct_set`).
    pub async fn transport_direct_set(host_key: String, payload_json: String) -> String {
        transports::transport_direct_set(host_key, payload_json).await
    }

    /// Upserts one relay/overlay transport entry on a host (`host.transport_upsert`).
    pub async fn transport_upsert(host_key: String, payload_json: String) -> String {
        transports::transport_upsert(host_key, payload_json).await
    }

    /// Updates one existing host transport entry (`host.transport_update`).
    pub async fn transport_update(host_key: String, payload_json: String) -> String {
        transports::transport_update(host_key, payload_json).await
    }

    /// Removes a non-env-managed host transport entry (`host.transport_remove`).
    pub async fn transport_remove(host_key: String, endpoint_id: String) -> String {
        transports::transport_remove(host_key, endpoint_id).await
    }

    /// Reads the host upgrade status (`host.update_status`).
    pub async fn host_update_status(host_key: String) -> String {
        updates::host_update_status(host_key).await
    }

    /// Triggers a signed release manifest check on the host (`host.update_check`).
    pub async fn host_update_check(host_key: String) -> String {
        updates::host_update_check(host_key).await
    }

    /// Switches the target daemon's release channel (`host.update_set_channel`).
    pub async fn host_update_set_channel(host_key: String, channel: String) -> String {
        updates::host_update_set_channel(host_key, channel).await
    }

    /// Starts a supervised in-place host upgrade (`host.update_apply`).
    pub async fn host_update_apply(host_key: String, target_version: String) -> String {
        updates::host_update_apply(host_key, target_version).await
    }

    /// Subscribes to monotonic host-agent cache revisions pushed by connected daemons.
    pub fn subscribe_host_agents(_cx: &mut ModuleCx) -> Signal<HostAgentsSyncState> {
        global::<HostAgentsSyncState>()
    }

    /// Reads the connection-synced host-agent snapshot from the in-process cache.
    pub fn host_agents_cached(host_key: String) -> String {
        agents::host_agents_cached(host_key)
    }

    /// Reads the host's session Agent, preset, and terminal Agent snapshot.
    pub async fn host_agents_get(host_key: String) -> String {
        agents::host_agents_get(host_key).await
    }

    /// Creates or updates a session Agent on the host.
    pub async fn host_session_agent_upsert(host_key: String, agent_json: String) -> String {
        agents::host_session_agent_upsert(host_key, agent_json).await
    }

    /// Removes a custom session Agent from the host.
    pub async fn host_session_agent_remove(host_key: String, id: String) -> String {
        agents::host_session_agent_remove(host_key, id).await
    }

    /// Probes a session Agent executable on the host.
    pub async fn host_session_agent_probe(host_key: String, id: String) -> String {
        agents::host_session_agent_probe(host_key, id).await
    }

    /// Creates or updates an optional session preset on the host.
    pub async fn host_agent_preset_upsert(host_key: String, preset_json: String) -> String {
        agents::host_agent_preset_upsert(host_key, preset_json).await
    }

    /// Removes a saved session preset from the host.
    pub async fn host_agent_preset_remove(host_key: String, id: String) -> String {
        agents::host_agent_preset_remove(host_key, id).await
    }

    /// Updates the host's automatic session naming configuration.
    pub async fn host_naming_update(host_key: String, naming_json: String) -> String {
        agents::host_naming_update(host_key, naming_json).await
    }

    /// Creates or updates a terminal Agent on the host.
    pub async fn host_terminal_agent_upsert(host_key: String, agent_json: String) -> String {
        agents::host_terminal_agent_upsert(host_key, agent_json).await
    }

    /// Removes a custom terminal Agent from the host.
    pub async fn host_terminal_agent_remove(host_key: String, id: String) -> String {
        agents::host_terminal_agent_remove(host_key, id).await
    }

    /// Reorders the host's terminal Agents according to the given id list.
    pub async fn host_terminal_agent_reorder(host_key: String, ids_json: String) -> String {
        agents::host_terminal_agent_reorder(host_key, ids_json).await
    }

    /// Probes a terminal Agent executable on the host.
    pub async fn host_terminal_agent_probe(host_key: String, id: String) -> String {
        agents::host_terminal_agent_probe(host_key, id).await
    }

    /// Loads saved remote daemon profiles and local color from the catalog.
    pub async fn load_profiles() -> String {
        profiles::load_profiles().await
    }

    /// Connects a saved remote daemon profile (or reconnects local/primary host).
    pub fn connect_host(host_key_or_profile_id: String) -> bool {
        profiles::connect_host(host_key_or_profile_id)
    }

    /// Disconnects a saved remote daemon profile.
    pub fn disconnect_host(profile_id: String) -> bool {
        profiles::disconnect_host(profile_id)
    }

    /// Updates a saved remote daemon profile label/address asynchronously.
    pub async fn edit_profile(
        revision: u64,
        profile_id: String,
        label: String,
        address: String,
    ) -> String {
        profiles::edit_profile(revision, profile_id, label, address).await
    }

    /// Saves the client-local accent color for the primary local host.
    pub async fn edit_local_color(color: String) -> String {
        profiles::edit_local_color(color).await
    }

    /// Saves a remote profile's display label and client-local identification color
    /// without touching its endpoint or address override.
    pub async fn edit_host_appearance(profile_id: String, label: String, color: String) -> String {
        profiles::edit_host_appearance(profile_id, label, color).await
    }

    /// Removes a saved remote daemon profile asynchronously.
    pub async fn delete_profile(revision: u64, profile_id: String) -> String {
        profiles::delete_profile(revision, profile_id).await
    }

    /// Renames a host through `WorkspaceHandle::change_host`.
    pub async fn rename_host(host_key: String, name: String) -> String {
        profiles::send_host_change(&host_key, HostChange::Name(name.trim().to_owned())).await
    }

    /// Renames a project scoped to one host through `WorkspaceHandle::change_host`.
    pub async fn rename_host_project(host_key: String, project_id: String, name: String) -> String {
        let Some(project) = project_path_from_id(&project_id) else {
            return err_json("Invalid project id");
        };
        profiles::send_host_change(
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
        profiles::send_host_change(&host_key, HostChange::ProjectArchived { project, archived })
            .await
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
