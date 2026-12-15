use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;
use octarium_api::{identity::RequestId, requests::RetainedOutcome};

mod history;
mod interaction;
mod lifecycle;
mod outcomes;
mod queue;
mod services;
mod sessions;
mod terminal;

pub(in crate::backend) use history::HistoryState;
pub(in crate::backend) use interaction::InteractionState;
pub(in crate::backend) use lifecycle::LifecycleState;
pub(crate) use lifecycle::{SessionClosePreparation, WorkspaceReleasePreparation};
pub(in crate::backend) use outcomes::OutcomesState;
pub(in crate::backend) use queue::QueueState;
pub(in crate::backend) use services::ServicesState;
pub(in crate::backend) use sessions::SessionsState;
pub(in crate::backend) use terminal::TerminalState;

/// Mutable authoritative state, owned exclusively by the worker thread. Each
/// field is a cohesive sub-state; no module outside `backend` can reach the
/// maps directly.
pub(crate) struct BackendState<A: RuntimeAdapter + 'static> {
    pub(in crate::backend) services: ServicesState<A>,
    pub(in crate::backend) sessions: SessionsState,
    pub(in crate::backend) lifecycle: LifecycleState,
    pub(in crate::backend) queue: QueueState,
    pub(in crate::backend) history: HistoryState,
    pub(in crate::backend) interaction: InteractionState,
    pub(in crate::backend) outcomes: OutcomesState,
    pub(in crate::backend) terminal: TerminalState,
}

impl<A: RuntimeAdapter + 'static> BackendState<A> {
    pub(super) fn retain(&mut self, id: RequestId, outcome: RetainedOutcome) {
        self.outcomes.retain(id, outcome);
    }
}
