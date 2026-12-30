//! Multi-transport RPC helpers for `MorinoHosts`.

use std::time::Duration;

use morino_wire::pairing::{
    WireRelayProviderConfig, WireStandbyPolicy, WireTransportDirectSet, WireTransportUpdate,
    WireTransportUpsert,
};

use super::{empty_service, err_json, lookup_service};
use crate::{bridge::runtime::active_connection, runtime::WorkspaceHandle};

pub(super) async fn transports_get(host_key: String) -> String {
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

pub(super) async fn transport_direct_set(host_key: String, payload_json: String) -> String {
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

pub(super) async fn transport_upsert(host_key: String, payload_json: String) -> String {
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

pub(super) async fn transport_update(host_key: String, payload_json: String) -> String {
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

pub(super) async fn transport_remove(host_key: String, endpoint_id: String) -> String {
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
