//! Workspace subscription resource filtering and `BackendEvent` -> wire encoding.
use octarium_api::{events::BackendEvent, snapshots::BackendSnapshot};
use octarium_wire::{
    MIN_WIRE_SCHEMA_VERSION, WIRE_SCHEMA_VERSION,
    catalog::WireRegistrySnapshot,
    error::{WireBackendError, WireErrorCode},
    ids::{WireServiceId, WireSessionKey, WireTerminalAgentSnapshot, WireWorkspaceKey},
    lifecycle::{
        WireSubscribeRequest, WireSubscribeResult, WireSubscriptionEventBody, WireSubscriptionMode,
        WireSubscriptionResource, WireSubscriptionSnapshot,
    },
};

use super::patch::SubscriptionPatchState;

pub(super) fn encode_bootstrap(
    snapshot: &BackendSnapshot,
    payload: &WireSubscribeRequest,
) -> Result<(SubscriptionPatchState, WireSubscribeResult), WireBackendError> {
    let terminal_agents = snapshot
        .terminal_agents
        .iter()
        .map(|agent| WireTerminalAgentSnapshot::from_api(agent))
        .collect::<Result<Vec<_>, _>>()?;

    let mut queue_recoveries = Vec::with_capacity(snapshot.queue_recoveries.len());
    for recovery in &snapshot.queue_recoveries {
        queue_recoveries.push(octarium_wire::session::WireQueueRecoverySnapshot::try_from(
            recovery,
        )?);
    }

    let mut sessions = Vec::with_capacity(snapshot.sessions.len());
    for session in &snapshot.sessions {
        if payload.mode == WireSubscriptionMode::WorkspaceControl
            && !backend_event_requested(
                &payload.resources,
                &BackendEvent::SessionChanged(session.clone()),
            )
        {
            continue;
        }
        let encoded_session = if payload.mode == WireSubscriptionMode::WorkspaceControl {
            octarium_wire::session::WireSessionSnapshot::try_from(&session.workspace_control())?
        } else {
            octarium_wire::session::WireSessionSnapshot::try_from(session.as_ref())?
        };
        sessions.push(encoded_session);
    }

    let wire_snapshot = WireSubscriptionSnapshot {
        subscription: payload.subscription,
        workspace: payload.workspace.clone(),
        service: WireServiceId::from(&snapshot.cursor.service),
        revision: snapshot.cursor.revision,
        registry: WireRegistrySnapshot::from(&snapshot.registry),
        terminal_agents,
        queue_recoveries,
        sessions,
    };
    let updates = if payload.mode == WireSubscriptionMode::WorkspaceControl {
        SubscriptionPatchState::workspace_control(snapshot)
    } else {
        SubscriptionPatchState::new(snapshot)
    };
    Ok((
        updates,
        WireSubscribeResult::Snapshot {
            snapshot: Box::new(wire_snapshot),
        },
    ))
}

pub(super) fn event_requested(
    resources: &[WireSubscriptionResource],
    body: &WireSubscriptionEventBody,
) -> bool {
    match body {
        WireSubscriptionEventBody::MemberObservation { .. }
        | WireSubscriptionEventBody::GitOverviewObservation { .. }
        | WireSubscriptionEventBody::SessionDetailObservation { .. }
        | WireSubscriptionEventBody::SurfaceSnapshot(_)
        | WireSubscriptionEventBody::FileDirectoryChanged { .. }
        | WireSubscriptionEventBody::FileDirectoryPatched { .. } => false,
        WireSubscriptionEventBody::RegistryChanged { .. } => {
            resources.contains(&WireSubscriptionResource::Registry)
        }
        WireSubscriptionEventBody::TerminalAgentsChanged { .. } => {
            resources.contains(&WireSubscriptionResource::TerminalAgents)
        }
        WireSubscriptionEventBody::QueueRecoveriesChanged => {
            resources.contains(&WireSubscriptionResource::QueueRecoveries)
        }
        WireSubscriptionEventBody::SessionChanged { session } => {
            resources.iter().any(|resource| match resource {
                WireSubscriptionResource::Workspace(workspace) => {
                    workspace == &session.key.workspace
                }
                WireSubscriptionResource::Session(key) => key == &session.key,
                _ => false,
            })
        }
        WireSubscriptionEventBody::SessionUpdated { update } => {
            resources.iter().any(|resource| match resource {
                WireSubscriptionResource::Workspace(workspace) => {
                    workspace == &update.key.workspace
                }
                WireSubscriptionResource::Session(key) => key == &update.key,
                _ => false,
            })
        }
        WireSubscriptionEventBody::SessionRemoved { session } => {
            resources.iter().any(|resource| match resource {
                WireSubscriptionResource::Workspace(workspace) => workspace == &session.workspace,
                WireSubscriptionResource::Session(key) => key == session,
                _ => false,
            })
        }
        WireSubscriptionEventBody::SessionReleased { lease } => {
            resources.iter().any(|resource| match resource {
                WireSubscriptionResource::Workspace(workspace) => {
                    workspace == &lease.session.workspace
                }
                WireSubscriptionResource::Session(key) => key == &lease.session,
                _ => false,
            })
        }
        WireSubscriptionEventBody::WorkspaceReleased { workspace } => {
            resources.iter().any(|resource| match resource {
                WireSubscriptionResource::Workspace(key) => key == workspace,
                WireSubscriptionResource::Session(key) => &key.workspace == workspace,
                _ => false,
            })
        }
        WireSubscriptionEventBody::Diagnostic { resource, .. } => {
            diagnostic_requested(resources, resource)
        }
    }
}

/// A diagnostic follows the resource it names: a backend-wide failure reaches
/// every subscription, while workspace, session and file failures reach only
/// the subscriptions whose scope contains that resource.
pub(super) fn diagnostic_requested(
    resources: &[WireSubscriptionResource],
    resource: &octarium_wire::ids::WireResourceKey,
) -> bool {
    match resource {
        octarium_wire::ids::WireResourceKey::Backend { .. } => true,
        octarium_wire::ids::WireResourceKey::Workspace { workspace } => {
            resources.iter().any(|resource| match resource {
                WireSubscriptionResource::Workspace(key) => key == workspace,
                WireSubscriptionResource::Session(key) => &key.workspace == workspace,
                _ => false,
            })
        }
        octarium_wire::ids::WireResourceKey::Session { session } => {
            resources.iter().any(|resource| match resource {
                WireSubscriptionResource::Workspace(key) => key == &session.workspace,
                WireSubscriptionResource::Session(key) => key == session,
                _ => false,
            })
        }
        octarium_wire::ids::WireResourceKey::File { file } => {
            let workspace = octarium_wire::ids::WireResourceKey::Workspace {
                workspace: file.workspace.clone(),
            };
            diagnostic_requested(resources, &workspace)
        }
    }
}

/// The same policy applied before the API event hub enqueues a subscriber's
/// event. A filtered listener never accumulates unrelated churn.
pub(super) fn backend_event_requested(
    resources: &[WireSubscriptionResource],
    event: &BackendEvent,
) -> bool {
    match event {
        BackendEvent::RegistryChanged(_) => resources.contains(&WireSubscriptionResource::Registry),
        BackendEvent::TerminalAgentsChanged(_) => {
            resources.contains(&WireSubscriptionResource::TerminalAgents)
        }
        BackendEvent::QueueRecoveriesChanged => {
            resources.contains(&WireSubscriptionResource::QueueRecoveries)
        }
        BackendEvent::SessionChanged(snapshot) => resources.iter().any(|resource| match resource {
            WireSubscriptionResource::Workspace(workspace) => {
                workspace == &WireWorkspaceKey::from(&snapshot.key.workspace)
            }
            WireSubscriptionResource::Session(key) => key == &WireSessionKey::from(&snapshot.key),
            _ => false,
        }),
        BackendEvent::SessionRemoved(session) => resources.iter().any(|resource| match resource {
            WireSubscriptionResource::Workspace(workspace) => {
                workspace == &WireWorkspaceKey::from(&session.workspace)
            }
            WireSubscriptionResource::Session(key) => key == &WireSessionKey::from(session),
            _ => false,
        }),
        BackendEvent::SessionReleased(lease) => resources.iter().any(|resource| match resource {
            WireSubscriptionResource::Workspace(workspace) => {
                workspace == &WireWorkspaceKey::from(&lease.session.workspace)
            }
            WireSubscriptionResource::Session(key) => key == &WireSessionKey::from(&lease.session),
            _ => false,
        }),
        BackendEvent::WorkspaceReleased(workspace) => {
            resources.iter().any(|resource| match resource {
                WireSubscriptionResource::Workspace(key) => {
                    key == &WireWorkspaceKey::from(workspace)
                }
                WireSubscriptionResource::Session(key) => {
                    key.workspace == WireWorkspaceKey::from(workspace)
                }
                _ => false,
            })
        }
        BackendEvent::Diagnostic { resource, .. } => diagnostic_requested(
            resources,
            &octarium_wire::ids::WireResourceKey::from(resource),
        ),
    }
}

pub(super) fn wire_event(
    event: BackendEvent,
) -> Result<WireSubscriptionEventBody, WireBackendError> {
    Ok(match event {
        BackendEvent::RegistryChanged(registry) => WireSubscriptionEventBody::RegistryChanged {
            registry: WireRegistrySnapshot::from(&registry),
        },
        BackendEvent::TerminalAgentsChanged(agents) => {
            WireSubscriptionEventBody::TerminalAgentsChanged {
                agents: agents
                    .iter()
                    .map(|agent| WireTerminalAgentSnapshot::from_api(agent))
                    .collect::<Result<Vec<_>, _>>()?,
            }
        }
        BackendEvent::QueueRecoveriesChanged => WireSubscriptionEventBody::QueueRecoveriesChanged,
        BackendEvent::SessionChanged(snapshot) => WireSubscriptionEventBody::SessionChanged {
            session: Box::new(octarium_wire::session::WireSessionSnapshot::try_from(
                snapshot.as_ref(),
            )?),
        },
        BackendEvent::SessionRemoved(session) => WireSubscriptionEventBody::SessionRemoved {
            session: WireSessionKey::from(&session),
        },
        BackendEvent::SessionReleased(lease) => WireSubscriptionEventBody::SessionReleased {
            lease: octarium_wire::lifecycle::WireRuntimeLease::from(&lease),
        },
        BackendEvent::WorkspaceReleased(workspace) => {
            WireSubscriptionEventBody::WorkspaceReleased {
                workspace: octarium_wire::ids::WireWorkspaceKey::from(&workspace),
            }
        }
        BackendEvent::Diagnostic { resource, error } => WireSubscriptionEventBody::Diagnostic {
            resource: octarium_wire::ids::WireResourceKey::from(&resource),
            error: octarium_wire::error::WireBackendError::from(&error),
        },
    })
}

pub(super) fn schema_mismatch(schema: u32) -> WireBackendError {
    WireBackendError::new(
        WireErrorCode::Unsupported,
        format!(
            "wire schema {schema} is not served; this daemon speaks {MIN_WIRE_SCHEMA_VERSION}..={WIRE_SCHEMA_VERSION}"
        ),
    )
}
