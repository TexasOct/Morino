//! Immutable identity snapshot for one composed workspace host.
use std::sync::atomic::{AtomicU64, Ordering};

use octarium_api::{BackendId, ServiceId, WorkspaceKey};

use super::{HostError, LocalBackendHost};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostBinding {
    owner: u64,
    revision: u64,
    backend: BackendId,
    workspace: Option<WorkspaceKey>,
    service: Option<ServiceId>,
}

impl HostBinding {
    pub fn backend(&self) -> &BackendId {
        &self.backend
    }
    pub fn workspace(&self) -> Option<&WorkspaceKey> {
        self.workspace.as_ref()
    }
    pub fn service(&self) -> Option<&ServiceId> {
        self.service.as_ref()
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
}

pub(super) fn allocate_owner() -> Result<u64, HostError> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut current = COUNTER.load(Ordering::SeqCst);
    loop {
        let next = current
            .checked_add(1)
            .ok_or_else(|| HostError::Backend("host binding identity exhausted".into()))?;
        match COUNTER.compare_exchange(current, next, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return Ok(next),
            Err(actual) => current = actual,
        }
    }
}

impl LocalBackendHost {
    pub fn binding(&self) -> HostBinding {
        HostBinding {
            owner: self.owner,
            revision: self.revision,
            backend: self.backend_id.clone(),
            workspace: self.workspace.clone(),
            service: self.service_id(),
        }
    }
}
