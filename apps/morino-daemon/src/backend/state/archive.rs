//! Durable workspace archive transitions under the daemon admission fence.
use std::{
    thread,
    time::{Duration, Instant},
};

use morino_api::{BackendHandle, Query, QueryResult, WorkspaceKey};
use morino_domain::workspace::ProjectId;
use morino_host::OwnerShutdownPoll;
use morino_sync::PoisonExt;
use morino_wire::{
    WIRE_SCHEMA_VERSION,
    catalog::WireRegistryVersion,
    error::{WireBackendError, WireErrorCode},
    ids::WireServiceId,
    registry::{
        WireSetHostName, WireSetProjectArchived, WireSetWorkspaceArchived, WireWorkspaceArchives,
    },
};

use super::{DaemonState, RETIREMENT_TIMEOUT, workspace_fenced};

impl DaemonState {
    pub fn host_name(&self) -> Option<String> {
        self.member_registry().host_name()
    }

    pub fn set_host_name(&self, request: WireSetHostName) -> Result<(), WireBackendError> {
        self.check_host_service(request.schema, &request.service)?;
        self.member_registry()
            .set_host_name(
                &request.version.generation,
                request.version.revision,
                request.name,
            )
            .map_err(|error| WireBackendError::from(&error))
    }

    pub(crate) fn check_host_service(
        &self,
        schema: u32,
        service: &WireServiceId,
    ) -> Result<(), WireBackendError> {
        if !morino_wire::schema_is_supported(schema) {
            return Err(WireBackendError::unsupported(
                "unsupported host management schema",
            ));
        }
        let service = service.to_api()?;
        if service.backend != self.service.backend {
            return Err(WireBackendError::new(
                WireErrorCode::WrongBackend,
                "settings belong to another host",
            ));
        }
        if service != self.service {
            return Err(WireBackendError::new(
                WireErrorCode::StaleService,
                "host connection changed",
            ));
        }
        Ok(())
    }

    pub fn set_project_archived(
        &self,
        request: WireSetProjectArchived,
    ) -> Result<(), WireBackendError> {
        self.check_host_service(request.schema, &request.service)?;
        let project = ProjectId::from_persisted_path(request.project.as_path())
            .map_err(|_| WireBackendError::invalid("invalid project identity"))?;
        // Serialize with admitted workspace commands and managed checkout creation.
        let _admission = self
            .workspace_admission
            .try_write()
            .map_err(|_| workspace_fenced())?;
        self.member_registry()
            .set_project_archived(
                &project,
                &request.version.generation,
                request.version.revision,
                request.archived,
            )
            .map_err(|error| WireBackendError::from(&error))
    }

    pub fn workspace_archives(&self) -> WireWorkspaceArchives {
        let registry = self.owner.lock_or_recover().registry();
        let (generation, revision, mut rows) = registry.archived_workspaces();
        rows.sort_by(|a, b| {
            a.name
                .cmp(&b.name)
                .then_with(|| a.id.as_str().cmp(b.id.as_str()))
        });
        WireWorkspaceArchives {
            schema: WIRE_SCHEMA_VERSION,
            version: WireRegistryVersion {
                generation,
                revision,
            },
            workspaces: rows.iter().map(Into::into).collect(),
        }
    }

    pub fn set_workspace_archived(
        &self,
        origin: u64,
        request: WireSetWorkspaceArchived,
    ) -> Result<(), WireBackendError> {
        if !morino_wire::schema_is_supported(request.schema) {
            return Err(WireBackendError::invalid("unsupported archive schema"));
        }
        let workspace = request.workspace.to_api()?;
        if workspace.backend != self.service.backend {
            return Err(WireBackendError::new(
                WireErrorCode::WrongBackend,
                "workspace belongs to a different daemon",
            ));
        }
        if request.service.to_api()? != self.service {
            return Err(WireBackendError::new(
                WireErrorCode::StaleService,
                "archive belongs to a previous daemon service",
            ));
        }
        // A normal observer can be between query admission and dispatch. Wait
        // briefly before checking preconditions, without replaying a mutation
        // or waiting indefinitely for a long-running operation.
        let admission_deadline = Instant::now() + Duration::from_millis(250);
        let _admission = loop {
            match self.workspace_admission.try_write() {
                Ok(guard) => break guard,
                Err(_) if Instant::now() < admission_deadline => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => {
                    return Err(busy(
                        "Workspace operations are still in progress; try again",
                    ));
                }
            }
        };
        let registry = self.owner.lock_or_recover().registry();
        let (generation, revision, archived) = registry.archived_workspaces();
        if generation != request.version.generation || revision != request.version.revision {
            return Err(WireBackendError::new(
                WireErrorCode::StaleRevision,
                "The workspace registry changed; refresh and try again",
            ));
        }
        let was_archived = archived.iter().any(|row| row.id == workspace.workspace);
        if request.archived == was_archived {
            return Err(WireBackendError::new(
                WireErrorCode::Rejected,
                "The workspace archive state has already changed",
            ));
        }
        if request.archived {
            if registry.registered(&workspace.workspace).is_none() {
                return Err(WireBackendError::new(
                    WireErrorCode::NotFound,
                    "Workspace not found",
                ));
            }
            self.drain_workspace_for_archive(
                Some(origin),
                &workspace,
                Instant::now() + RETIREMENT_TIMEOUT,
            )?;
        }
        registry
            .set_workspace_archived(
                &workspace.workspace,
                &generation,
                revision,
                request.archived,
            )
            .map_err(|e| WireBackendError::from(&e))
    }

    pub(crate) fn set_workspace_archived_internal(
        &self,
        workspace: &WorkspaceKey,
        archived: bool,
    ) -> Result<(), WireBackendError> {
        if workspace.backend != self.service.backend {
            return Err(WireBackendError::new(
                WireErrorCode::WrongBackend,
                "workspace belongs to a different daemon",
            ));
        }
        let admission_deadline = Instant::now() + Duration::from_millis(250);
        let _admission = loop {
            match self.workspace_admission.try_write() {
                Ok(guard) => break guard,
                Err(_) if Instant::now() < admission_deadline => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => {
                    return Err(busy(
                        "Workspace operations are still in progress; try again",
                    ));
                }
            }
        };
        let registry = self.owner.lock_or_recover().registry();
        let (generation, revision, archived_rows) = registry.archived_workspaces();
        let was_archived = archived_rows
            .iter()
            .any(|row| row.id == workspace.workspace);
        if archived == was_archived {
            return Err(WireBackendError::new(
                WireErrorCode::Rejected,
                "The workspace archive state has already changed",
            ));
        }
        if archived {
            if registry.registered(&workspace.workspace).is_none() {
                return Err(WireBackendError::new(
                    WireErrorCode::NotFound,
                    "Workspace not found",
                ));
            }
            self.drain_workspace_for_archive(None, workspace, Instant::now() + RETIREMENT_TIMEOUT)?;
        }
        registry
            .set_workspace_archived(&workspace.workspace, &generation, revision, archived)
            .map_err(|e| WireBackendError::from(&e))
    }

    pub(super) fn drain_workspace_for_archive(
        &self,
        origin: Option<u64>,
        workspace: &WorkspaceKey,
        deadline: Instant,
    ) -> Result<(), WireBackendError> {
        if self
            .tickets
            .lock_or_recover()
            .values()
            .any(|ticket| &ticket.workspace == workspace)
            || self
                .provisioning_holds
                .lock_or_recover()
                .contains(workspace)
        {
            return Err(busy("Workspace is still opening or provisioning"));
        }
        if self.pty.has_workspace_terminals(workspace) {
            return Err(busy("Close the workspace terminals before archiving"));
        }
        let slot = {
            let slots = self.workspaces.lock_or_recover();
            if let Some(slot) = slots.get(workspace) {
                if slot.active_file_creates != 0
                    || slot
                        .owners
                        .keys()
                        .any(|owner| origin.is_none_or(|allowed| *owner != allowed))
                {
                    return Err(busy(
                        "Workspace still has another observer or a pending file operation",
                    ));
                }
                Some((slot.token.clone(), slot.handle.clone()))
            } else {
                None
            }
        };
        if let Some((token, handle)) = slot {
            let pending = handle
                .query(Query::CheckWorkspaceArchive)
                .map_err(|e| WireBackendError::from(&e))?;
            if !matches!(
                super::removal::wait(pending, deadline)?,
                QueryResult::WorkspaceArchiveReady
            ) {
                return Err(busy("Workspace has not settled"));
            }
            release_idle_sessions(&handle, workspace, deadline)?;
            self.owner
                .lock_or_recover()
                .begin_workspace_retirement(&token, deadline)
                .map_err(|e| WireBackendError::from(&e))?;
            self.outputs.retire(workspace);
            self.git.retire(workspace);
            self.files.retire(workspace);
            loop {
                let poll = self
                    .owner
                    .lock_or_recover()
                    .poll_workspace_retirement(&token)
                    .map_err(|e| WireBackendError::from(&e))?;
                match poll {
                    OwnerShutdownPoll::Complete => break,
                    OwnerShutdownPoll::Failed(e) => return Err(WireBackendError::from(&e)),
                    OwnerShutdownPoll::Pending if Instant::now() < deadline => {
                        thread::sleep(Duration::from_millis(5))
                    }
                    OwnerShutdownPoll::Pending => {
                        return Err(WireBackendError::new(
                            WireErrorCode::DeadlineExceeded,
                            "Workspace retirement did not settle",
                        ));
                    }
                }
            }
            self.owner
                .lock_or_recover()
                .forget_retired_workspace(&token)
                .map_err(|e| WireBackendError::from(&e))?;
            self.workspaces.lock_or_recover().remove(workspace);
        }
        self.files.drain_workspace(workspace, deadline)?;
        self.git.drain_workspace(workspace, deadline)?;
        self.pty.drain_workspace(workspace, deadline)
    }
}

fn release_idle_sessions(
    handle: &BackendHandle,
    workspace: &WorkspaceKey,
    deadline: Instant,
) -> Result<(), WireBackendError> {
    use morino_api::{Command, CommandResult};
    let run = |command| {
        let pending = handle
            .command(command)
            .map_err(|e| WireBackendError::from(&e))?;
        super::removal::wait(pending, deadline)
    };
    let CommandResult::Prepared(proof) = run(Command::PrepareWorkspaceReleaseBy {
        workspace: workspace.clone(),
        admission_deadline: deadline,
    })?
    else {
        return Err(busy("Workspace release was not prepared"));
    };
    if let Err(error) = run(Command::ApproveWorkspaceRelease {
        token: proof.token.clone(),
        leases: proof.leases.clone(),
    }) {
        let _ = handle.command(Command::CancelWorkspaceRelease { token: proof.token });
        return Err(error);
    }
    if let Err(error) = run(Command::CommitWorkspaceRelease {
        token: proof.token.clone(),
    }) {
        let _ = handle.command(Command::CancelWorkspaceRelease { token: proof.token });
        return Err(error);
    }
    loop {
        let pending = handle
            .query(Query::WorkspaceReleaseProgress {
                token: proof.token.clone(),
            })
            .map_err(|e| WireBackendError::from(&e))?;
        match super::removal::wait(pending, deadline)? {
            QueryResult::ReleaseProgress(progress) if !progress.failures.is_empty() => {
                return Err(WireBackendError::from(&progress.failures[0]));
            }
            QueryResult::ReleaseProgress(progress)
                if progress.pending.is_empty() && progress.released == proof.leases =>
            {
                return Ok(());
            }
            _ if Instant::now() < deadline => thread::sleep(Duration::from_millis(5)),
            _ => return Err(busy("Workspace session release did not settle")),
        }
    }
}

fn busy(reason: &str) -> WireBackendError {
    WireBackendError::new(WireErrorCode::Busy, reason)
}
