//! Connection-owned live directory grants and accepted original create custody.
//! The daemon wrappers authenticate acquisition and retain the removal fence;
//! this owner bounds live grants and linearizes admission with scope withdrawal.
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Instant,
};

use octarium_api::{
    BackendError, ErrorCode, ServiceId, WorkspaceKey,
    files::operations::{
        FileOperationAuthority, FileOperationIntent, FileOperationKey, FileOperationRecord,
        FileOperationStatus,
    },
};
use octarium_store::{
    files::{FileCreateGrant, WorkspaceService},
    persistence::FileOperationJournal,
};
use octarium_sync::PoisonExt;

use super::{FileService, State, expire, next, owner_at};

pub(crate) mod wire;

const MAX_ORIGIN_CREATES: usize = 4;
const MAX_CREATES: usize = 64;

/// Process-local token plus evidence, not a serialized filesystem authority.
/// Backend-wide original operation records outlive this connection-owned grant.
#[derive(Clone, Debug)]
pub(crate) struct DirectoryCapture {
    pub grant: u64,
    pub authority: FileOperationAuthority,
}

pub(super) struct Create {
    pub(super) workspace: WorkspaceKey,
    generation: u64,
    grant: FileCreateGrant,
    pub(super) used: Instant,
}

/// A slot remains charged while capture performs filesystem IO, even if its
/// origin withdraws. No origin mutex is held over filesystem capture/execution.
struct Reservation {
    state: Arc<Mutex<State>>,
    id: u64,
}
impl Drop for Reservation {
    fn drop(&mut self) {
        self.state
            .lock_or_recover()
            .loading_creates
            .remove(&self.id);
    }
}

impl FileService {
    pub(in crate::backend) fn capture_create(
        &self,
        origin: u64,
        workspace: &WorkspaceKey,
        service_id: &ServiceId,
        relative: &Path,
        service: impl FnOnce() -> Result<WorkspaceService, BackendError>,
    ) -> Result<DirectoryCapture, BackendError> {
        let (reservation, generation) = self.reserve_create(origin, workspace)?;
        let grant =
            service()?.capture_create_directory(service_id.clone(), workspace.clone(), relative)?;
        let authority = grant.authority().clone();
        let mut state = self.state.lock_or_recover();
        let owner = owner_at(&mut state, origin, workspace, generation).map_err(|_| denied())?;
        owner.creates.insert(
            reservation.id,
            Create {
                workspace: workspace.clone(),
                generation,
                grant,
                used: Instant::now(),
            },
        );
        drop(state);
        let capture = DirectoryCapture {
            grant: reservation.id,
            authority,
        };
        drop(reservation);
        Ok(capture)
    }

    fn reserve_create(
        &self,
        origin: u64,
        workspace: &WorkspaceKey,
    ) -> Result<(Reservation, u64), BackendError> {
        let mut state = self.state.lock_or_recover();
        expire(&mut state);
        let retained: usize = state
            .origins
            .values()
            .map(|owner| owner.creates.len())
            .sum();
        if retained.saturating_add(state.loading_creates.len()) >= MAX_CREATES {
            return Err(busy("daemon directory capture limit reached"));
        }
        let pending = state
            .loading_creates
            .values()
            .filter(|&&id| id == origin)
            .count();
        let owner = state.origins.get(&origin).ok_or_else(denied)?;
        let generation = *owner.scopes.get(workspace).ok_or_else(denied)?;
        if owner.creates.len().saturating_add(pending) >= MAX_ORIGIN_CREATES {
            return Err(busy("connection directory capture limit reached"));
        }
        let id = next(&mut state).map_err(|_| busy("directory capture identity exhausted"))?;
        state.loading_creates.insert(id, origin);
        Ok((
            Reservation {
                state: self.state.clone(),
                id,
            },
            generation,
        ))
    }

    /// Validate the immutable intent while the grant remains live, then consume
    /// exactly that grant. No disk operation happens while the mutex is held.
    /// After this linearization, EOF/release cannot cancel the accepted original.
    pub(in crate::backend) fn admit_create(
        &self,
        origin: u64,
        workspace: &WorkspaceKey,
        id: u64,
        intent: FileOperationIntent,
    ) -> Result<AdmittedCreate, BackendError> {
        let mut state = self.state.lock_or_recover();
        expire(&mut state);
        let owner = state.origins.get_mut(&origin).ok_or_else(denied)?;
        let generation = *owner.scopes.get(workspace).ok_or_else(denied)?;
        let capture = owner
            .creates
            .get(&id)
            .filter(|capture| &capture.workspace == workspace && capture.generation == generation)
            .ok_or_else(denied)?;
        intent.validate()?;
        let expected = capture.grant.intent(
            intent.key.operation.clone(),
            intent.kind,
            intent.name.clone(),
        )?;
        if intent != expected {
            return Err(BackendError::new(
                ErrorCode::Conflict,
                "directory grant differs from the immutable original intent",
            ));
        }
        let capture = owner.creates.remove(&id).expect("validated live capture");
        Ok(AdmittedCreate {
            grant: capture.grant,
            intent,
        })
    }
}

/// Non-cloneable accepted custody. Execution does not borrow origin state; the
/// caller still retains its workspace-removal guard through the durable receipt.
pub(in crate::backend) struct AdmittedCreate {
    grant: FileCreateGrant,
    intent: FileOperationIntent,
}
impl AdmittedCreate {
    pub(in crate::backend) fn execute(
        self,
        journal: &FileOperationJournal,
        service: &ServiceId,
    ) -> Result<FileOperationRecord, BackendError> {
        let lease = journal.prepare(self.intent).map_err(uncertain_write)?;
        let original = lease.record()?.cloned().ok_or_else(|| {
            BackendError::new(
                ErrorCode::UnknownOutcome,
                "original file operation is unavailable",
            )
        })?;
        // Completed/refused/unknown duplicates return their original evidence.
        // Recovered Prepared is query-only: the grant cannot make it fresh.
        if !matches!(original.status, FileOperationStatus::Prepared) {
            return Ok(original);
        }
        self.grant.execute(lease, service)
    }
}

pub(in crate::backend) fn inspect(
    journal: &FileOperationJournal,
    key: &FileOperationKey,
) -> Result<Option<FileOperationRecord>, BackendError> {
    journal
        .inspect(key)
        .map_err(uncertain_write)?
        .record()
        .map(|record| record.cloned())
}
fn denied() -> BackendError {
    BackendError::new(
        ErrorCode::Denied,
        "directory capture is absent, expired or withdrawn",
    )
}
fn busy(detail: &str) -> BackendError {
    BackendError::new(ErrorCode::Busy, detail)
}
fn uncertain_write(error: BackendError) -> BackendError {
    if error.code == ErrorCode::WriteFailed {
        BackendError::new(
            ErrorCode::UnknownOutcome,
            "original file operation receipt is uncertain; inspect the same operation, do not replay",
        )
    } else {
        error
    }
}

#[cfg(test)]
mod tests;
