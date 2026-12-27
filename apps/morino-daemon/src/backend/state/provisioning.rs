//! Authenticated workspace-provisioning transport over the durable registry reservation.
use morino_api::workspace::{
    drafts::WorkspaceProvisioningId,
    provisioning::{
        WorkspaceProvisioningClient, WorkspaceReservationRecord, WorkspaceReservationRequest,
    },
};
use morino_sync::PoisonExt;
use morino_wire::{
    error::{WireBackendError, WireErrorCode},
    workspace::provisioning::WorkspaceProvisioningCommand,
};

use super::DaemonState;

/// Shared-token callers share one backend-local provisioning namespace. This is
/// deliberately independent of the socket, token rotation, origin and per-window
/// privacy boundary.
pub(crate) const PROVISIONING_CLIENT: &str = "morino-daemon";

pub(super) mod execution;

impl DaemonState {
    pub(crate) fn provisioning_client(&self) -> WorkspaceProvisioningClient {
        WorkspaceProvisioningClient::parse(PROVISIONING_CLIENT)
            .expect("the daemon provisioning client literal is valid")
    }

    pub(crate) fn answer_provisioning(
        &self,
        command: WorkspaceProvisioningCommand,
    ) -> Result<Option<WorkspaceReservationRecord>, WireBackendError> {
        let current = &self.service;
        match command {
            WorkspaceProvisioningCommand::Reserve { expected, request } => {
                if expected.backend != current.backend {
                    return Err(WireBackendError::new(
                        WireErrorCode::WrongBackend,
                        "provisioning service belongs to another backend",
                    ));
                }
                if expected.epoch != current.epoch {
                    return Err(WireBackendError::new(
                        WireErrorCode::StaleEpoch,
                        "provisioning service epoch is stale; reopen the reservation",
                    ));
                }
                self.reserve_workspace(*request).map(Some)
            }
            WorkspaceProvisioningCommand::Inspect {
                expected,
                operation,
            } => {
                if expected.backend != current.backend {
                    return Err(WireBackendError::new(
                        WireErrorCode::WrongBackend,
                        "provisioning service belongs to another backend",
                    ));
                }
                self.workspace_reservation(&operation)
            }
        }
    }

    fn reserve_workspace(
        &self,
        request: WorkspaceReservationRequest,
    ) -> Result<WorkspaceReservationRecord, WireBackendError> {
        let project = request.intent.target.project.clone();
        // Capture the adapter and trusted policy while the owner is locked; all
        // store reads and the committing mutation happen after it is released.
        let (registry, preflight) = {
            let owner = self.owner.lock_or_recover();
            (
                owner.registry(),
                owner.workspace_reservation_preflight(&project),
            )
        };
        #[cfg(test)]
        let preflight = self
            .provisioning_preflight
            .lock_or_recover()
            .clone()
            .unwrap_or(preflight);

        if let Some(retained) = registry
            .workspace_reservation(&request.client, &request.intent.operation)
            .map_err(|error| WireBackendError::from(&error))?
        {
            if retained.original == request {
                return Ok(retained);
            }
            return Err(WireBackendError::new(
                WireErrorCode::Conflict,
                "the provisioning operation was already retained with different facts",
            ));
        }

        if !registry
            .snapshot()
            .projects
            .iter()
            .any(|project| project.id == request.intent.target.project)
        {
            return Err(WireBackendError::new(
                WireErrorCode::NotFound,
                "the provisioning project is not registered with this backend",
            ));
        }

        // Only the new mutation is fenced. Exact-duplicate and deleted-project
        // reads stay historical while registry removal drains.
        let _admission = self.workspace_operation()?;
        let workspace = request.workspace.clone();
        let mut prepared = None;
        let result = registry.reserve_with_checkout(request, preflight.as_ref(), |base| {
            let checkout = self
                .prepare_checkout(&project, workspace, base.to_owned())
                .map_err(|e| e.to_api())?;
            let path = checkout.path.clone();
            prepared = Some(checkout);
            Ok(path)
        });
        match result {
            Ok((record, created)) => {
                if created {
                    self.surface
                        .on_session_opened(&record.destination, None, true);
                } else if let Some(checkout) = prepared {
                    checkout.discard()?;
                }
                Ok(record)
            }
            Err(error) => {
                if let Some(checkout) = prepared {
                    checkout.rejected(&error)?;
                }
                Err(WireBackendError::from(&error))
            }
        }
    }

    fn workspace_reservation(
        &self,
        operation: &WorkspaceProvisioningId,
    ) -> Result<Option<WorkspaceReservationRecord>, WireBackendError> {
        let registry = self.owner.lock_or_recover().registry();
        registry
            .workspace_reservation(&self.provisioning_client(), operation)
            .map_err(|error| WireBackendError::from(&error))
    }
}

#[cfg(test)]
mod tests;
