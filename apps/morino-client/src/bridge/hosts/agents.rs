//! Host session/terminal Agent and preset RPC helpers for `MorinoHosts`.

use std::time::Duration;

use morino_wire::host_agents::{
    WireAgentPreset, WireHostAgentPresetUpsertRequest, WireHostNamingUpdateRequest,
    WireHostSessionAgentUpsertRequest, WireHostTerminalAgentReorderRequest,
    WireHostTerminalAgentUpsertRequest, WireNamingSource, WireSessionAgentConfig,
    WireTerminalAgentConfig,
};

#[derive(serde::Deserialize)]
struct NamingUpdatePayload {
    enabled: bool,
    source: WireNamingSource,
}

use super::{empty_service, err_json, lookup_service};
use crate::{
    bridge::runtime::{active_connection, latest_snapshot},
    core::client::ClientCore,
    runtime::WorkspaceHandle,
};

pub(super) fn host_agents_cached(host_key: String) -> String {
    let backend = lookup_service(&host_key)
        .map(|service| service.backend.as_str().to_owned())
        .or_else(|_| {
            latest_snapshot()
                .and_then(|snapshot| {
                    snapshot
                        .daemons
                        .iter()
                        .find(|daemon| daemon.key == host_key)
                        .and_then(|daemon| daemon.verified_backend.as_ref())
                        .map(|backend| backend.as_str().to_owned())
                })
                .ok_or_else(|| "Host service unavailable".to_owned())
        });
    let Ok(backend) = backend else {
        return serde_json::json!({ "ok": false }).to_string();
    };
    let Some(core) = ClientCore::current() else {
        return serde_json::json!({ "ok": false }).to_string();
    };
    let cache = {
        let Ok(frame) = core.surface.frame.try_borrow() else {
            return serde_json::json!({ "ok": false }).to_string();
        };
        frame
            .state()
            .services()
            .services
            .service::<morino_ui_surface::plugin::HostAgentsCache>()
    };
    match cache.and_then(|cache| cache.get_untracked(&backend)) {
        Some(agents) => serde_json::json!({ "ok": true, "agents": agents }).to_string(),
        None => serde_json::json!({ "ok": false }).to_string(),
    }
}

pub(super) async fn host_agents_get(host_key: String) -> String {
    call_host_agents(
        &host_key,
        Duration::from_secs(5),
        "Host agents query timed out",
        "Host agents query interrupted",
        |handle, service| handle.host_agents_get(service),
    )
    .await
}

pub(super) async fn host_session_agent_upsert(host_key: String, agent_json: String) -> String {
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

pub(super) async fn host_session_agent_remove(host_key: String, id: String) -> String {
    call_host_agents(
        &host_key,
        Duration::from_secs(8),
        "Removing session agent timed out",
        "Removing session agent interrupted",
        move |handle, service| handle.host_session_agent_remove(service, id),
    )
    .await
}

pub(super) async fn host_session_agent_probe(host_key: String, id: String) -> String {
    call_host_agents(
        &host_key,
        Duration::from_secs(12),
        "Probing session agent timed out",
        "Probing session agent interrupted",
        move |handle, service| handle.host_session_agent_probe(service, id),
    )
    .await
}

pub(super) async fn host_agent_preset_upsert(host_key: String, preset_json: String) -> String {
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

pub(super) async fn host_agent_preset_remove(host_key: String, id: String) -> String {
    call_host_agents(
        &host_key,
        Duration::from_secs(8),
        "Removing agent preset timed out",
        "Removing agent preset interrupted",
        move |handle, service| handle.host_agent_preset_remove(service, id),
    )
    .await
}

pub(super) async fn host_naming_update(host_key: String, naming_json: String) -> String {
    let payload: NamingUpdatePayload = match serde_json::from_str(&naming_json) {
        Ok(payload) => payload,
        Err(_) => return err_json("Invalid session naming payload"),
    };
    let request = WireHostNamingUpdateRequest {
        schema: morino_wire::WIRE_SCHEMA_VERSION,
        service: empty_service(),
        enabled: payload.enabled,
        source: payload.source,
    };
    call_host_agents(
        &host_key,
        Duration::from_secs(8),
        "Saving session naming configuration timed out",
        "Saving session naming configuration interrupted",
        move |handle, service| handle.host_naming_update(service, request),
    )
    .await
}

pub(super) async fn host_terminal_agent_upsert(host_key: String, agent_json: String) -> String {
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

pub(super) async fn host_terminal_agent_remove(host_key: String, id: String) -> String {
    call_host_agents(
        &host_key,
        Duration::from_secs(8),
        "Removing terminal agent timed out",
        "Removing terminal agent interrupted",
        move |handle, service| handle.host_terminal_agent_remove(service, id),
    )
    .await
}

pub(super) async fn host_terminal_agent_reorder(host_key: String, ids_json: String) -> String {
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

pub(super) async fn host_terminal_agent_probe(host_key: String, id: String) -> String {
    call_host_agents(
        &host_key,
        Duration::from_secs(12),
        "Probing terminal agent timed out",
        "Probing terminal agent interrupted",
        move |handle, service| handle.host_terminal_agent_probe(service, id),
    )
    .await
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
                && let Some(core) = ClientCore::current()
            {
                core.update_host_agents(&backend, value);
            }
            serde_json::json!({ "ok": true, "agents": snapshot }).to_string()
        }
        Err(error) => err_json(&error),
    }
}
