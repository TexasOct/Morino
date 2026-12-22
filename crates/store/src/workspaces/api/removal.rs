//! Capture, removal handoff and release authority over a published registry.

use octarium_api::error::{BackendError, ErrorCode};
#[cfg(any(test, feature = "test-support"))]
use octarium_sync::PoisonExt;

use super::{
    CapturedRegistryRemoval, RegistryRemovalFailure, RegistryRemovalReceipt,
    WorkspaceRegistryAdapter, backend_state_error,
};
use crate::persistence::BackendState;

impl WorkspaceRegistryAdapter {
    /// Nonblocking UI capture of the current registry identity. Final durable
    /// removal revalidates this complete authority on the background worker.
    pub fn capture_current_authority(
        &self,
    ) -> Result<octarium_api::commands::CapturedRegistryAuthority, BackendError> {
        let guard = self
            .state
            .try_lock()
            .map_err(|_| BackendError::new(ErrorCode::Busy, "registry capture unavailable"))?;
        Ok(octarium_api::commands::CapturedRegistryAuthority {
            backend_id: guard.state.backend_id.clone(),
            generation: guard.generation.clone(),
            revision: guard.state.revision,
            session_epochs: guard.state.session_epochs.clone(),
            projects: guard.state.projects.clone(),
            workspaces: guard.state.workspaces.clone(),
        })
    }
    /// Keep memory-only captures unavailable until a client writer's durable
    /// membership admission has been published. Lock order matches `mutate`:
    /// adapter first, then split store. Refresh even after partial write failure.
    pub(crate) fn with_client_write<T>(
        &self,
        write: impl FnOnce() -> T,
    ) -> Result<T, BackendError> {
        let mut guard = self.state.lock().map_err(|_| {
            BackendError::new(ErrorCode::WorkerFailed, "registry ownership is poisoned")
        })?;
        let result = write();
        let _write_guard = crate::persistence::SPLIT_STORE_WRITE_LOCK
            .write()
            .map_err(|_| {
                BackendError::new(ErrorCode::WriteFailed, "split-state write lock is poisoned")
            })?;
        let current = self.read_current(&guard.generation)?;
        self.adopt_committed(&mut guard.state, current);
        Ok(result)
    }

    /// Nonblocking, in-memory publication fence for the original application
    /// owner's deferred GUI cleanup. The caller must still match its captured
    /// owner/controller/resources. No disk access or split-store waits here.
    /// Keep the callback short: no client writes, retirement or physical joins.
    pub fn with_removal_receipt<T>(
        &self,
        receipt: &RegistryRemovalReceipt,
        publish: impl FnOnce() -> T,
    ) -> Result<T, BackendError> {
        let guard = self.state.try_lock().map_err(|error| match error {
            std::sync::TryLockError::WouldBlock => {
                BackendError::new(ErrorCode::Busy, "registry publication is contended")
            }
            std::sync::TryLockError::Poisoned(_) => {
                BackendError::new(ErrorCode::WorkerFailed, "registry ownership is poisoned")
            }
        })?;
        if receipt.backend_id != guard.state.backend_id
            || receipt.generation != guard.generation
            || receipt.revision != guard.state.revision
            || receipt.original_revision.checked_add(1) != Some(receipt.revision)
            || receipt
                .removed
                .iter()
                .any(|row| guard.state.workspaces.contains_key(&row.id))
            || receipt
                .project
                .as_ref()
                .is_some_and(|row| guard.state.projects.contains_key(&row.id))
        {
            return Err(BackendError::new(
                ErrorCode::StaleRevision,
                "removed registry publication was replaced",
            ));
        }
        Ok(publish())
    }

    /// Background-only final deletion, after retirement and the exact client
    /// acknowledgment. Both guards cover compare, one write and publication,
    /// never physical retirement or client flushing.
    pub fn remove_captured(
        &self,
        removal: CapturedRegistryRemoval,
    ) -> Result<RegistryRemovalReceipt, RegistryRemovalFailure> {
        let reject = |error| RegistryRemovalFailure {
            error,
            effect_uncertain: false,
        };
        let expired = || {
            BackendError::new(
                ErrorCode::DeadlineExceeded,
                "original registry removal deadline exceeded",
            )
        };
        if std::time::Instant::now() >= removal.deadline {
            return Err(reject(expired()));
        }
        let mut guard = self.state.try_lock().map_err(|error| {
            reject(match error {
                std::sync::TryLockError::WouldBlock => {
                    BackendError::new(ErrorCode::Busy, "registry ownership is contended")
                }
                std::sync::TryLockError::Poisoned(_) => {
                    BackendError::new(ErrorCode::WorkerFailed, "registry ownership is poisoned")
                }
            })
        })?;
        let _write = crate::persistence::SPLIT_STORE_WRITE_LOCK
            .try_write()
            .map_err(|error| {
                reject(match error {
                    std::sync::TryLockError::WouldBlock => {
                        BackendError::new(ErrorCode::Busy, "registry durable mutation is contended")
                    }
                    std::sync::TryLockError::Poisoned(_) => BackendError::new(
                        ErrorCode::WorkerFailed,
                        "split-state write ownership is poisoned",
                    ),
                })
            })?;
        let mut current = self.read_current(&guard.generation).map_err(reject)?;
        let expected = &removal.authority;
        if expected.backend_id != current.backend_id
            || expected.generation != current.generation
            || expected.revision != current.revision
            || expected.projects != current.projects
            || expected.workspaces != current.workspaces
        {
            return Err(reject(BackendError::new(
                ErrorCode::StaleRevision,
                "original registry authority changed",
            )));
        }
        let ids: std::collections::HashSet<_> = removal.workspaces.iter().cloned().collect();
        if ids.len() != removal.workspaces.len()
            || ids.iter().any(|id| !current.workspaces.contains_key(id))
        {
            return Err(reject(BackendError::new(
                ErrorCode::InvalidInput,
                "captured removal scope is invalid",
            )));
        }
        let project = removal
            .project
            .as_ref()
            .map(|id| {
                current.projects.get(id).cloned().ok_or_else(|| {
                    reject(BackendError::new(
                        ErrorCode::InvalidInput,
                        "captured project is absent",
                    ))
                })
            })
            .transpose()?;
        if let Some(project) = &project {
            let members: std::collections::HashSet<_> = current
                .workspaces
                .values()
                .filter(|row| row.project_id == project.id)
                .map(|row| row.id.clone())
                .collect();
            if members != ids {
                return Err(reject(BackendError::new(
                    ErrorCode::InvalidInput,
                    "captured project membership is incomplete",
                )));
            }
        } else if ids.is_empty() {
            return Err(reject(BackendError::new(
                ErrorCode::InvalidInput,
                "empty workspace removal",
            )));
        }
        let removed = removal
            .workspaces
            .iter()
            .map(|id| current.workspaces[id].clone())
            .collect();
        current
            .mutate(|candidate| {
                for id in &ids {
                    candidate.workspaces.remove(id);
                }
                if let Some(project) = &project {
                    candidate.projects.remove(&project.id);
                    candidate.archived_projects.remove(&project.id);
                }
                Ok(())
            })
            .map_err(|error| reject(backend_state_error(error)))?;
        if std::time::Instant::now() >= removal.deadline {
            return Err(reject(expired()));
        }
        self.write_committed(&guard.generation, &current)
            .map_err(|error| RegistryRemovalFailure {
                error: BackendError::new(
                    ErrorCode::WriteFailed,
                    format!("failed to persist captured removal: {error}"),
                ),
                effect_uncertain: true,
            })?;
        let receipt = RegistryRemovalReceipt {
            backend_id: current.backend_id.clone(),
            generation: current.generation.clone(),
            original_revision: expected.revision,
            revision: current.revision,
            removed,
            project,
        };
        self.adopt_committed(&mut guard.state, current);
        Ok(receipt)
    }

    /// Backend/background-only durable observation. Never call from GPUI.
    pub fn capture_release_authority(
        &self,
    ) -> Result<octarium_api::commands::CapturedRegistryAuthority, BackendError> {
        self.with_release_registry(None, |current| {
            Ok(octarium_api::commands::CapturedRegistryAuthority {
                backend_id: current.backend_id.clone(),
                generation: current.generation.clone(),
                revision: current.revision,
                session_epochs: current.session_epochs.clone(),
                projects: current.projects.clone(),
                workspaces: current.workspaces.clone(),
            })
        })
    }

    /// Serialize a short effect-admission boundary against registry mutation.
    /// Caller must not wait for retirement, physical joins or client writes.
    pub fn with_release_authority<T>(
        &self,
        expected: &octarium_api::commands::CapturedRegistryAuthority,
        admit: impl FnOnce() -> Result<T, BackendError>,
    ) -> Result<T, BackendError> {
        self.with_release_registry(Some(expected), |_| admit())
    }

    fn with_release_registry<T>(
        &self,
        expected: Option<&octarium_api::commands::CapturedRegistryAuthority>,
        read: impl FnOnce(&BackendState) -> Result<T, BackendError>,
    ) -> Result<T, BackendError> {
        let guard = self.state.try_lock().map_err(|error| match error {
            std::sync::TryLockError::WouldBlock => {
                BackendError::new(ErrorCode::Busy, "registry ownership is contended")
            }
            std::sync::TryLockError::Poisoned(_) => {
                BackendError::new(ErrorCode::WorkerFailed, "registry ownership is poisoned")
            }
        })?;
        let _write = crate::persistence::SPLIT_STORE_WRITE_LOCK
            .try_read()
            .map_err(|error| match error {
                std::sync::TryLockError::WouldBlock => {
                    BackendError::new(ErrorCode::Busy, "registry durable mutation is contended")
                }
                std::sync::TryLockError::Poisoned(_) => BackendError::new(
                    ErrorCode::WorkerFailed,
                    "split-state write ownership is poisoned",
                ),
            })?;
        let current = self.read_current(&guard.generation)?;
        if let Some(expected) = expected
            && (expected.backend_id != current.backend_id
                || expected.generation != current.generation
                || expected.revision != current.revision
                || expected.projects != current.projects
                || expected.workspaces != current.workspaces)
        {
            return Err(BackendError::new(
                ErrorCode::StaleRevision,
                "original registry authority changed",
            ));
        }
        read(&current)
    }

    /// Integration controls hold the genuine producer mutex. This seam is
    /// absent from normal builds and never manufactures registry readiness.
    #[cfg(any(test, feature = "test-support"))]
    pub fn hold_state_for_test(
        &self,
        ready: std::sync::mpsc::Sender<()>,
        release: std::sync::mpsc::Receiver<()>,
        watchdog: std::time::Duration,
    ) {
        let _guard = self.state.lock_or_recover();
        ready.send(()).unwrap();
        let _ = release.recv_timeout(watchdog);
    }
}
