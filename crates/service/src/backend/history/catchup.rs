//! Event-driven history catchup after an observed terminal stream event.

use crate::backend::LocalBackendWorker;
use crate::domain::SessionId;
use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;

impl<A: RuntimeAdapter + 'static> LocalBackendWorker<A> {
    /// Requests one fenced history observation for an ended live message.
    ///
    /// The caller has already routed a terminal stream event. This only reads
    /// the existing resource and runtime leases: it never opens a runtime or
    /// resumes a released generation. A `TimelineItem::Message` is the live
    /// body Pi already delivered through `MessageEnd`; history rows alone are
    /// canonical custody and do not prove a new ended body.
    pub(in crate::backend) fn observe_ended_history(&mut self, id: &SessionId, generation: u64) {
        let Some(resource) = self.state.sessions.sessions.get(id) else {
            return;
        };
        if !resource.ended_message_history_obligation(generation) {
            return;
        }
        let Some(lease) = self.state.services.runtime.lease(id) else {
            return;
        };
        if lease.generation != generation
            || self.state.services.runtime.retirement_started()
            || !self.state.services.runtime.extension_lifecycle_open(id)
        {
            return;
        }
        self.refresh_settings_history(id);
    }
}
