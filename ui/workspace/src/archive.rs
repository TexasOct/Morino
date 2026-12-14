//! Multi-host archived workspace projection and filtering.

use octarium_api::{ServiceId, WorkspaceKey, snapshots::RegistryVersion};

use crate::snapshot::Snapshot;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveHostChip {
    pub idx: usize,
    pub key: String,
    pub name: String,
    pub online: bool,
    pub count: usize,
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
        let primary_host = model
            .daemons
            .iter()
            .find(|d| d.primary)
            .and_then(|d| d.hostname.clone().or_else(|| Some(d.label.clone())))
            .or_else(|| model.server_hostname.clone())
            .unwrap_or_else(|| fallback_host.to_owned());
        let primary_key = model
            .daemons
            .iter()
            .find(|d| d.primary)
            .map(|d| d.key.clone())
            .unwrap_or_else(|| "local".to_owned());
        let primary_idx = model.daemons.iter().position(|d| d.primary).unwrap_or(0);

        let scope = model.current_registry_scope();
        let loading = model.archive.scope != scope
            || (model.archive.version.is_none() && model.archive.error.is_none());
        let error = model.archive.error.clone();

        let mut entries = Vec::new();
        if let (Some((request, service)), Some(version)) =
            (model.archive.scope.clone(), model.archive.version.clone())
        {
            for row in &model.archive.rows {
                let project = model
                    .projects
                    .iter()
                    .find(|p| p.id == row.project_id)
                    .map(|p| p.title.clone())
                    .unwrap_or_else(|| row.project_id.to_string());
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
                    host_idx: primary_idx,
                    host_key: primary_key.clone(),
                    host_name: primary_host.clone(),
                    host_online: model.connected,
                });
            }
        }

        let chips = if model.daemons.is_empty() {
            vec![ArchiveHostChip {
                idx: 0,
                key: primary_key,
                name: primary_host,
                online: model.connected,
                count: entries.len(),
            }]
        } else {
            model
                .daemons
                .iter()
                .enumerate()
                .map(|(idx, d)| {
                    let count = entries.iter().filter(|e| e.host_key == d.key).count();
                    ArchiveHostChip {
                        idx,
                        key: d.key.clone(),
                        name: d
                            .hostname
                            .clone()
                            .or_else(|| d.primary.then(|| model.server_hostname.clone()).flatten())
                            .unwrap_or_else(|| d.label.clone()),
                        online: d.connected,
                        count,
                    }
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

    pub fn count_for_host(&self, host_filter: Option<&str>) -> usize {
        self.entries
            .iter()
            .filter(|entry| host_filter.is_none_or(|key| entry.host_key == key))
            .count()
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
    use octarium_api::BackendId;
    use octarium_domain::workspace::{ProjectId, WorkspaceDefinition, WorkspaceId};

    use super::*;
    use crate::snapshot::{
        ArchiveView, DaemonEndpointSummary, DaemonRow, MemberFeedState, ProjectRow,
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
        let p_alpha = ProjectId::from_persisted_path(std::path::Path::new("/tmp/alpha")).unwrap();
        let p_beta = ProjectId::from_persisted_path(std::path::Path::new("/tmp/beta")).unwrap();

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
                member_feed: MemberFeedState::Unknown,
                link_health: None,
                reconnect: ReconnectSnapshot::default(),
                error: None,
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
                member_feed: MemberFeedState::Unknown,
                link_health: None,
                reconnect: ReconnectSnapshot::default(),
                error: None,
                registry_version: None,
                projects: Vec::new(),
                workspaces: Vec::new(),
            },
        ];

        let proj = ArchiveProjection::from_snapshot(&model, "Unknown");
        assert!(!proj.loading);
        assert_eq!(proj.error.as_deref(), Some("stale warning"));
        assert_eq!(proj.chips.len(), 2);
        assert_eq!(proj.chips[0].count, 2);
        assert_eq!(proj.chips[1].count, 0);
        assert_eq!(proj.host_label(Some("local"), "All"), "mac-studio.local");
        assert_eq!(proj.host_label(Some("missing"), "All"), "All");
        assert_eq!(proj.count_for_host(Some("local")), 2);
        assert_eq!(proj.count_for_host(Some("remote")), 0);

        let filtered = proj.into_filtered_entries(Some("local"), "  alpha ");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].name, "Refactor API");
        assert_eq!(filtered[0].project, "Alpha App");
    }
}
