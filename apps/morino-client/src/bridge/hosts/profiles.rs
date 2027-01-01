//! Saved profile CRUD, appearance, and host mutation helpers for `MorinoHosts`.

use std::time::Duration;

use morino_ui_workspace::snapshot::{ATTACHED_DAEMON_ROW, HostChange, LOCAL_DAEMON_ROW};

use super::err_json;
use crate::{
    bridge::runtime::{active_connection, latest_snapshot, with_latest_snapshot},
    daemon::{HostColor, ProfileCatalog, ProfileDraft, ProfileEndpoint, ProfileId, ProfileRecord},
    runtime::{ProfileChange, WorkspaceHandle},
};

pub(super) async fn load_profiles() -> String {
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

pub(super) fn connect_host(host_key_or_profile_id: String) -> bool {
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

pub(super) fn disconnect_host(profile_id: String) -> bool {
    let Some(connection) = active_connection() else {
        return false;
    };
    let Ok(id) = ProfileId::parse(profile_id) else {
        return false;
    };
    connection.disconnect_daemon(id).is_ok()
}

pub(super) async fn edit_profile(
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
    let save_rx = match connection.edit_daemon_profiles(revision, ProfileChange::Update(id, draft))
    {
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

pub(super) async fn edit_local_color(color: String) -> String {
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

pub(super) async fn edit_host_appearance(
    profile_id: String,
    label: String,
    color: String,
) -> String {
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

pub(super) async fn delete_profile(revision: u64, profile_id: String) -> String {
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

pub(super) async fn send_host_change(host_key: &str, change: HostChange) -> String {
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
