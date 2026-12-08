//! Captured runtime/source identity for one accepted history read.
//!
//! The fence owns only cheap identity markers: the exact runtime lease, the
//! retained resource owner, and the history-source marker. It synthesizes no
//! IDs, serializes nothing, and holds no runtime authority.

use octarium_api::{BackendError, ErrorCode, identity::RuntimeLease};

use crate::LocalBackendWorker;
use crate::domain::SessionId;
use crate::sessions::resource::HistorySource;
use crate::sessions::resource::RetainedOwner;
use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;

/// Exact admission identity captured before a history command is sent.
pub(in crate::backend) struct HistoryReadSource {
    pub(in crate::backend) lease: RuntimeLease,
    pub(in crate::backend) owner: RetainedOwner,
    pub(in crate::backend) source: HistorySource,
}

impl<A: RuntimeAdapter + 'static> LocalBackendWorker<A> {
    /// Captures the current runtime lease and retained resource identity.
    /// Admission validity is checked separately by the shared fence.
    pub(in crate::backend) fn capture_history_read_source(
        &self,
        id: &SessionId,
    ) -> Result<HistoryReadSource, BackendError> {
        let lease = self.state.services.runtime.lease(id).ok_or_else(|| {
            BackendError::new(
                ErrorCode::NotRunning,
                "Agent runtime ended before history read",
            )
        })?;
        let resource = self.state.sessions.sessions.get(id).ok_or_else(|| {
            BackendError::new(ErrorCode::NotOpen, "Session ended before history read")
        })?;
        Ok(HistoryReadSource {
            lease,
            owner: resource.retained_owner(),
            source: resource.history_source(),
        })
    }

    /// Shared fence for the initial send, deferred retry and receipt
    /// completion. A resource that is merely starting is still admitted.
    pub(in crate::backend) fn history_read_source_is_current(
        &self,
        id: &SessionId,
        captured: &HistoryReadSource,
    ) -> bool {
        captured.lease.session.session == *id
            && self
                .state
                .services
                .runtime
                .validate_lease(&captured.lease)
                .is_ok()
            && self.state.services.runtime.extension_lifecycle_open(id)
            && !self.state.services.runtime.retirement_started()
            && self.state.sessions.get(id).is_some_and(|resource| {
                resource.read_scope_is_current(
                    captured.lease.generation,
                    &captured.owner,
                    &captured.source,
                )
            })
    }

    /// Stores the captured identity only after the runtime accepted the
    /// command under `request`.
    pub(in crate::backend) fn record_accepted_history_read(
        &mut self,
        id: &SessionId,
        request: &str,
        captured: HistoryReadSource,
    ) {
        self.state
            .history
            .accepted_history_reads
            .entry(id.clone())
            .or_default()
            .insert(request.to_owned(), captured);
    }

    /// Consumes the exact scope for a correlated history response and reports
    /// whether the captured source still matches. Invalid or missing scope
    /// fails closed and drops stale history obligations without running them.
    pub(in crate::backend) fn complete_history_read_source(
        &mut self,
        id: &SessionId,
        generation: u64,
        request: &str,
    ) -> bool {
        let captured = self
            .state
            .history
            .accepted_history_reads
            .get_mut(id)
            .and_then(|reads| reads.remove(request));
        if self
            .state
            .history
            .accepted_history_reads
            .get(id)
            .is_some_and(|reads| reads.is_empty())
        {
            self.state.history.accepted_history_reads.remove(id);
        }
        let valid = captured.as_ref().is_some_and(|captured| {
            captured.lease.generation == generation
                && self.history_read_source_is_current(id, captured)
        });
        if !valid {
            // Dropping the coalesced bits is fail-closed; it never arms a
            // replacement read, recovery or idle rearm.
            self.state.history.history_refresh.remove(id);
            self.state.history.history_recovery.remove(id);
        }
        valid
    }
}
