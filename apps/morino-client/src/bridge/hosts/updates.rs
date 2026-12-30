//! Host upgrade status, check, channel-switch, and apply helpers for `MorinoHosts`.

use std::time::Duration;

use morino_wire::{
    catalog::WireUpdateChannel,
    host_update::{WireHostUpdateApplyRequest, WireHostUpdateSetChannelRequest},
};

use super::{empty_service, err_json, lookup_service};
use crate::{bridge::runtime::active_connection, runtime::WorkspaceHandle};

pub(super) async fn host_update_status(host_key: String) -> String {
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

pub(super) async fn host_update_check(host_key: String) -> String {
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

pub(super) async fn host_update_set_channel(host_key: String, channel: String) -> String {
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

pub(super) async fn host_update_apply(host_key: String, target_version: String) -> String {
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
