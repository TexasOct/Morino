//! Settlement observation and automatic exact-stop admission.
use std::time::Instant;

use octarium_api::requests::RequestPhase;

use crate::backend::LocalBackendWorker;
use crate::domain::RuntimeState;
use crate::domain::SessionId;
use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;
use octarium_domain::session::presentation::ClosePhase;

impl<A: RuntimeAdapter + 'static> LocalBackendWorker<A> {
    pub(in crate::backend) fn settled_now(&self) -> Instant {
        #[cfg(test)]
        if let Some(now) = self.settled_clock {
            return now;
        }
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

    pub(in crate::backend) fn tick_settled_idle(&mut self, now: Instant) {
        let mut ids: Vec<_> = self.state.sessions.ids().cloned().collect();
        // Semantic work invalidates old settlement even while admission is held
        // elsewhere. Neither a quiet observer nor this scan creates a timer.
        for id in &ids {
            let active = self.settled_semantic_work(id);
            self.state.services.runtime.set_active_work(id, active);
        }
        let grace = self.inner.identity.capabilities.lifetime.idle_grace;
        ids.retain(|id| {
            self.state
                .services
                .runtime
                .settled_idle_candidate(id, now, grace)
        });
        if ids.is_empty() {
            return;
        }
        let inner = std::sync::Arc::clone(&self.inner);
        let Ok(admission) = inner.admission.try_lock() else {
            return;
        };
        if admission.retiring
            || admission.retired
            || self.state.services.runtime.retirement_started()
        {
            return;
        }
        // A command may have arrived after run_once. Hold its actual admission
        // fence and defer to the next original request drain without changing
        // this pump's processing count or admitting effects ahead of it.
        let Ok(completions) = inner.command_completions.try_lock() else {
            return;
        };
        if completions.values().any(|completion| {
            completion
                .phase()
                .map_or(true, |phase| phase == RequestPhase::Queued)
        }) {
            return;
        }
        for id in ids {
            let Some(lease) = self.state.services.runtime.lease(&id) else {
                continue;
            };
            let Some(resource) = self.state.sessions.get(&id) else {
                continue;
            };
            if resource.runtime_generation() != Some(lease.generation)
                || lease.service != self.inner.identity.service
                || lease.session.workspace != self.state.services.workspace
                || !matches!(resource.close_phase(), ClosePhase::Open)
                || matches!(resource.runtime_state(), RuntimeState::Crashed { .. })
                || resource.workspace_switch_prepared()
                || self
                    .state
                    .lifecycle
                    .session_closes
                    .values()
                    .any(|preparation| preparation.session == lease.session)
                || self.opening_workspace_prepared(&lease.session.workspace)
            {
                continue;
            }
            // Recheck the semantic owners immediately before service reservation.
            let active = self.settled_semantic_work(&id);
            self.state.services.runtime.set_active_work(&id, active);
            if !active {
                let _ = self.state.services.runtime.try_release_settled(
                    &lease,
                    now,
                    self.inner.identity.capabilities.lifetime.idle_grace,
                );
            }
        }
        drop(completions);
        drop(admission);
    }
}

#[cfg(test)]
mod tests;
