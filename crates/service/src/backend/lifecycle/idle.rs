//! Settlement observation for active session work.
use std::time::Instant;

use crate::backend::LocalBackendWorker;
use crate::domain::SessionId;
use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;

impl<A: RuntimeAdapter + 'static> LocalBackendWorker<A> {
    pub(in crate::backend) fn settled_now(&self) -> Instant {
        Instant::now()
    }

    pub(in crate::backend) fn settled_semantic_work(&self, id: &SessionId) -> bool {
        self.state.sessions.get(id).is_none_or(|resource| {
            resource.has_retained_work() || !resource.settings.unsent_reads.is_empty()
        }) || self.state.interaction.native_commands.contains_key(id)
            || self.permission_decision_work(id)
            || self.state.sessions.prompts.contains_key(id)
            || self.state.lifecycle.preparations.owns_session(id)
            || self.state.queue.queue_controls.contains_key(id)
            || self.state.queue.queue_reconciliation.owns_session(id)
            || self
                .state
                .sessions
                .opening
                .snapshot(id)
                .is_some_and(|opening| opening.history_loading)
            || self.state.history.deferred_history_reads.contains_key(id)
            || self.state.history.history_refresh.contains(id)
            || self.state.history.history_recovery.contains(id)
    }

    pub(in crate::backend) fn note_applied_settlement(
        &mut self,
        id: &SessionId,
        generation: u64,
        settled: bool,
        now: Instant,
    ) {
        let Some(lease) = self.state.services.runtime.lease(id) else {
            return;
        };
        if lease.generation != generation
            || self
                .state
                .sessions
                .sessions
                .get(id)
                .is_none_or(|resource| resource.runtime_generation() != Some(generation))
        {
            return;
        }
        let active = self.settled_semantic_work(id);
        self.state.services.runtime.set_active_work(id, active);
        if settled
            && !active
            && self
                .state
                .sessions
                .sessions
                .get(id)
                .is_some_and(|resource| resource.has_observed_parent_settlement())
        {
            let _ = self.state.services.runtime.note_settled(&lease, now);
        }
    }
}
