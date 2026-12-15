//! Original registry mutation custody over one authenticated control lane.
//!
//! Preparation is worker-only (it may connect). It does not send a mutation.
//! The consuming execute method can send once; the observation half only probes
//! the original connection's ledger, never a replacement and never a replay.

use std::{path::Path, sync::Arc};

use octarium_api::{
    Command, ServiceId, WorkspaceKey,
    git::GitBranch,
    snapshots::{ProjectAgentSettings, RegistrySnapshot},
};
use octarium_domain::workspace::{ProjectId, ProjectMetadata, WorkspaceDefinition};
use octarium_protocol::RequestId;
use octarium_ui_workspace::registry::RegistryCommand;
use octarium_ui_workspace::registry::RegistryTransport;
use octarium_wire::{
    catalog::WireCommandResult,
    lifecycle::{WireCommandOutcome, WireRetainedOutcome},
};

use super::{ClientControl, RemoteClient, RemoteError};

#[cfg(test)]
mod tests {
    //! Exact original request identity, retained receipts and non-replay on loss.
    use std::sync::{Arc, Mutex, mpsc};

    use octarium_api::{Command, CommandResult, ErrorCode, WorkspaceKey};
    use octarium_protocol::{OperationRequest, Outcome};
    use octarium_wire::{
        WIRE_SCHEMA_VERSION,
        catalog::{OPERATION_REGISTRY_COMMAND, WireCommandResult},
        lifecycle::{
            OPERATION_REQUEST_OUTCOME, WireCommandOutcome, WireRequestOutcomeRequest,
            WireRetainedOutcome,
        },
    };

    use super::*;
    use crate::ipc::fixtures::ScriptedControl;

    fn peer(
        operations: impl Fn(&OperationRequest) -> Option<Outcome> + Send + 'static,
    ) -> ScriptedControl {
        let artifact = octarium_wire::registry::WireClientImport {
            schema: WIRE_SCHEMA_VERSION,
            backend: octarium_wire::ids::WireBackendId {
                value: "settings-import".into(),
            },
            format: octarium_wire::registry::CLIENT_IMPORT_FORMAT.into(),
            bytes: vec![],
        };
        ScriptedControl::with_registry(artifact, operations)
    }

    fn command() -> Command {
        Command::RenameWorkspace {
            workspace: WorkspaceKey {
                backend: octarium_api::BackendId::parse("settings-import").unwrap(),
                workspace: octarium_domain::workspace::WorkspaceId::parse("captured").unwrap(),
            },
            expected_revision: 3,
            name: "Captured name".into(),
        }
    }

    fn completed(value: impl serde::Serialize) -> Outcome {
        Outcome::Completed {
            body: serde_json::to_value(value).unwrap(),
        }
    }

    #[test]
    fn prepare_is_not_send_and_observation_probes_the_exact_original_once() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let captured = calls.clone();
        let peer = peer(move |request| match request.name.as_str() {
            OPERATION_REGISTRY_COMMAND => {
                captured.lock().unwrap().push(request.clone());
                Some(completed(WireCommandResult::Applied { revision: 4 }))
            }
            OPERATION_REQUEST_OUTCOME => {
                let probe: WireRequestOutcomeRequest =
                    serde_json::from_value(request.arguments.clone()).unwrap();
                assert_eq!(probe.sequence, captured.lock().unwrap()[0].id.sequence);
                Some(completed(WireRetainedOutcome::Command {
                    result: WireCommandOutcome::Completed {
                        body: Box::new(WireCommandResult::Applied { revision: 4 }),
                    },
                }))
            }
            _ => None,
        });
        let prepared = peer
            .control
            .prepare_registry_command(&peer.control.daemon_service_id().unwrap(), &command())
            .unwrap();
        let observation = prepared.observation();
        assert!(calls.lock().unwrap().is_empty());
        assert_eq!(observation.id().backend, "settings-import");
        assert_eq!(observation.id().epoch.0, 7);
        assert!(matches!(
            prepared.execute(),
            RegistryCommandOutcome::Completed(result) if matches!(*result, CommandResult::Applied { revision: 4 })
        ));
        assert_eq!(calls.lock().unwrap()[0].id, *observation.id());
        assert!(matches!(
            observation.observe(),
            RegistryCommandOutcome::Completed(result) if matches!(*result, CommandResult::Applied { revision: 4 })
        ));
        assert!(matches!(
            observation.observe(),
            RegistryCommandOutcome::Completed(result) if matches!(*result, CommandResult::Applied { revision: 4 })
        ));
        assert_eq!(
            calls.lock().unwrap().len(),
            1,
            "observation must never replay"
        );
    }

    #[test]
    fn stale_authority_is_refused_before_a_mutation_exists() {
        let calls = Arc::new(Mutex::new(0));
        let captured = calls.clone();
        let peer = peer(move |request| {
            if request.name.as_str() == OPERATION_REGISTRY_COMMAND {
                *captured.lock().unwrap() += 1;
            }
            None
        });
        let mut expected = peer.control.daemon_service_id().unwrap();
        expected.epoch += 1;
        assert!(
            peer.control
                .prepare_registry_command(&expected, &command())
                .is_err()
        );
        assert_eq!(*calls.lock().unwrap(), 0);
    }

    #[test]
    fn lost_original_reply_stays_unknown_and_never_selects_a_replacement_lane() {
        let (entered, received) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let released = Mutex::new(released);
        let count = Arc::new(Mutex::new(0));
        let captured = count.clone();
        let peer = peer(move |request| {
            if request.name.as_str() != OPERATION_REGISTRY_COMMAND {
                return None;
            }
            *captured.lock().unwrap() += 1;
            entered.send(()).unwrap();
            released.lock().unwrap().recv().unwrap();
            Some(completed(WireCommandResult::Applied { revision: 4 }))
        });
        let prepared = peer
            .control
            .prepare_registry_command(&peer.control.daemon_service_id().unwrap(), &command())
            .unwrap();
        let observation = prepared.observation();
        let execute = std::thread::spawn(move || prepared.execute());
        received
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap();
        peer.control
            .client()
            .disconnect("reply lost after server entered");
        release.send(()).unwrap();
        assert!(matches!(
            execute.join().unwrap(),
            RegistryCommandOutcome::Unknown(_)
        ));
        assert!(matches!(
            observation.observe(),
            RegistryCommandOutcome::Unknown(_)
        ));
        assert_eq!(*count.lock().unwrap(), 1);
    }

    #[test]
    fn retained_failure_and_unknown_are_distinct_and_neither_replays() {
        for (retained, failed) in [
            (
                WireRetainedOutcome::Command {
                    result: WireCommandOutcome::Failed {
                        error: octarium_wire::error::WireBackendError::new(
                            octarium_wire::error::WireErrorCode::StaleRevision,
                            "captured revision changed",
                        ),
                    },
                },
                true,
            ),
            (
                WireRetainedOutcome::Unknown {
                    reason: "original ledger retired".into(),
                },
                false,
            ),
            (WireRetainedOutcome::Expired, false),
            (
                WireRetainedOutcome::Command {
                    result: WireCommandOutcome::Failed {
                        error: octarium_wire::error::WireBackendError::new(
                            octarium_wire::error::WireErrorCode::UnknownOutcome,
                            "acceptance is unknown",
                        ),
                    },
                },
                false,
            ),
        ] {
            let peer = peer(move |request| match request.name.as_str() {
                OPERATION_REGISTRY_COMMAND => Some(Outcome::Unknown {
                    reason: "direct reply unknown".into(),
                }),
                OPERATION_REQUEST_OUTCOME => Some(completed(&retained)),
                _ => None,
            });
            let prepared = peer
                .control
                .prepare_registry_command(&peer.control.daemon_service_id().unwrap(), &command())
                .unwrap();
            let observation = prepared.observation();
            assert!(matches!(
                prepared.execute(),
                RegistryCommandOutcome::Unknown(_)
            ));
            match observation.observe() {
                RegistryCommandOutcome::Failed(error) if failed => {
                    assert_eq!(error.code, ErrorCode::StaleRevision)
                }
                RegistryCommandOutcome::Unknown(_) if !failed => {}
                other => panic!("unexpected retained outcome: {other:?}"),
            }
        }
    }
}

use octarium_ui_workspace::registry::rename::Outcome as RegistryCommandOutcome;

/// Observation authority, including the exact lane/origin and request ID.
#[derive(Clone)]
pub struct RegistryCommandObservation {
    lane: Arc<RemoteClient>,
    id: RequestId,
}

/// An immutable, not-yet-sent command. Intentionally not Clone.
pub struct PreparedRegistryCommand {
    observation: RegistryCommandObservation,
    command: RegistryCommand,
}

impl ClientControl {
    /// Validate and capture before admission. A replaced lane with a new epoch
    /// cannot accept a dialog captured against the previous daemon authority.
    pub fn prepare_registry_command(
        &self,
        expected: &ServiceId,
        command: &Command,
    ) -> Result<PreparedRegistryCommand, RemoteError> {
        let command = RegistryCommand::encode(command)?;
        let lane = self.control_client()?;
        if lane.server().backend_id != expected.backend.as_str()
            || lane.server().epoch.0 != expected.epoch
        {
            return Err(RemoteError::Closed(
                "the captured registry authority was replaced; reopen the command".into(),
            ));
        }
        let id = lane.reserve_request()?;
        Ok(PreparedRegistryCommand {
            observation: RegistryCommandObservation { lane, id },
            command,
        })
    }
}

impl PreparedRegistryCommand {
    /// Retain this before starting the blocking exchange on a background worker.
    pub fn observation(&self) -> RegistryCommandObservation {
        self.observation.clone()
    }

    /// Sends at most once. Dropping the observer does not cancel the mutation.
    pub fn execute(self) -> RegistryCommandOutcome {
        let result = self
            .command
            .call_at(
                &self.observation.lane.requests,
                self.observation.id.sequence,
            )
            .map_err(RemoteError::from);
        decode_execute_outcome(result)
    }

    /// Sends at most once asynchronously. Dropping the observer does not cancel the mutation.
    pub(crate) async fn execute_async(self) -> RegistryCommandOutcome {
        let result = self
            .command
            .call_at_async(
                &self.observation.lane.requests,
                self.observation.id.sequence,
            )
            .await
            .map_err(RemoteError::from);
        decode_execute_outcome(result)
    }
}

fn decode_execute_outcome(
    result: Result<WireCommandResult, RemoteError>,
) -> RegistryCommandOutcome {
    match result {
        Ok(result) => match result.to_api() {
            Ok(result) => RegistryCommandOutcome::Completed(Box::new(result)),
            Err(error) => RegistryCommandOutcome::Unknown(error.to_string()),
        },
        Err(RemoteError::Operation(error))
            if error.code == octarium_api::ErrorCode::UnknownOutcome =>
        {
            RegistryCommandOutcome::Unknown(error.to_string())
        }
        Err(RemoteError::Operation(error)) => RegistryCommandOutcome::Failed(error),
        Err(error) => RegistryCommandOutcome::Unknown(error.to_string()),
    }
}

impl RegistryCommandObservation {
    pub fn id(&self) -> &RequestId {
        &self.id
    }

    /// Blocking observation only. Expiry, EOF and foreign authority never cause
    /// this handle to select another lane or resend the original arguments.
    pub fn observe(&self) -> RegistryCommandOutcome {
        let result = self
            .lane
            .requests
            .retained_outcome(self.id.sequence)
            .map_err(RemoteError::from);
        decode_observe_outcome(result)
    }

    pub(crate) async fn observe_async(&self) -> RegistryCommandOutcome {
        let result = self
            .lane
            .requests
            .retained_outcome_async(self.id.sequence)
            .await
            .map_err(RemoteError::from);
        decode_observe_outcome(result)
    }
}

fn decode_observe_outcome(
    result: Result<WireRetainedOutcome, RemoteError>,
) -> RegistryCommandOutcome {
    match result {
        Ok(WireRetainedOutcome::Command { result }) => match result {
            WireCommandOutcome::Completed { body } => match body.to_api() {
                Ok(result) => RegistryCommandOutcome::Completed(Box::new(result)),
                Err(error) => RegistryCommandOutcome::Unknown(error.to_string()),
            },
            WireCommandOutcome::Failed { error }
                if error.code == octarium_wire::error::WireErrorCode::UnknownOutcome =>
            {
                RegistryCommandOutcome::Unknown(error.detail)
            }
            WireCommandOutcome::Failed { error } => RegistryCommandOutcome::Failed(error.to_api()),
        },
        Ok(WireRetainedOutcome::Pending { .. }) => RegistryCommandOutcome::Pending,
        Ok(WireRetainedOutcome::Unknown { reason }) => RegistryCommandOutcome::Unknown(reason),
        Ok(_) => RegistryCommandOutcome::Unknown(
            "the original registry command receipt is unavailable or has another kind".into(),
        ),
        Err(error) => RegistryCommandOutcome::Unknown(error.to_string()),
    }
}

impl octarium_ui_workspace::registry::rename::OriginalObservation for RegistryCommandObservation {
    async fn inspect(&self) -> RegistryCommandOutcome {
        self.observe_async().await
    }
}

impl octarium_ui_workspace::registry::rename::PreparedRename for PreparedRegistryCommand {
    type Observation = RegistryCommandObservation;

    fn observation(&self) -> Self::Observation {
        Self::observation(self)
    }

    async fn execute(self) -> RegistryCommandOutcome {
        self.execute_async().await
    }
}

impl RegistryTransport for ClientControl {
    fn snapshot(&self, service: &ServiceId) -> Result<RegistrySnapshot, String> {
        self.registry_snapshot_at(service)
            .map_err(|error| error.to_string())
    }

    fn validate_project(
        &self,
        service: &ServiceId,
        root: &Path,
    ) -> Result<ProjectMetadata, String> {
        self.registry_client_at(service)
            .and_then(|lane| lane.validate_project(root))
            .map_err(|error| error.to_string())
    }

    fn register_project(
        &self,
        service: &ServiceId,
        root: &Path,
        metadata: ProjectMetadata,
    ) -> Result<ProjectMetadata, String> {
        self.registry_client_at(service)
            .and_then(|lane| {
                lane.register_project(root, metadata.display_name, metadata.description)
            })
            .map_err(|error| error.to_string())?
            .project
            .to_api()
            .map_err(|error| error.to_string())
    }

    fn register_workspace(
        &self,
        service: &ServiceId,
        definition: &WorkspaceDefinition,
        worktree_base: Option<String>,
    ) -> Result<WorkspaceKey, String> {
        self.register_workspace_at(service, definition, worktree_base)
            .map_err(|error| error.to_string())
    }

    fn draft_settings(
        &self,
        service: &ServiceId,
        project: &Path,
        agent: Option<String>,
    ) -> Result<ProjectAgentSettings, String> {
        self.project_settings_at(service, project, agent)
            .map_err(|error| error.to_string())
    }

    fn project_branches(
        &self,
        service: &ServiceId,
        project: &ProjectId,
    ) -> Result<Vec<GitBranch>, String> {
        self.project_branches_at(service, project)
            .map_err(|error| error.to_string())
    }
}
