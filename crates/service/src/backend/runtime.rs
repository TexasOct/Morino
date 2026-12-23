//! Agent-neutral live-session names the state machine reads at `crate::runtime`.
#[cfg(test)]
pub(crate) use octarium_agent_protocol::{
    AgentCommandError, AgentStatus, AgentStopOutcome, AgentWake,
};
pub(crate) use octarium_agent_protocol::{AgentEnvelope, AgentEvent};
