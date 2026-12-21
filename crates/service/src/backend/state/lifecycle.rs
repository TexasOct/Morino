use std::collections::HashMap;

use octarium_api::{
    BackendError, CommandResult,
    identity::{SessionKey, WorkspaceKey},
};

use crate::backend::queue::completion::CommandCompletion;

/// Close/release preparation tokens and admission capacity. Tokens are
/// service-scoped and never reused across one service lifetime.
pub(in crate::backend) struct LifecycleState {
    pub(in crate::backend) next_preparation: u64,
    pub(in crate::backend) session_closes: HashMap<u64, SessionClosePreparation>,
    pub(in crate::backend) workspace_releases: HashMap<u64, WorkspaceReleasePreparation>,
    pub(in crate::backend) preparations: crate::backend::lifecycle::PreparationAdmission,
    pub(in crate::backend) releases: crate::backend::lifecycle::ReleaseState,
}

impl LifecycleState {
    pub(in crate::backend) fn allocate_token(&mut self) -> u64 {
        self.next_preparation = self.next_preparation.wrapping_add(1).max(1);
        self.next_preparation
    }
}

/// One live product-close preparation. Captured at prepare time and revalidated
/// before the commit acknowledgement, so an intervening exit or replacement
/// generation cannot satisfy a stale token.
pub(crate) struct SessionClosePreparation {
    pub(crate) session: SessionKey,
    pub(crate) generation: Option<u64>,
    pub(in crate::backend) capture: crate::backend::lifecycle::SessionCapture,
    pub(in crate::backend) token: octarium_api::identity::PreparationToken,
    pub(in crate::backend) owner: Option<octarium_api::SessionCloseOwner>,
    pub(in crate::backend) created_at: std::time::Instant,
}

/// One live workspace-release preparation. Captures the exact generation each
/// captured session owned when the release began.
pub(crate) struct WorkspaceReleasePreparation {
    pub(crate) workspace: WorkspaceKey,
    pub(crate) leases: Vec<octarium_api::identity::RuntimeLease>,
    pub(in crate::backend) captures: Vec<crate::backend::lifecycle::SessionCapture>,
    pub(in crate::backend) openings: Vec<octarium_api::commands::PreparedOpening>,
    pub(in crate::backend) registry: octarium_api::commands::CapturedRegistryAuthority,
    pub(in crate::backend) token: octarium_api::identity::PreparationToken,
    pub(in crate::backend) approved: bool,
    pub(in crate::backend) committed: bool,
    pub(in crate::backend) terminal: Option<Result<CommandResult, BackendError>>,
    pub(in crate::backend) observers: Vec<CommandCompletion>,
    pub(in crate::backend) progress: octarium_api::snapshots::ReleaseProgress,
}
