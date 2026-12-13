//! Atomic registry-only reservation. No executor is granted by this module.
use std::collections::HashSet;

use octarium_api::{
    SessionKey, WorkspaceKey,
    workspace::{
        drafts::WorkspaceDraftAgent,
        provisioning::{
            MAX_BACKEND_REGISTRY_BYTES, MAX_WORKSPACE_RESERVATIONS, WorkspaceDispatchArmed,
            WorkspaceReservationRecord, WorkspaceReservationRequest, WorkspaceReservationState,
        },
    },
};
use octarium_domain::workspace::{WorkspaceDefinition, WorkspaceNameProvenance, WorkspaceNaming};

use super::{BackendStateError, BackendStateV4};

impl BackendStateV4 {
    pub(super) fn validate_provisioning(&self) -> Result<(), BackendStateError> {
        if self.provisioning.len() > MAX_WORKSPACE_RESERVATIONS {
            return Err(BackendStateError::ProvisioningCapacity);
        }
        let mut originals = HashSet::new();
        let mut workspaces = HashSet::new();
        let mut sessions = HashSet::new();
        for record in &self.provisioning {
            if record.validate().is_err()
                || record.revision > self.revision
                || record.original.intent.target.backend != self.backend_id
                || !originals.insert((&record.original.client, &record.original.intent.operation))
                || !workspaces.insert(&record.original.workspace)
                || !sessions.insert(&record.original.session)
            {
                return Err(BackendStateError::InvalidProvisioning);
            }
        }
        if self.provisioning_dispatch.len() > self.provisioning.len() {
            return Err(BackendStateError::InvalidProvisioning);
        }
        let mut dispatched = HashSet::new();
        let mut previous_revision = 0;
        for armed in &self.provisioning_dispatch {
            let record = self
                .provisioning
                .iter()
                .find(|record| {
                    record.original.client == armed.client
                        && record.original.intent.operation == armed.operation
                })
                .ok_or(BackendStateError::InvalidProvisioning)?;
            if armed.validate_against(record).is_err()
                || armed.revision > self.revision
                || armed.revision <= previous_revision
                || !dispatched.insert((&armed.client, &armed.operation))
            {
                return Err(BackendStateError::InvalidProvisioning);
            }
            previous_revision = armed.revision;
        }
        if self.provisioning_native_acks.len() > self.provisioning_dispatch.len() {
            return Err(BackendStateError::InvalidProvisioning);
        }
        let mut acknowledged = HashSet::new();
        let mut previous_revision = 0;
        for receipt in &self.provisioning_native_acks {
            let record = self
                .provisioning
                .iter()
                .find(|record| {
                    record.original.client == receipt.armed.client
                        && record.original.intent.operation == receipt.armed.operation
                })
                .ok_or(BackendStateError::InvalidProvisioning)?;
            let armed = self
                .provisioning_dispatch
                .iter()
                .find(|armed| *armed == &receipt.armed)
                .ok_or(BackendStateError::InvalidProvisioning)?;
            if receipt.validate_against(record, armed).is_err()
                || receipt.revision > self.revision
                || receipt.revision <= previous_revision
                || !acknowledged.insert((&receipt.armed.client, &receipt.armed.operation))
            {
                return Err(BackendStateError::InvalidProvisioning);
            }
            previous_revision = receipt.revision;
        }
        // Count the COMPLETE pretty-serialized document without allocating an
        // oversized JSON buffer. Matches the existing atomic writer's encoding.
        struct Budget(usize);
        impl std::io::Write for Budget {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0 = self.0.saturating_add(bytes.len());
                if self.0 > MAX_BACKEND_REGISTRY_BYTES {
                    return Err(std::io::Error::other("backend registry byte budget"));
                }
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        serde_json::to_writer_pretty(Budget(0), self)
            .map_err(|_| BackendStateError::ProvisioningCapacity)?;
        Ok(())
    }

    /// Record already-correlated native evidence. This never grants a send and
    /// deliberately does not require the historical resources still to be live.
    pub(crate) fn record_workspace_native_ack(
        &mut self,
        expected: &WorkspaceReservationRecord,
        armed: &WorkspaceDispatchArmed,
        lease: &octarium_api::identity::RuntimeLease,
        opening_incarnation: u64,
        request_id: &str,
    ) -> Result<octarium_api::workspace::provisioning::WorkspaceNativeAckReceipt, BackendStateError>
    {
        self.validate()?;
        if !self.provisioning.iter().any(|record| record == expected)
            || !self.provisioning_dispatch.contains(armed)
            || lease.session != expected.destination
            || lease.service.backend != self.backend_id
        {
            return Err(BackendStateError::ConflictingProvisioning);
        }
        let existing = self.provisioning_native_acks.iter().find(|receipt| {
            receipt.armed.client == armed.client && receipt.armed.operation == armed.operation
        });
        let receipt = octarium_api::workspace::provisioning::WorkspaceNativeAckReceipt {
            armed: armed.clone(),
            backend: lease.service.backend.clone(),
            workspace: lease.session.workspace.workspace.clone(),
            session: lease.session.session.clone(),
            service_epoch: lease.service.epoch,
            generation: lease.generation,
            opening_incarnation,
            request_id: request_id.to_owned(),
            revision: match existing {
                Some(existing) => existing.revision,
                None => self
                    .revision
                    .checked_add(1)
                    .ok_or(BackendStateError::RevisionExhausted)?,
            },
        };
        receipt
            .validate_against(expected, armed)
            .map_err(|_| BackendStateError::InvalidProvisioning)?;
        if let Some(existing) = existing {
            return if existing == &receipt {
                Ok(receipt)
            } else {
                Err(BackendStateError::ConflictingProvisioning)
            };
        }
        self.mutate(|candidate| {
            candidate.provisioning_native_acks.push(receipt.clone());
            Ok(())
        })?;
        Ok(receipt)
    }

    /// Consume the dispatch slot, but return only a transaction-local candidate.
    /// The adapter must persist before constructing the non-reconstructible winner.
    /// An already-armed original is a historical read, even after live removal.
    pub(crate) fn arm_workspace_dispatch(
        &mut self,
        expected: &WorkspaceReservationRecord,
    ) -> Result<(WorkspaceDispatchArmed, bool), BackendStateError> {
        self.validate()?;
        let record = self
            .provisioning
            .iter()
            .find(|record| {
                record.original.client == expected.original.client
                    && record.original.intent.operation == expected.original.intent.operation
            })
            .ok_or(BackendStateError::InvalidProvisioning)?;
        if record != expected {
            return Err(BackendStateError::ConflictingProvisioning);
        }
        if let Some(armed) = self.provisioning_dispatch.iter().find(|armed| {
            armed.client == expected.original.client
                && armed.operation == expected.original.intent.operation
        }) {
            return Ok((armed.clone(), false));
        }
        self.validate_workspace_dispatch_member(record)?;
        let armed = WorkspaceDispatchArmed {
            client: record.original.client.clone(),
            operation: record.original.intent.operation.clone(),
            reservation_revision: record.revision,
            revision: self
                .revision
                .checked_add(1)
                .ok_or(BackendStateError::RevisionExhausted)?,
        };
        self.mutate(|candidate| {
            candidate.provisioning_dispatch.push(armed.clone());
            Ok(())
        })?;
        Ok((armed, true))
    }

    /// Shared live-member fence for slot admission and the final consuming
    /// dispatch operation. Historical marker reads deliberately do not use it.
    pub(crate) fn validate_workspace_dispatch_member(
        &self,
        record: &WorkspaceReservationRecord,
    ) -> Result<(), BackendStateError> {
        let original = &record.original;
        let target = &original.intent.target;
        let workspace = self
            .workspaces
            .get(&original.workspace)
            .ok_or(BackendStateError::MissingWorkspace)?;
        if target.backend != self.backend_id
            || !self.projects.contains_key(&target.project)
            || workspace.project_id != target.project
            || workspace.checkout.is_some() != target.worktree_base.is_some()
            || !workspace.session_ids.contains(&original.session)
            || self.session_owner(&original.session) != Some(&original.workspace)
            || self.session_epochs.get(&original.session) != Some(&record.membership_epoch)
            || self.session_agents.get(&original.session) != Some(&record.effective_agent)
        {
            return Err(BackendStateError::ConflictingProvisioning);
        }
        Ok(())
    }

    /// Caller has already validated trusted side-effect-free host policy.
    pub(crate) fn reserve_workspace_original(
        &mut self,
        request: WorkspaceReservationRequest,
        checkout: Option<std::path::PathBuf>,
    ) -> Result<WorkspaceReservationRecord, BackendStateError> {
        self.validate()?;
        if let Some(record) = self.provisioning.iter().find(|r| {
            r.original.client == request.client
                && r.original.intent.operation == request.intent.operation
        }) {
            return if record.original == request {
                Ok(record.clone())
            } else {
                Err(BackendStateError::ConflictingProvisioning)
            };
        }
        if self.provisioning.len() >= MAX_WORKSPACE_RESERVATIONS {
            return Err(BackendStateError::ProvisioningCapacity);
        }
        request
            .validate()
            .map_err(|_| BackendStateError::InvalidProvisioning)?;
        let WorkspaceDraftAgent::Session { agent } = &request.intent.target.agent else {
            return Err(BackendStateError::InvalidProvisioning);
        };
        if request.intent.target.worktree_base.is_some() != checkout.is_some() {
            return Err(BackendStateError::InvalidProvisioning);
        }
        if request.intent.target.backend != self.backend_id
            || !self.projects.contains_key(&request.intent.target.project)
        {
            return Err(BackendStateError::InvalidProject);
        }
        if self.workspaces.contains_key(&request.workspace)
            || self.session_owner(&request.session).is_some()
            || self.provisioning.iter().any(|r| {
                r.original.workspace == request.workspace || r.original.session == request.session
            })
        {
            return Err(BackendStateError::ConflictingProvisioning);
        }
        let revision = self
            .revision
            .checked_add(1)
            .ok_or(BackendStateError::RevisionExhausted)?;
        let record = WorkspaceReservationRecord {
            destination: SessionKey {
                workspace: WorkspaceKey {
                    backend: self.backend_id.clone(),
                    workspace: request.workspace.clone(),
                },
                session: request.session.clone(),
            },
            state: WorkspaceReservationState::Reserved,
            revision,
            membership_epoch: revision,
            effective_agent: agent.clone(),
            effective_settings: request.intent.target.settings.clone(),
            original: request,
        };
        self.mutate(|candidate| {
            let original = &record.original;
            let project = &original.intent.target.project;
            candidate.require_active_project(project)?;
            let name = candidate
                .available_name(project, None, "New workspace")
                .ok_or(BackendStateError::InvalidWorkspace)?;
            candidate.workspaces.insert(
                original.workspace.clone(),
                WorkspaceDefinition {
                    id: original.workspace.clone(),
                    project_id: project.clone(),
                    checkout,
                    name,
                    session_ids: vec![original.session.clone()],
                },
            );
            candidate.workspace_naming.insert(
                original.workspace.clone(),
                WorkspaceNaming {
                    provenance: WorkspaceNameProvenance::Placeholder,
                    revision,
                    auto_name_settled: false,
                },
            );
            candidate
                .session_agents
                .insert(original.session.clone(), record.effective_agent.clone());
            candidate.provisioning.push(record.clone());
            Ok(())
        })?;
        Ok(record)
    }
}
