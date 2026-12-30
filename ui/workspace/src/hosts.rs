//! Pure multi-daemon host menu and offline-host projections.

use morino_api::BackendId;

use crate::snapshot::{
    ATTACHED_DAEMON_ROW, DaemonEndpointSummary, DaemonRow, LOCAL_DAEMON_ROW, MemberFeedState,
    Snapshot, Status,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HostConnectionPhase {
    Connected,
    Syncing,
    Connecting,
    Reconnecting,
    Disconnected,
    Unsupported,
}

pub fn host_connection_phase(
    row: &DaemonRow,
    observation_unavailable: bool,
) -> HostConnectionPhase {
    if row.connected {
        if observation_unavailable {
            HostConnectionPhase::Syncing
        } else {
            HostConnectionPhase::Connected
        }
    } else if !row.connect_supported
        && row.key != LOCAL_DAEMON_ROW
        && row.key != ATTACHED_DAEMON_ROW
        && row.verified_backend.is_none()
    {
        HostConnectionPhase::Unsupported
    } else if row.reconnect.active
        || (row.connecting && (row.verified_backend.is_some() || row.service.is_some()))
    {
        HostConnectionPhase::Reconnecting
    } else if row.connecting {
        HostConnectionPhase::Connecting
    } else {
        HostConnectionPhase::Disconnected
    }
}

pub fn selected_link_phase(model: &Snapshot) -> HostConnectionPhase {
    if let Some(key) = model.selected.as_ref()
        && let Some(row) = model.daemons.iter().find(|row| {
            row.service
                .as_ref()
                .is_some_and(|service| service.backend == key.backend)
                || row.verified_backend.as_ref() == Some(&key.backend)
        })
    {
        if row.connected {
            return if model.status == Status::ObservationUnavailable
                || (model.status == Status::OpeningWorkspace && model.service.is_none())
            {
                HostConnectionPhase::Syncing
            } else {
                HostConnectionPhase::Connected
            };
        }
        let phase = host_connection_phase(row, false);
        if phase == HostConnectionPhase::Disconnected && row.primary && model.reconnect.active {
            return HostConnectionPhase::Reconnecting;
        }
        return phase;
    }
    if model.connected {
        if model.status == Status::ObservationUnavailable {
            HostConnectionPhase::Syncing
        } else {
            HostConnectionPhase::Connected
        }
    } else if model.reconnect.active {
        HostConnectionPhase::Reconnecting
    } else if matches!(model.status, Status::Connecting | Status::OpeningWorkspace)
        && model.error.is_none()
    {
        HostConnectionPhase::Connecting
    } else if model.selected.is_none() && !model.daemons.is_empty() {
        if model.daemons.iter().any(|row| row.connected) {
            HostConnectionPhase::Connected
        } else if model.daemons.iter().any(|row| {
            row.reconnect.active
                || (row.connecting && (row.verified_backend.is_some() || row.service.is_some()))
        }) {
            HostConnectionPhase::Reconnecting
        } else if model.daemons.iter().any(|row| row.connecting) {
            HostConnectionPhase::Connecting
        } else {
            HostConnectionPhase::Disconnected
        }
    } else {
        HostConnectionPhase::Disconnected
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostMenuEntry {
    pub idx: usize,
    pub key: String,
    pub name: String,
    pub local: bool,
    pub online: bool,
    pub connecting: bool,
    pub verified: bool,
    pub observation_unavailable: bool,
    pub activity_stale: bool,
    pub phase: HostConnectionPhase,
    pub action: Option<HostMenuAction>,
    pub workspaces: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HostMenuAction {
    Connect,
    Retry,
}

pub fn profile_action(row: &DaemonRow) -> Option<HostMenuAction> {
    row.id.as_ref()?;
    if row.key == LOCAL_DAEMON_ROW
        || (row.primary && !row.connected)
        || row.connected
        || row.connecting
        || !row.connect_supported
    {
        return None;
    }
    if row.reconnect.active
        || row.reconnect.exhausted
        || (row.error.is_some() && row.verified_backend.is_some())
    {
        Some(HostMenuAction::Retry)
    } else {
        Some(HostMenuAction::Connect)
    }
}

pub fn host_menu_entries(model: &Snapshot, fallback_name: &str) -> Vec<HostMenuEntry> {
    if model.daemons.is_empty() {
        return vec![HostMenuEntry {
            idx: 0,
            key: LOCAL_DAEMON_ROW.into(),
            name: model
                .server_hostname
                .clone()
                .unwrap_or_else(|| fallback_name.to_owned()),
            local: true,
            online: model.connected,
            connecting: false,
            verified: false,
            observation_unavailable: false,
            activity_stale: false,
            phase: if model.connected {
                HostConnectionPhase::Connected
            } else if model.reconnect.active {
                HostConnectionPhase::Reconnecting
            } else if matches!(model.status, Status::Connecting | Status::OpeningWorkspace)
                && model.error.is_none()
            {
                HostConnectionPhase::Connecting
            } else {
                HostConnectionPhase::Disconnected
            },
            action: None,
            workspaces: model.workspaces.len(),
        }];
    }
    let secondary_active = model.registry_service.is_some()
        && model
            .daemons
            .iter()
            .any(|d| !d.primary && d.service == model.registry_service);
    model
        .daemons
        .iter()
        .enumerate()
        .map(|(idx, row)| {
            let local = row.key == LOCAL_DAEMON_ROW;
            let primary_is_active = row.primary
                && row.connected
                && row.service.is_some()
                && (model.registry_service == row.service
                    || (model.registry_service.is_none()
                        && model
                            .selected
                            .as_ref()
                            .zip(row.service.as_ref())
                            .is_some_and(|(sel, svc)| sel.backend == svc.backend)));
            let workspaces = if primary_is_active && row.workspaces.is_empty() && !secondary_active
            {
                model.workspaces.len()
            } else {
                row.workspaces.len()
            };
            let observation_unavailable = row.connected
                && model.status == Status::ObservationUnavailable
                && model.selected.as_ref().is_some_and(|key| {
                    row.service
                        .as_ref()
                        .is_some_and(|service| service.backend == key.backend)
                });
            HostMenuEntry {
                idx,
                key: row.key.clone(),
                name: row
                    .hostname
                    .clone()
                    .or_else(|| {
                        (primary_is_active && !secondary_active)
                            .then(|| model.server_hostname.clone())
                            .flatten()
                    })
                    .unwrap_or_else(|| row.label.clone()),
                local,
                online: row.connected,
                connecting: row.connecting,
                verified: row.verified_backend.is_some(),
                observation_unavailable,
                activity_stale: row.connected
                    && !observation_unavailable
                    && row.member_feed == MemberFeedState::Stale,
                phase: host_connection_phase(row, observation_unavailable),
                action: profile_action(row),
                workspaces,
            }
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OfflineEndpoint {
    Local,
    Remote { host: String, port: u16 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OfflineHost {
    pub key: String,
    pub label: String,
    pub connecting: bool,
    pub endpoint: OfflineEndpoint,
    pub backend: Option<BackendId>,
}

pub fn offline_hosts(model: &Snapshot) -> Vec<OfflineHost> {
    model
        .daemons
        .iter()
        .filter(|row| !row.connected)
        .map(|row| {
            let endpoint = match &row.endpoint {
                DaemonEndpointSummary::Unix { .. } => OfflineEndpoint::Local,
                DaemonEndpointSummary::Remote { host, port }
                | DaemonEndpointSummary::PairedTls { host, port, .. } => OfflineEndpoint::Remote {
                    host: host.clone(),
                    port: *port,
                },
            };
            let label = if row.label.is_empty() {
                row.hostname.clone().unwrap_or_else(|| row.key.clone())
            } else {
                row.label.clone()
            };
            let backend = row
                .service
                .as_ref()
                .map(|service| service.backend.clone())
                .or_else(|| row.verified_backend.clone());
            OfflineHost {
                key: row.key.clone(),
                label,
                connecting: row.connecting,
                endpoint,
                backend,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use morino_api::{ServiceId, WorkspaceKey};
    use morino_domain::workspace::{ProjectId, WorkspaceId};
    use morino_ui_core::runtime::profile::ProfileId;

    use super::*;
    use crate::snapshot::{ReconnectSnapshot, WorkspaceRow};

    fn daemon_row(key: &str, primary: bool, connected: bool) -> DaemonRow {
        DaemonRow {
            id: Some(ProfileId::parse(if primary { "primary" } else { key }).unwrap()),
            key: key.into(),
            label: format!("Label-{key}"),
            primary,
            endpoint: if primary {
                DaemonEndpointSummary::Unix {
                    socket: "/tmp/local.sock".into(),
                }
            } else {
                DaemonEndpointSummary::Remote {
                    host: format!("{key}.host"),
                    port: 9443,
                }
            },
            service: None,
            hostname: None,
            verified_backend: None,
            connecting: false,
            connected,
            connect_supported: true,
            can_manage_host: primary,
            can_manage_pairing: primary,
            member_feed: MemberFeedState::Unknown,
            link_health: None,
            reconnect: ReconnectSnapshot::default(),
            error: None,
            color: None,
            app_version: None,
            install_mode: None,
            can_upgrade: false,
            update_channel: None,
            upstream_auth_endpoint_id: None,
            upstream_auth_label: None,
            upstream_auth_url: None,
            registry_version: None,
            projects: Vec::new(),
            workspaces: Vec::new(),
        }
    }

    #[test]
    fn host_menu_entries_falls_back_to_primary_entry_when_daemons_empty() {
        let mut model = Snapshot::connecting(1);
        model.connected = true;
        let entries = host_menu_entries(&model, "Fallback");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].key, LOCAL_DAEMON_ROW);
        assert_eq!(entries[0].name, "Fallback");
        assert!(entries[0].local);
        assert!(entries[0].online);
        assert_eq!(entries[0].action, None);

        model.server_hostname = Some("mac.local".into());
        assert_eq!(host_menu_entries(&model, "Fallback")[0].name, "mac.local");
    }

    #[test]
    fn host_menu_entries_and_offline_hosts_reflect_actions_status_and_staleness() {
        let backend_connect = BackendId::parse("b-connect").unwrap();
        let backend_disc = BackendId::parse("b-disc").unwrap();
        let service_disc = ServiceId {
            backend: backend_disc.clone(),
            epoch: 2,
        };
        let mut model = Snapshot::connecting(3);
        model.status = Status::ObservationUnavailable;
        model.selected = Some(WorkspaceKey {
            backend: backend_disc.clone(),
            workspace: WorkspaceId::parse("w-1").unwrap(),
        });
        model.workspaces.push(WorkspaceRow {
            key: model.selected.clone().unwrap(),
            title: "W".into(),
            project: "P".into(),
            project_id: ProjectId::from_persisted_path(Path::new("/tmp/p")).unwrap(),
            checkout: None,
            naming: None,
        });

        let mut local = daemon_row(LOCAL_DAEMON_ROW, true, true);
        local.service = Some(service_disc);
        local.hostname = Some("local.mac".into());
        local.member_feed = MemberFeedState::Stale;

        let remote_connect = daemon_row("remote-a", false, false);
        let mut remote_retry = daemon_row("remote-b", false, false);
        remote_retry.label = String::new();
        remote_retry.hostname = Some("retry.local".into());
        remote_retry.verified_backend = Some(backend_connect.clone());
        remote_retry.error = Some("lost".into());

        let mut remote_live = daemon_row("remote-live", false, true);
        remote_live.verified_backend = Some(backend_disc);

        model.daemons = vec![local, remote_connect, remote_retry, remote_live];

        let entries = host_menu_entries(&model, "Fallback");
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].action, None);
        assert!(entries[0].observation_unavailable);
        assert!(!entries[0].activity_stale);
        assert_eq!(entries[0].phase, HostConnectionPhase::Syncing);
        assert_eq!(entries[0].workspaces, 1);
        assert_eq!(entries[1].action, Some(HostMenuAction::Connect));
        assert_eq!(entries[1].phase, HostConnectionPhase::Disconnected);
        assert_eq!(entries[2].action, Some(HostMenuAction::Retry));
        assert_eq!(entries[2].phase, HostConnectionPhase::Disconnected);
        assert_eq!(entries[3].action, None);
        assert_eq!(entries[3].phase, HostConnectionPhase::Connected);

        let offline = offline_hosts(&model);
        assert_eq!(offline.len(), 2);
        assert_eq!(offline[0].key, "remote-a");
        assert_eq!(
            offline[0].endpoint,
            OfflineEndpoint::Remote {
                host: "remote-a.host".into(),
                port: 9443
            }
        );
        assert_eq!(offline[1].label, "retry.local");
        assert_eq!(offline[1].backend, Some(backend_connect));
    }

    #[test]
    fn host_connection_phase_and_selected_link_phase_cover_all_states() {
        let backend_remote = BackendId::parse("b-remote").unwrap();
        let mut model = Snapshot::connecting(2);
        model.connected = false;
        assert_eq!(selected_link_phase(&model), HostConnectionPhase::Connecting);

        model.reconnect.active = true;
        assert_eq!(
            selected_link_phase(&model),
            HostConnectionPhase::Reconnecting
        );

        let mut disconnected_stale = daemon_row("disc", false, false);
        disconnected_stale.member_feed = MemberFeedState::Stale;
        let mut connected_stale = daemon_row("live-stale", false, true);
        connected_stale.member_feed = MemberFeedState::Stale;
        let mut connecting = daemon_row("dial", false, false);
        connecting.connecting = true;
        let mut reconnecting = daemon_row("redial", false, false);
        reconnecting.connecting = true;
        reconnecting.verified_backend = Some(backend_remote.clone());
        let mut unsupported = daemon_row("unsup", false, false);
        unsupported.connect_supported = false;

        model.daemons = vec![
            disconnected_stale,
            connected_stale,
            connecting,
            reconnecting,
            unsupported,
        ];
        let entries = host_menu_entries(&model, "Fallback");
        assert_eq!(entries[0].phase, HostConnectionPhase::Disconnected);
        assert!(!entries[0].activity_stale);
        assert_eq!(entries[1].phase, HostConnectionPhase::Connected);
        assert!(entries[1].activity_stale);
        assert_eq!(entries[2].phase, HostConnectionPhase::Connecting);
        assert_eq!(entries[3].phase, HostConnectionPhase::Reconnecting);
        assert_eq!(entries[4].phase, HostConnectionPhase::Unsupported);

        model.reconnect.active = false;
        model.selected = Some(WorkspaceKey {
            backend: backend_remote,
            workspace: WorkspaceId::parse("w-r").unwrap(),
        });
        assert_eq!(
            selected_link_phase(&model),
            HostConnectionPhase::Reconnecting
        );
    }

    #[test]
    fn promoted_secondary_does_not_leak_workspace_count_or_hostname_to_primary() {
        let remote_backend = BackendId::parse("fedora").unwrap();
        let remote_service = ServiceId {
            backend: remote_backend.clone(),
            epoch: 1,
        };
        let mut model = Snapshot::connecting(4);
        model.connected = true;
        model.registry_service = Some(remote_service.clone());
        model.server_hostname = Some("fedora-texas".into());
        model.workspaces.push(WorkspaceRow {
            key: WorkspaceKey {
                backend: remote_backend.clone(),
                workspace: WorkspaceId::parse("w-remote").unwrap(),
            },
            title: "RemoteWs".into(),
            project: "IMSWeb".into(),
            project_id: ProjectId::from_persisted_path(Path::new("/tmp/ims")).unwrap(),
            checkout: None,
            naming: None,
        });

        let local = daemon_row(LOCAL_DAEMON_ROW, true, true);
        let mut remote = daemon_row("fedora-texas", false, true);
        remote.service = Some(remote_service);
        remote.hostname = Some("fedora-texas".into());
        remote.verified_backend = Some(remote_backend);
        remote.workspaces = model.workspaces.clone();

        model.daemons = vec![local, remote];

        let entries = host_menu_entries(&model, "Fallback");
        assert_eq!(entries[0].workspaces, 0);
        assert_eq!(entries[0].name, "Label-:primary");
        assert_eq!(entries[1].workspaces, 1);
        assert_eq!(entries[1].name, "fedora-texas");
        assert_eq!(entries[1].action, None);
    }

    #[test]
    fn disconnected_secondary_does_not_leak_stale_top_level_facts_to_primary() {
        let remote_backend = BackendId::parse("fedora").unwrap();
        let mut model = Snapshot::connecting(5);
        model.connected = false;
        model.registry_service = None;
        model.server_hostname = Some("stale-fedora".into());
        model.workspaces.push(WorkspaceRow {
            key: WorkspaceKey {
                backend: remote_backend.clone(),
                workspace: WorkspaceId::parse("w-remote").unwrap(),
            },
            title: "StaleWs".into(),
            project: "IMSWeb".into(),
            project_id: ProjectId::from_persisted_path(Path::new("/tmp/ims")).unwrap(),
            checkout: None,
            naming: None,
        });
        let local = daemon_row(LOCAL_DAEMON_ROW, true, true);
        let mut remote = daemon_row("fedora-texas", false, false);
        remote.verified_backend = Some(remote_backend);
        model.daemons = vec![local, remote];

        let entries = host_menu_entries(&model, "Fallback");
        assert_eq!(entries[0].workspaces, 0);
        assert_eq!(entries[0].name, "Label-:primary");
    }

    #[test]
    fn selected_link_phase_reports_syncing_while_opening_and_tracks_mobile_cold_start_daemons() {
        let backend = BackendId::parse("b-open").unwrap();
        let mut model = Snapshot::connecting(10);
        model.connected = true;
        model.status = Status::OpeningWorkspace;
        model.service = None;
        model.selected = Some(WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::parse("w-open").unwrap(),
        });
        let mut row = daemon_row(LOCAL_DAEMON_ROW, true, true);
        row.service = Some(ServiceId {
            backend: backend.clone(),
            epoch: 1,
        });
        model.daemons = vec![row];
        assert_eq!(selected_link_phase(&model), HostConnectionPhase::Syncing);

        let mut mobile = Snapshot::connecting(1);
        mobile.connected = false;
        mobile.status = Status::NoWorkspaces;
        let mut connecting = daemon_row("sec-1", false, false);
        connecting.connecting = true;
        mobile.daemons = vec![connecting];
        assert_eq!(
            selected_link_phase(&mobile),
            HostConnectionPhase::Connecting
        );

        let mut reconnecting = daemon_row("sec-1", false, false);
        reconnecting.connecting = true;
        reconnecting.verified_backend = Some(backend);
        mobile.daemons = vec![reconnecting];
        assert_eq!(
            selected_link_phase(&mobile),
            HostConnectionPhase::Reconnecting
        );
    }
}
