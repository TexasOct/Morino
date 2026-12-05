//! A permission lease retains its original connection until release.
use std::sync::Arc;

use octarium_ui_sessions::transport::permission_exchange as permission;
use octarium_wire::lifecycle::{WirePermissionGrant, WirePermissionReleased};

use super::{RemoteClient, RemoteError};

/// A connection-scoped permission interest that releases on drop.
pub struct PermissionLease {
    pub(super) client: Arc<RemoteClient>,
    pub(super) grant: WirePermissionGrant,
    pub(super) released: bool,
}

impl PermissionLease {
    pub fn grant(&self) -> &WirePermissionGrant {
        &self.grant
    }

    /// Release synchronously and report the daemon acknowledgement.
    pub fn release(mut self) -> Result<WirePermissionReleased, RemoteError> {
        self.released = true;
        permission::release(&self.client.requests, self.grant.grant).map_err(RemoteError::from)
    }
}

impl Drop for PermissionLease {
    fn drop(&mut self) {
        if self.released {
            return;
        }
        // Best effort: the daemon also releases every grant owned by this
        // connection when the lane closes.
        let _ = permission::release_without_wait(&self.client.requests, self.grant.grant);
    }
}
