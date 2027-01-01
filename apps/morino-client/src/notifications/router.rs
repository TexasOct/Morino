//! Click and cold-start activation routing for OS and in-app notifications.

use std::time::{Duration, Instant};

use morino_api::{BackendId, SessionKey, WorkspaceKey};
use morino_domain::{
    SessionId,
    notification::{NotificationId, NotificationResource, NotificationTarget},
    workspace::WorkspaceId,
};
use morino_ui_surface::plugin::ResourceKey;

use super::model::{NotificationAggregator, RoutingNotice};

pub(crate) const PENDING_ACTIVATION_TTL: Duration = Duration::from_secs(15);

/// Host action emitted by the notification router.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ActivationAction {
    ActivateApp,
    SwitchWorkspace(String),
    OpenPanel { kind: String, resource: String },
    OpenNotificationCenter {
        highlight: Option<(BackendId, NotificationId)>,
        notice: Option<RoutingNotice>,
    },
    MarkRead {
        backend: BackendId,
        id: NotificationId,
    },
}

#[derive(Clone, Debug)]
struct PendingActivation {
    backend: BackendId,
    id: NotificationId,
    target: Option<NotificationTarget>,
    created_at: Instant,
}

/// Coordinates same-workspace, cross-workspace, cold-start, and offline fallback routing.
#[derive(Default)]
pub(crate) struct NotificationRouter {
    pending: Option<PendingActivation>,
}

impl NotificationRouter {
    /// Routes a click on an authoritative notification record.
    pub(crate) fn route_authoritative(
        &mut self,
        backend: BackendId,
        id: NotificationId,
        aggregator: &NotificationAggregator,
        active_workspace: Option<&WorkspaceKey>,
        surface_workspace: Option<&WorkspaceKey>,
        now: Instant,
    ) -> Vec<ActivationAction> {
        let mut actions = vec![ActivationAction::ActivateApp];
        let Some((record, online)) = aggregator.find_record(&backend, &id) else {
            // Cold-start or host not connected yet: wait up to TTL before falling back.
            if !aggregator.is_host_online(&backend) {
                self.pending = Some(PendingActivation {
                    backend: backend.clone(),
                    id: id.clone(),
                    target: None,
                    created_at: now,
                });
            } else {
                actions.push(ActivationAction::OpenNotificationCenter {
                    highlight: Some((backend, id)),
                    notice: Some(RoutingNotice::TargetUnavailable),
                });
            }
            return actions;
        };

        if !online {
            actions.push(ActivationAction::OpenNotificationCenter {
                highlight: Some((backend, id)),
                notice: Some(RoutingNotice::HostOffline),
            });
            return actions;
        }

        actions.push(ActivationAction::MarkRead {
            backend: backend.clone(),
            id: id.clone(),
        });
        let workspace = WorkspaceKey {
            backend: backend.clone(),
            workspace: record.target.workspace_id.clone(),
        };
        if active_workspace == Some(&workspace) {
            if surface_workspace == Some(&workspace) {
                if let Some(open) = open_panel_action(&workspace, &record.target.resource) {
                    actions.push(open);
                }
            } else if open_panel_action(&workspace, &record.target.resource).is_some() {
                self.pending = Some(PendingActivation {
                    backend,
                    id,
                    target: Some(record.target),
                    created_at: now,
                });
            }
        } else if let Ok(key) = serde_json::to_string(&workspace) {
            self.pending = Some(PendingActivation {
                backend,
                id,
                target: Some(record.target),
                created_at: now,
            });
            actions.push(ActivationAction::SwitchWorkspace(key));
        }
        actions
    }

    /// Resolves a previously deferred cross-workspace or cold-start activation.
    pub(crate) fn poll_pending(
        &mut self,
        aggregator: &NotificationAggregator,
        active_workspace: Option<&WorkspaceKey>,
        surface_workspace: Option<&WorkspaceKey>,
        now: Instant,
    ) -> Vec<ActivationAction> {
        let Some(pending) = self.pending.clone() else {
            return Vec::new();
        };
        if now.saturating_duration_since(pending.created_at) > PENDING_ACTIVATION_TTL {
            self.pending = None;
            let notice = if aggregator.is_host_online(&pending.backend) {
                RoutingNotice::TargetUnavailable
            } else {
                RoutingNotice::HostOffline
            };
            return vec![ActivationAction::OpenNotificationCenter {
                highlight: Some((pending.backend, pending.id)),
                notice: Some(notice),
            }];
        }

        match pending.target {
            None => {
                let Some((record, online)) = aggregator.find_record(&pending.backend, &pending.id)
                else {
                    return Vec::new();
                };
                if !online {
                    return Vec::new();
                }
                self.pending = None;
                let mut actions = vec![ActivationAction::MarkRead {
                    backend: pending.backend.clone(),
                    id: pending.id.clone(),
                }];
                let workspace = WorkspaceKey {
                    backend: pending.backend.clone(),
                    workspace: record.target.workspace_id.clone(),
                };
                if active_workspace == Some(&workspace) {
                    if surface_workspace == Some(&workspace) {
                        if let Some(open) = open_panel_action(&workspace, &record.target.resource) {
                            actions.push(open);
                        }
                    } else if open_panel_action(&workspace, &record.target.resource).is_some() {
                        self.pending = Some(PendingActivation {
                            backend: pending.backend,
                            id: pending.id,
                            target: Some(record.target),
                            created_at: now,
                        });
                    }
                } else if let Ok(key) = serde_json::to_string(&workspace) {
                    self.pending = Some(PendingActivation {
                        backend: pending.backend,
                        id: pending.id,
                        target: Some(record.target),
                        created_at: now,
                    });
                    actions.push(ActivationAction::SwitchWorkspace(key));
                }
                actions
            }
            Some(target) => {
                let workspace = WorkspaceKey {
                    backend: pending.backend,
                    workspace: target.workspace_id,
                };
                if active_workspace == Some(&workspace) && surface_workspace == Some(&workspace) {
                    self.pending = None;
                    open_panel_action(&workspace, &target.resource)
                        .into_iter()
                        .collect()
                } else {
                    Vec::new()
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn has_pending_for_test(&self) -> bool {
        self.pending.is_some()
    }

    #[deprecated(
        note = "DEPRECATED(notifications-legacy): fallback click routing for daemons without notifications.v1"
    )]
    pub(crate) fn route_legacy_target(
        &mut self,
        backend: BackendId,
        workspace_id: WorkspaceId,
        resource: Option<NotificationResource>,
        active_workspace: Option<&WorkspaceKey>,
        surface_workspace: Option<&WorkspaceKey>,
        now: Instant,
    ) -> Vec<ActivationAction> {
        let mut actions = vec![ActivationAction::ActivateApp];
        let workspace = WorkspaceKey {
            backend: backend.clone(),
            workspace: workspace_id.clone(),
        };
        if active_workspace == Some(&workspace) {
            if let Some(res) = resource
                && let Some(open) = open_panel_action(&workspace, &res)
            {
                if surface_workspace == Some(&workspace) {
                    actions.push(open);
                } else {
                    self.pending = Some(PendingActivation {
                        backend,
                        id: NotificationId::parse("legacy-route").expect("valid id"),
                        target: Some(NotificationTarget {
                            workspace_id,
                            resource: res,
                            focus: None,
                        }),
                        created_at: now,
                    });
                }
            }
        } else if let Ok(key) = serde_json::to_string(&workspace) {
            if let Some(res) = resource {
                self.pending = Some(PendingActivation {
                    backend,
                    id: NotificationId::parse("legacy-route").expect("valid id"),
                    target: Some(NotificationTarget {
                        workspace_id,
                        resource: res,
                        focus: None,
                    }),
                    created_at: now,
                });
            }
            actions.push(ActivationAction::SwitchWorkspace(key));
        }
        actions
    }
}

/// Builds the canonical `session:{...}` surface resource key matching `plugins/sessions`.
pub(crate) fn session_resource_key(
    workspace: &WorkspaceKey,
    session_id: &SessionId,
) -> ResourceKey {
    let key = SessionKey {
        workspace: workspace.clone(),
        session: session_id.clone(),
    };
    ResourceKey::new(
        "session",
        serde_json::to_string(&key).expect("session identity is serializable"),
    )
}

/// Decodes a legacy plugin `ResourceKey` into a domain [`NotificationResource`]
/// without double-wrapping JSON-encoded `SessionKey` payloads.
#[deprecated(
    note = "DEPRECATED(notifications-legacy): fallback click routing for daemons without notifications.v1"
)]
pub(crate) fn legacy_resource_to_domain(resource: &ResourceKey) -> NotificationResource {
    if resource.kind == "session" {
        let session_id = serde_json::from_str::<SessionKey>(&resource.key)
            .map(|key| key.session)
            .unwrap_or_else(|_| SessionId::new(resource.key.as_str()));
        NotificationResource::Session { session_id }
    } else {
        NotificationResource::External {
            resource_kind: resource.kind.to_owned(),
            id: resource.key.clone(),
        }
    }
}

fn open_panel_action(
    workspace: &WorkspaceKey,
    resource: &NotificationResource,
) -> Option<ActivationAction> {
    match resource {
        NotificationResource::Workspace => None,
        NotificationResource::Session { session_id } => Some(ActivationAction::OpenPanel {
            kind: "session".to_owned(),
            resource: session_resource_key(workspace, session_id).to_string(),
        }),
        NotificationResource::External { resource_kind, id } => Some(ActivationAction::OpenPanel {
            kind: resource_kind.clone(),
            resource: format!("{resource_kind}:{id}"),
        }),
    }
}
