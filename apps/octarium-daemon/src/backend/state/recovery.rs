//! Authenticated, connection-owned recovery consumer incarnations.
use octarium_api::{BackendError, ErrorCode, QueueRecoveryOwner, WorkspaceKey};
use octarium_sync::PoisonExt;
use octarium_wire::{
    error::{WireBackendError, WireErrorCode},
    ids::WireWorkspaceKey,
    lifecycle::{WireRecoveryGrant, WireRecoveryReleased},
};

use super::{DaemonState, MAX_GRANTS_PER_CONNECTION, Ordering, RecoveryGrant};

impl DaemonState {
    pub(crate) fn acquire_recovery(
        &self,
        origin: u64,
        workspace: &WorkspaceKey,
    ) -> Result<WireRecoveryGrant, WireBackendError> {
        self.handle(origin, workspace)?;
        let mut grants = self.recovery_grants.lock_or_recover();
        if grants
            .values()
            .filter(|entry| entry.origin == origin)
            .count()
            >= MAX_GRANTS_PER_CONNECTION
        {
            return Err(WireBackendError::new(
                WireErrorCode::Backpressure,
                "too many recovery consumers on this connection",
            ));
        }
        let grant = self.next_recovery_grant.fetch_add(1, Ordering::Relaxed) + 1;
        grants.insert(
            grant,
            RecoveryGrant {
                origin,
                workspace: workspace.clone(),
                owner: QueueRecoveryOwner::default(),
            },
        );
        Ok(WireRecoveryGrant {
            grant,
            workspace: WireWorkspaceKey::from(workspace),
        })
    }

    pub(crate) fn recovery_owner(
        &self,
        origin: u64,
        workspace: &WorkspaceKey,
        grant: Option<u64>,
    ) -> Result<QueueRecoveryOwner, BackendError> {
        self.recovery_grants
            .lock_or_recover()
            .get(&grant.unwrap_or(0))
            .filter(|entry| entry.origin == origin && &entry.workspace == workspace)
            .map(|entry| entry.owner.clone())
            .ok_or_else(|| {
                BackendError::new(
                    ErrorCode::Denied,
                    "this connection has no matching recovery consumer for this workspace",
                )
            })
    }

    pub(crate) fn active_recovery_owner_for_origin(
        &self,
        origin: u64,
        workspace: &WorkspaceKey,
    ) -> Option<QueueRecoveryOwner> {
        self.recovery_grants
            .lock_or_recover()
            .values()
            .find(|entry| {
                entry.origin == origin && &entry.workspace == workspace && !entry.owner.is_revoked()
            })
            .map(|entry| entry.owner.clone())
    }

    pub(crate) fn release_recovery(
        &self,
        origin: u64,
        grant: u64,
    ) -> Result<WireRecoveryReleased, WireBackendError> {
        let mut grants = self.recovery_grants.lock_or_recover();
        if let Some(entry) = grants.get(&grant) {
            if entry.origin != origin {
                return Err(WireBackendError::new(
                    WireErrorCode::Denied,
                    "this recovery consumer belongs to another connection",
                ));
            }
            // A concurrent idempotent release must not ACK before revocation.
            entry.owner.revoke();
        }
        grants.remove(&grant);
        Ok(WireRecoveryReleased { grant })
    }

    pub(super) fn release_recovery_origin(&self, origin: u64) {
        let mut grants = self.recovery_grants.lock_or_recover();
        grants.retain(|_, entry| {
            if entry.origin == origin {
                entry.owner.revoke();
                false
            } else {
                true
            }
        });
    }
}
