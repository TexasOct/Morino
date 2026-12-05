//! Client custody of workspace selection, observations and acquired leases.
use std::{
    collections::HashMap,
    future::Future,
    sync::{Arc, Mutex, Weak},
};

use octarium_api::{ServiceId, WorkspaceKey};
use octarium_sync::PoisonExt;

pub mod members;
pub mod prewarm;
pub mod provisioning;
pub mod registry;
pub mod registry_archive;
pub mod registry_exchange;
pub mod registry_naming;
pub mod registry_rename;
pub mod selection;
pub mod shared_observation;
pub mod subscription;
pub mod workspace_exchange;

/// Identity and liveness reported by an actual acquired lease.
pub trait WorkspaceLease {
    type Error;

    fn key(&self) -> &WorkspaceKey;
    fn daemon_service(&self) -> Result<ServiceId, Self::Error>;
    fn is_invalidated(&self) -> bool;
}

/// A weak index, shared by callers that may already hold the same lease.
/// Index eviction never revokes a lease still held by a feature or operation.
pub struct WorkspaceOwner<W>(Mutex<HashMap<WorkspaceKey, Weak<W>>>);

impl<W> Default for WorkspaceOwner<W> {
    fn default() -> Self {
        Self(Mutex::new(HashMap::new()))
    }
}

impl<W: WorkspaceLease> WorkspaceOwner<W> {
    /// Retain a candidate while the caller resolves its selected backend.
    pub fn select(&self, key: WorkspaceKey) -> Selection<W> {
        let mut leases = self.0.lock_or_recover();
        leases.retain(|_, lease| lease.strong_count() > 0);
        let retained = leases.get(&key).and_then(Weak::upgrade);
        Selection { key, retained }
    }

    /// Check the real source and workspace stream before making the lease reusable.
    pub fn accept_observation(
        &self,
        lease: &Arc<W>,
        key: &WorkspaceKey,
        daemon: &ServiceId,
        service: &ServiceId,
        snapshot: Option<&octarium_api::BackendSnapshot>,
    ) -> Result<(), ObservationError<W::Error>> {
        let actual = lease
            .daemon_service()
            .map_err(|error| ObservationError::Source(SourceError::Lease(error)))?;
        if lease.key() != key || &actual != daemon {
            return Err(ObservationError::Source(SourceError::Changed));
        }
        if let Some(snapshot) = snapshot {
            selection::validate_snapshot(snapshot, service, key)
                .map_err(ObservationError::Snapshot)?;
        }
        self.remember(lease);
        Ok(())
    }

    /// Commit to the weak index only after the caller accepts the acquisition.
    pub fn remember(&self, lease: &Arc<W>) {
        self.0
            .lock_or_recover()
            .insert(lease.key().clone(), Arc::downgrade(lease));
    }

    pub fn try_live(&self, key: &WorkspaceKey) -> Option<Arc<W>> {
        let lease = self.0.try_lock().ok()?.get(key)?.upgrade()?;
        (!lease.is_invalidated()).then_some(lease)
    }

    pub fn live_for_daemon(&self, key: &WorkspaceKey, daemon: &ServiceId) -> Option<Arc<W>> {
        let lease = self.0.lock_or_recover().get(key)?.upgrade()?;
        (!lease.is_invalidated() && lease.daemon_service().as_ref().is_ok_and(|id| id == daemon))
            .then_some(lease)
    }

    pub fn forget(&self, key: &WorkspaceKey) {
        self.0.lock_or_recover().remove(key);
    }

    pub fn prune(&self) {
        self.0
            .lock_or_recover()
            .retain(|_, lease| lease.strong_count() > 0);
    }
}

pub struct Selection<W> {
    key: WorkspaceKey,
    retained: Option<Arc<W>>,
}

pub enum Acquisition<W> {
    Retained(Binding<W>),
    Fresh(WorkspaceOpen),
}

/// Match the exact registered workspace and, for provisioned destinations,
/// its original project before acquiring the lease.
pub fn resolve_root(
    registry: &octarium_api::snapshots::RegistrySnapshot,
    key: &WorkspaceKey,
    project: Option<&octarium_domain::workspace::ProjectId>,
) -> Result<std::path::PathBuf, octarium_api::BackendError> {
    use octarium_api::{BackendError, ErrorCode};

    let definition = registry
        .workspaces
        .iter()
        .find(|definition| definition.id == key.workspace)
        .ok_or_else(|| {
            BackendError::new(
                ErrorCode::NotFound,
                "workspace is not registered on this daemon",
            )
        })?;
    if project.is_some_and(|project| project != &definition.project_id) {
        return Err(BackendError::new(
            ErrorCode::Conflict,
            "workspace destination project changed",
        ));
    }
    Ok(definition.root().to_path_buf())
}

impl<W> Selection<W> {
    pub fn fresh_from(self, daemon: ServiceId) -> WorkspaceOpen {
        WorkspaceOpen {
            key: self.key,
            daemon,
        }
    }
}

impl<W: WorkspaceLease> Selection<W> {
    pub fn from_daemon(self, daemon: ServiceId, fresh: bool) -> Result<Acquisition<W>, W::Error> {
        let source = WorkspaceOpen {
            key: self.key,
            daemon,
        };
        if !fresh
            && let Some(lease) = self.retained
            && !lease.is_invalidated()
            && lease.daemon_service()? == source.daemon
        {
            return Ok(Acquisition::Retained(Binding { source, lease }));
        }
        Ok(Acquisition::Fresh(source))
    }
}

/// A fresh open must use the already selected backend, never current UI state.
/// Opening does not publish or index the result.
pub struct WorkspaceOpen {
    key: WorkspaceKey,
    daemon: ServiceId,
}

impl WorkspaceOpen {
    pub async fn acquire<W, F>(
        self,
        open: impl FnOnce(WorkspaceKey) -> F,
    ) -> Result<Binding<W>, W::Error>
    where
        W: WorkspaceLease,
        F: Future<Output = Result<W, W::Error>>,
    {
        self.acquire_arc(|key| async move { open(key).await.map(Arc::new) })
            .await
    }

    pub async fn acquire_arc<W, F>(
        self,
        open: impl FnOnce(WorkspaceKey) -> F,
    ) -> Result<Binding<W>, W::Error>
    where
        W: WorkspaceLease,
        F: Future<Output = Result<Arc<W>, W::Error>>,
    {
        let lease = open(self.key.clone()).await?;
        Ok(Binding {
            source: self,
            lease,
        })
    }
}

/// Candidate for attachment. Dropping it releases its share of the real lease.
pub struct Binding<W> {
    source: WorkspaceOpen,
    lease: Arc<W>,
}

pub enum SourceError<E> {
    Lease(E),
    Changed,
}

pub enum ObservationError<E> {
    Source(SourceError<E>),
    Snapshot(String),
}

impl<W: WorkspaceLease> Binding<W> {
    pub fn validate(self) -> Result<(Arc<W>, ServiceId), SourceError<W::Error>> {
        let daemon = self.lease.daemon_service().map_err(SourceError::Lease)?;
        if self.lease.key() != &self.source.key || daemon != self.source.daemon {
            return Err(SourceError::Changed);
        }
        Ok((self.lease, daemon))
    }
}

#[cfg(test)]
mod tests;
