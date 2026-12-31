//! Optional active subagent transport. Passive facts remain ordinary session
//! events under `SubagentEvents`; absence of this port never suppresses them.
use morino_domain::{
    SessionId,
    session::subagents::{SubagentInspectionRequest, observation::ObservationSteerRequest},
};

use crate::{Receipt, error::AgentCommandError};

/// Preserve the caller's request identity, exact target/epoch and receipt-only
/// uncertainty probe unchanged through discovery and dispatch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubagentAction {
    Refresh,
    Inspect(SubagentInspectionRequest),
    Steer(ObservationSteerRequest),
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SubagentCapabilities {
    pub refresh: bool,
    pub inspect: bool,
    pub steer: bool,
}
impl SubagentCapabilities {
    pub fn supports(&self, action: &SubagentAction) -> bool {
        match action {
            SubagentAction::Refresh => self.refresh,
            SubagentAction::Inspect(SubagentInspectionRequest::Observation(_)) => self.inspect,
            SubagentAction::Steer(_) => self.steer,
        }
    }
}
pub trait SubagentObserver: Send {
    /// Validate without sending or allocating a runtime. Implementations own
    /// their encoding constraints, callers own current target/lease admission.
    fn validate(
        &mut self,
        session: &SessionId,
        action: &SubagentAction,
    ) -> Result<(), AgentCommandError>;
    /// Fresh bounded discovery, correlated by the returned receipt. The reply
    /// carries typed command/subagent capabilities, never caller-parsed JSON.
    fn discover(&mut self, session: &SessionId) -> Result<Receipt, AgentCommandError>;
    fn refresh(&mut self, session: &SessionId) -> Result<Receipt, AgentCommandError>;
    fn inspect(
        &mut self,
        session: &SessionId,
        request: SubagentInspectionRequest,
    ) -> Result<Receipt, AgentCommandError>;
    fn steer(
        &mut self,
        session: &SessionId,
        request: ObservationSteerRequest,
    ) -> Result<Receipt, AgentCommandError>;
    /// Releases any live-push subscription associated with a previously dispatched
    /// `inspect` request ID. Best-effort; adapters without push subscriptions keep
    /// the default no-op.
    fn unsubscribe(&mut self, _session: &SessionId, _request_id: &str) {}
}
