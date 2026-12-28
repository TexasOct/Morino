//! Multi-host archived workspace projection and filtering.

use morino_api::{ServiceId, WorkspaceKey, snapshots::RegistryVersion};
use morino_domain::workspace::ProjectId;

use crate::snapshot::Snapshot;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveHostChip {
    pub idx: usize,
    pub key: String,
    pub name: String,
    pub online: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchivedEntry {
    pub request: u64,
    pub service: ServiceId,
    pub version: RegistryVersion,
    pub key: WorkspaceKey,
    pub name: String,
    pub project: String,
    pub host_idx: usize,
    pub host_key: String,
    pub host_name: String,
    pub host_online: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveProjection {
    pub chips: Vec<ArchiveHostChip>,
    pub entries: Vec<ArchivedEntry>,
    pub loading: bool,
    pub error: Option<String>,
}

impl ArchiveProjection {
    pub fn from_snapshot(model: &Snapshot, fallback_host: &str) -> Self {
        let secondary_active = model.registry_service.is_some()
            && model
                .daemons
                .iter()
                .any(|d| !d.primary && d.service == model.registry_service);
        let primary_host = model
            .daemons
            .iter()
            .find(|d| d.primary)
            .and_then(|d| {
                d.hostname
                    .clone()
                    .or_else(|| {
                        (!secondary_active)
                            .then(|| model.server_hostname.clone())
                            .flatten()
                    })
                    .or_else(|| Some(d.label.clone()))
            })
            .or_else(|| {
                (!secondary_active)
                    .then(|| model.server_hostname.clone())
                    .flatten()
            })
            .unwrap_or_else(|| fallback_host.to_owned());
        let primary_key = model
            .daemons
            .iter()
            .find(|d| d.primary)
            .map(|d| d.key.clone())
            .unwrap_or_else(|| "local".to_owned());
        let primary_idx = model.daemons.iter().position(|d| d.primary).unwrap_or(0);

        let scope = model.archive_scope();
        let scope_ready = model.archive.scope == scope
            || (model
                .archive
                .scope
                .as_ref()
                .is_some_and(|(req, _)| *req == model.request)
                && !model.archive.hosts.is_empty());
        let loading = !scope_ready
            || (model.archive.hosts.is_empty()
                && model.archive.version.is_none()
                && model.archive.error.is_none());
        let error = model.archive.error.clone();

        let resolve_host = |service: &ServiceId| -> (usize, String, String, bool) {
            if let Some((idx, d)) = model.daemons.iter().enumerate().find(|(_, d)| {
                d.service
                    .as_ref()
                    .is_some_and(|s| s.backend == service.backend)
                    || d.verified_backend.as_ref() == Some(&service.backend)
            }) {
                let name = d
                    .hostname
                    .clone()
                    .or_else(|| {
                        (d.primary && !secondary_active)
                            .then(|| model.server_hostname.clone())
                            .flatten()
                    })
                    .unwrap_or_else(|| d.label.clone());
                (idx, d.key.clone(), name, d.connected)
            } else {
                (
                    primary_idx,
                    primary_key.clone(),
                    primary_host.clone(),
                    model.connected,
                )
            }
        };
        let project_title = |service: &ServiceId, project_id: &ProjectId| {
            let backend_projects = model.projects_for_backend(&service.backend);
            let pool = if backend_projects.is_empty() {
                model.projects.as_slice()
            } else {
                backend_projects
            };
            pool.iter()
                .find(|p| &p.id == project_id)
                .map(|p| p.title.clone())
                .unwrap_or_else(|| project_id.to_string())
        };

        let mut entries = Vec::new();
        if !model.archive.hosts.is_empty() {
            let request = model
                .archive
                .scope
                .as_ref()
                .map_or(model.request, |(req, _)| *req);
            for host in &model.archive.hosts {
                let (host_idx, host_key, host_name, host_online) = resolve_host(&host.service);
                for row in &host.rows {
                    let project = project_title(&host.service, &row.project_id);
                    entries.push(ArchivedEntry {
                        request,
                        service: host.service.clone(),
                        version: host.version.clone(),
                        key: WorkspaceKey {
                            backend: host.service.backend.clone(),
                            workspace: row.id.clone(),
                        },
                        name: row.name.clone(),
                        project,
                        host_idx,
                        host_key: host_key.clone(),
                        host_name: host_name.clone(),
                        host_online,
                    });
                }
            }
        } else if let (Some((request, service)), Some(version)) =
            (model.archive.scope.clone(), model.archive.version.clone())
        {
            let (host_idx, host_key, host_name, host_online) = resolve_host(&service);
            for row in &model.archive.rows {
                let project = project_title(&service, &row.project_id);
                entries.push(ArchivedEntry {
                    request,
                    service: service.clone(),
                    version: version.clone(),
                    key: WorkspaceKey {
                        backend: service.backend.clone(),
                        workspace: row.id.clone(),
                    },
                    name: row.name.clone(),
                    project,
                    host_idx,
                    host_key: host_key.clone(),
                    host_name: host_name.clone(),
                    host_online,
                });
            }
        }

        let chips = if model.daemons.is_empty() {
            vec![ArchiveHostChip {
                idx: 0,
                key: primary_key,
                name: primary_host,
                online: model.connected,
            }]
        } else {
            model
                .daemons
                .iter()
                .enumerate()
                .map(|(idx, d)| ArchiveHostChip {
                    idx,
                    key: d.key.clone(),
                    name: d
                        .hostname
                        .clone()
                        .or_else(|| {
                            (d.primary && !secondary_active)
                                .then(|| model.server_hostname.clone())
                                .flatten()
                        })
                        .unwrap_or_else(|| d.label.clone()),
                    online: d.connected,
                })
                .collect()
        };

        Self {
            chips,
            entries,
            loading,
            error,
        }
    }

    pub fn host_label(&self, host_filter: Option<&str>, all_label: &str) -> String {
        let Some(key) = host_filter else {
            return all_label.to_owned();
        };
        self.chips
            .iter()
            .find(|chip| chip.key == key)
            .map_or_else(|| all_label.to_owned(), |chip| chip.name.clone())
    }

    pub fn into_filtered_entries(
        self,
        host_filter: Option<&str>,
        query: &str,
    ) -> Vec<ArchivedEntry> {
        let needle = query.trim().to_lowercase();
        self.entries
            .into_iter()
            .filter(|entry| host_filter.is_none_or(|key| entry.host_key == key))
            .filter(|entry| {
                needle.is_empty()
                    || entry.name.to_lowercase().contains(&needle)
                    || entry.project.to_lowercase().contains(&needle)
                    || entry.host_name.to_lowercase().contains(&needle)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use morino_api::BackendId;
    use morino_domain::workspace::{ProjectId, WorkspaceDefinition, WorkspaceId};

    use super::*;
    use crate::snapshot::{
        ArchiveView, DaemonEndpointSummary, DaemonRow, HostArchive, MemberFeedState, ProjectRow,
        ReconnectSnapshot,
    };

    #[test]
    fn projects_loading_errors_chips_and_filtered_entries() {
        let backend = BackendId::parse("archive-test").unwrap();
        let service = ServiceId { backend, epoch: 3 };
        let version = RegistryVersion {
            generation: "1".into(),
            revision: 5,
        };
        let p_alpha = ProjectId::from_persisted_path(Path::new("/tmp/alpha")).unwrap();
        let p_beta = ProjectId::from_persisted_path(Path::new("/tmp/beta")).unwrap();

        let mut model = Snapshot::connecting(7);
        model.connected = true;
        model.registry_service = Some(service.clone());
        model.registry_request = Some(7);
        assert!(ArchiveProjection::from_snapshot(&model, "Unknown").loading);

        model.archive = ArchiveView {
            scope: Some((7, service)),
            version: Some(version),
            rows: vec![
                WorkspaceDefinition {
                    id: WorkspaceId::parse("ws-1").unwrap(),
                    project_id: p_alpha.clone(),
                    name: "Refactor API".into(),
                    checkout: None,
                    session_ids: Vec::new(),
                },
                WorkspaceDefinition {
                    id: WorkspaceId::parse("ws-2").unwrap(),
                    project_id: p_beta,
                    name: "Bugfix".into(),
                    checkout: None,
                    session_ids: Vec::new(),
                },
            ],
            error: Some("stale warning".into()),
            hosts: Vec::new(),
            deselected: None,
        };
        model.projects = vec![ProjectRow {
            id: p_alpha,
            title: "Alpha App".into(),
            archived: false,
            version: None,
        }];
        model.daemons = vec![
            DaemonRow {
                id: None,
                key: "local".into(),
                label: "Local".into(),
                primary: true,
                endpoint: DaemonEndpointSummary::Unix {
                    socket: "/tmp/local.sock".into(),
                },
                service: None,
                hostname: Some("mac-studio.local".into()),
                verified_backend: None,
                connecting: false,
                connected: true,
                connect_supported: true,
                can_manage_host: true,
                can_manage_pairing: true,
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
            },
            DaemonRow {
                id: None,
                key: "remote".into(),
                label: "Remote".into(),
                primary: false,
                endpoint: DaemonEndpointSummary::Remote {
                    host: "r.local".into(),
                    port: 9000,
                },
                service: None,
                hostname: None,
                verified_backend: None,
                connecting: false,
                connected: false,
                connect_supported: false,
                can_manage_host: false,
                can_manage_pairing: false,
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
            },
        ];

        let proj = ArchiveProjection::from_snapshot(&model, "Unknown");
        assert!(!proj.loading);
        assert_eq!(proj.error.as_deref(), Some("stale warning"));
        assert_eq!(proj.chips.len(), 2);
        assert_eq!(proj.host_label(Some("local"), "All"), "mac-studio.local");
        assert_eq!(proj.host_label(Some("missing"), "All"), "All");

        let filtered = proj.into_filtered_entries(Some("local"), "  alpha ");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].name, "Refactor API");
        assert_eq!(filtered[0].project, "Alpha App");
    }

    #[test]
    fn all_hosts_archive_projection_combines_every_host_and_filters_accurately() {
        let local_backend = BackendId::parse("local").unwrap();
        let remote_backend = BackendId::parse("fedora").unwrap();
        let local_service = ServiceId {
            backend: local_backend.clone(),
            epoch: 1,
        };
        let remote_service = ServiceId {
            backend: remote_backend.clone(),
            epoch: 2,
        };
        let version = RegistryVersion {
            generation: "g1".into(),
            revision: 3,
        };
        let p_local = ProjectId::from_persisted_path(Path::new("/tmp/local-app")).unwrap();
        let p_remote = ProjectId::from_persisted_path(Path::new("/tmp/ims-web")).unwrap();

        let mut model = Snapshot::connecting(9);
        model.connected = true;
        model.registry_service = Some(remote_service.clone());
        model.registry_request = Some(9);
        model.server_hostname = Some("fedora-texas".into());
        model.projects = vec![ProjectRow {
            id: p_remote.clone(),
            title: "IMSWeb".into(),
            archived: false,
            version: None,
        }];
        model.daemons = vec![
            DaemonRow {
                id: None,
                key: crate::snapshot::LOCAL_DAEMON_ROW.into(),
                label: "Local".into(),
                primary: true,
                endpoint: DaemonEndpointSummary::Unix {
                    socket: "/tmp/local.sock".into(),
                },
                service: Some(local_service.clone()),
                hostname: None,
                verified_backend: Some(local_backend),
                connecting: false,
                connected: true,
                connect_supported: false,
                can_manage_host: true,
                can_manage_pairing: true,
                member_feed: MemberFeedState::Live,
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
                registry_version: Some(version.clone()),
                projects: vec![ProjectRow {
                    id: p_local.clone(),
                    title: "LocalApp".into(),
                    archived: false,
                    version: None,
                }],
                workspaces: Vec::new(),
            },
            DaemonRow {
                id: None,
                key: "fedora-texas".into(),
                label: "fedora-texas".into(),
                primary: false,
                endpoint: DaemonEndpointSummary::Remote {
                    host: "192.168.31.160".into(),
                    port: 47879,
                },
                service: Some(remote_service.clone()),
                hostname: Some("fedora-texas".into()),
                verified_backend: Some(remote_backend),
                connecting: false,
                connected: true,
                connect_supported: true,
                can_manage_host: false,
                can_manage_pairing: false,
                member_feed: MemberFeedState::Live,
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
                registry_version: Some(version.clone()),
                projects: vec![ProjectRow {
                    id: p_remote.clone(),
                    title: "IMSWeb".into(),
                    archived: false,
                    version: None,
                }],
                workspaces: Vec::new(),
            },
        ];
        model.archive = ArchiveView {
            scope: Some((9, remote_service.clone())),
            version: Some(version.clone()),
            rows: vec![WorkspaceDefinition {
                id: WorkspaceId::parse("ws-r").unwrap(),
                project_id: p_remote.clone(),
                name: "Remote Archived".into(),
                checkout: None,
                session_ids: Vec::new(),
            }],
            hosts: vec![
                HostArchive {
                    service: local_service,
                    version: version.clone(),
                    rows: vec![WorkspaceDefinition {
                        id: WorkspaceId::parse("ws-l").unwrap(),
                        project_id: p_local,
                        name: "Local Archived".into(),
                        checkout: None,
                        session_ids: Vec::new(),
                    }],
                },
                HostArchive {
                    service: remote_service,
                    version,
                    rows: vec![WorkspaceDefinition {
                        id: WorkspaceId::parse("ws-r").unwrap(),
                        project_id: p_remote,
                        name: "Remote Archived".into(),
                        checkout: None,
                        session_ids: Vec::new(),
                    }],
                },
            ],
            error: None,
            deselected: None,
        };

        let proj = ArchiveProjection::from_snapshot(&model, "Fallback");
        assert!(!proj.loading);
        assert_eq!(proj.chips[0].name, "Local");
        assert_eq!(proj.chips[1].name, "fedora-texas");

        let all = proj.clone().into_filtered_entries(None, "");
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].host_key, crate::snapshot::LOCAL_DAEMON_ROW);
        assert_eq!(all[0].host_name, "Local");
        assert_eq!(all[0].host_idx, 0);
        assert_eq!(all[0].project, "LocalApp");
        assert_eq!(all[1].host_key, "fedora-texas");
        assert_eq!(all[1].host_name, "fedora-texas");
        assert_eq!(all[1].host_idx, 1);
        assert_eq!(all[1].project, "IMSWeb");

        let local_only = proj
            .clone()
            .into_filtered_entries(Some(crate::snapshot::LOCAL_DAEMON_ROW), "");
        assert_eq!(local_only.len(), 1);
        assert_eq!(local_only[0].name, "Local Archived");

        let remote_only = proj.into_filtered_entries(Some("fedora-texas"), "");
        assert_eq!(remote_only.len(), 1);
        assert_eq!(remote_only[0].name, "Remote Archived");
    }
}
