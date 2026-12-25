//! Agent-neutral live-session names the state machine reads at `crate::runtime`.
#[cfg(test)]
pub(crate) use morino_agent_protocol::{
    AgentCommandError, AgentStatus, AgentStopOutcome, AgentWake,
};
pub(crate) use morino_agent_protocol::{AgentEnvelope, AgentEvent};
