//! Emits daemon-owned business notifications after session snapshots commit.

use std::collections::HashSet;

use morino_agent_protocol::AgentRuntimeHost;
use morino_api::{
    identity::SessionKey,
    notifications::NotificationIntent,
    observe::summary::{TaskEvidence, Work},
    snapshots::SessionSnapshot,
};
use morino_domain::{
    RuntimeState, SessionId,
    notification::{
        NotificationArgs, NotificationDisposition, NotificationFocus, NotificationKey,
        NotificationProducer, NotificationResolution, NotificationResource, NotificationSeverity,
        NotificationTarget, NotificationTemplate,
    },
};

use crate::backend::LocalBackendWorker;

/// Previously emitted notification state for one session.
#[derive(Default)]
pub(in crate::backend) struct PublishedSessionNotifications {
    permissions: HashSet<String>,
    extension_id: Option<String>,
    last_work: Option<(u64, u64, TaskEvidence)>,
    last_crash_incarnation: Option<u64>,
}

fn session_label(snapshot: &SessionSnapshot) -> Option<String> {
    snapshot
        .summary
        .name
        .as_deref()
        .or(snapshot.summary.name_display.as_deref())
        .map(str::trim)
        .filter(|text| !text.is_empty() && *text != snapshot.key.session.0.as_str())
        .map(str::to_owned)
}

fn perm_key(key: &SessionKey, request_id: &str) -> NotificationKey {
    NotificationKey::new(
        NotificationProducer::sessions(),
        format!(
            "session:{}:{}:permission:{request_id}",
            key.workspace.workspace.as_str(),
            key.session.0
        ),
    )
    .expect("valid permission notification key")
}

fn input_key(key: &SessionKey, request_id: &str) -> NotificationKey {
    NotificationKey::new(
        NotificationProducer::sessions(),
        format!(
            "session:{}:{}:input:{request_id}",
            key.workspace.workspace.as_str(),
            key.session.0
        ),
    )
    .expect("valid input notification key")
}

impl<A: AgentRuntimeHost + 'static> LocalBackendWorker<A> {
    pub(in crate::backend) fn emit_session_notifications(
        &mut self,
        key: &SessionKey,
        snapshot: &SessionSnapshot,
    ) {
        let Some(sink) = self.state.services.notification_sink.clone() else {
            return;
        };
        let workspace_label = self
            .state
            .services
            .registry
            .registered(&key.workspace.workspace)
            .map(|(def, _)| def.name.clone());
        let label = session_label(snapshot);
        let (work, outcome_preview) = self
            .state
            .sessions
            .get(&key.session)
            .map(|res| (res.member_work(), res.member_outcome_preview()))
            .unwrap_or((Work::Unknown, None));
        let prev = self
            .state
            .interaction
            .notifications
            .entry(key.session.clone())
            .or_default();

        // 1. Permission requests (Task)
        let current_perms: HashSet<String> = snapshot
            .permissions
            .iter()
            .map(|p| p.id.clone())
            .collect();
        for request_id in current_perms.difference(&prev.permissions) {
            let _ = sink.raise(NotificationIntent {
                key: perm_key(key, request_id),
                template: NotificationTemplate::SessionPermissionNeeded,
                args: NotificationArgs {
                    workspace_label: workspace_label.clone(),
                    session_label: label.clone(),
                    summary: None,
                    detail_code: None,
                },
                severity: NotificationSeverity::Warning,
                disposition: NotificationDisposition::Task,
                target: NotificationTarget {
                    workspace_id: key.workspace.workspace.clone(),
                    resource: NotificationResource::Session {
                        session_id: key.session.clone(),
                    },
                    focus: Some(NotificationFocus::Permission {
                        request_id: request_id.clone(),
                    }),
                },
            });
        }
        for removed in prev.permissions.difference(&current_perms) {
            sink.resolve(
                perm_key(key, removed),
                NotificationResolution::SourceResolved,
            );
        }
        prev.permissions = current_perms;

        // 2. Interactive extension input requests (Task)
        let current_ext = snapshot
            .conversation
            .pending_extension_request
            .as_ref()
            .map(|req| req.id.clone());
        if prev.extension_id != current_ext {
            if let Some(old) = prev.extension_id.take() {
                sink.resolve(input_key(key, &old), NotificationResolution::SourceResolved);
            }
            if let Some(request_id) = &current_ext {
                let _ = sink.raise(NotificationIntent {
                    key: input_key(key, request_id),
                    template: NotificationTemplate::SessionInputNeeded,
                    args: NotificationArgs {
                        workspace_label: workspace_label.clone(),
                        session_label: label.clone(),
                        summary: None,
                        detail_code: None,
                    },
                    severity: NotificationSeverity::Warning,
                    disposition: NotificationDisposition::Task,
                    target: NotificationTarget {
                        workspace_id: key.workspace.workspace.clone(),
                        resource: NotificationResource::Session {
                            session_id: key.session.clone(),
                        },
                        focus: Some(NotificationFocus::Extension {
                            request_id: request_id.clone(),
                        }),
                    },
                });
                prev.extension_id = Some(request_id.clone());
            }
        }

        // 3. Task completion / failure (Event)
        if let Work::Task {
            runtime_generation,
            task_generation,
            evidence,
        } = work
        {
            let marker = (runtime_generation.get(), task_generation.get(), evidence);
            if prev.last_work != Some(marker) {
                prev.last_work = Some(marker);
                let dedupe_key = format!(
                    "session:{}:{}:work:{}:{}",
                    key.workspace.workspace.as_str(),
                    key.session.0,
                    marker.0,
                    marker.1
                );
                match evidence {
                    TaskEvidence::Succeeded => {
                        if let Ok(nkey) =
                            NotificationKey::new(NotificationProducer::sessions(), dedupe_key)
                        {
                            let _ = sink.raise(NotificationIntent {
                                key: nkey,
                                template: NotificationTemplate::SessionTurnCompleted,
                                args: NotificationArgs {
                                    workspace_label: workspace_label.clone(),
                                    session_label: label.clone(),
                                    summary: outcome_preview,
                                    detail_code: None,
                                },
                                severity: NotificationSeverity::Success,
                                disposition: NotificationDisposition::Event,
                                target: NotificationTarget {
                                    workspace_id: key.workspace.workspace.clone(),
                                    resource: NotificationResource::Session {
                                        session_id: key.session.clone(),
                                    },
                                    focus: None,
                                },
                            });
                        }
                    }
                    TaskEvidence::Failed => {
                        if let Ok(nkey) =
                            NotificationKey::new(NotificationProducer::sessions(), dedupe_key)
                        {
                            let _ = sink.raise(NotificationIntent {
                                key: nkey,
                                template: NotificationTemplate::SessionTurnFailed,
                                args: NotificationArgs {
                                    workspace_label: workspace_label.clone(),
                                    session_label: label.clone(),
                                    summary: None,
                                    detail_code: None,
                                },
                                severity: NotificationSeverity::Error,
                                disposition: NotificationDisposition::Event,
                                target: NotificationTarget {
                                    workspace_id: key.workspace.workspace.clone(),
                                    resource: NotificationResource::Session {
                                        session_id: key.session.clone(),
                                    },
                                    focus: None,
                                },
                            });
                        }
                    }
                    TaskEvidence::Running
                    | TaskEvidence::Interrupted
                    | TaskEvidence::Unknown => {}
                }
            }
        }

        // 4. Runtime crash (Event)
        if matches!(snapshot.runtime, RuntimeState::Crashed { .. }) {
            let incarnation = snapshot
                .opening
                .as_ref()
                .map_or(0, |opening| opening.incarnation);
            if prev.last_crash_incarnation != Some(incarnation) {
                prev.last_crash_incarnation = Some(incarnation);
                if let Ok(nkey) = NotificationKey::new(
                    NotificationProducer::sessions(),
                    format!(
                        "session:{}:{}:crash:{incarnation}",
                        key.workspace.workspace.as_str(),
                        key.session.0
                    ),
                ) {
                    let _ = sink.raise(NotificationIntent {
                        key: nkey,
                        template: NotificationTemplate::SessionRuntimeCrashed,
                        args: NotificationArgs {
                            workspace_label,
                            session_label: label,
                            summary: None,
                            detail_code: None,
                        },
                        severity: NotificationSeverity::Error,
                        disposition: NotificationDisposition::Event,
                        target: NotificationTarget {
                            workspace_id: key.workspace.workspace.clone(),
                            resource: NotificationResource::Session {
                                session_id: key.session.clone(),
                            },
                            focus: None,
                        },
                    });
                }
            }
        }
    }

    pub(in crate::backend) fn resolve_session_notifications(
        &mut self,
        id: &SessionId,
        resolution: NotificationResolution,
    ) {
        let Some(prev) = self.state.interaction.notifications.remove(id) else {
            return;
        };
        let Some(sink) = self.state.services.notification_sink.as_ref() else {
            return;
        };
        let key = SessionKey {
            workspace: self.state.services.workspace.clone(),
            session: id.clone(),
        };
        for request_id in prev.permissions {
            sink.resolve(perm_key(&key, &request_id), resolution);
        }
        if let Some(ext_id) = prev.extension_id {
            sink.resolve(input_key(&key, &ext_id), resolution);
        }
    }

    pub(in crate::backend) fn resolve_all_session_notifications(
        &mut self,
        resolution: NotificationResolution,
    ) {
        let ids: Vec<SessionId> = self
            .state
            .interaction
            .notifications
            .keys()
            .cloned()
            .collect();
        for id in ids {
            self.resolve_session_notifications(&id, resolution);
        }
    }
}
