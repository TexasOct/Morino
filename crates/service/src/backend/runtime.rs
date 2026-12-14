//! Agent-neutral live-session names the state machine reads at `crate::runtime`.
#[cfg(test)]
pub(crate) use octarium_agent_protocol::{
    AgentCommandError as RuntimeCommandError, AgentStatus as RuntimeStatus,
    AgentStopOutcome as RuntimeStopOutcome, AgentWake as EventReadyWake,
};
pub(crate) use octarium_agent_protocol::{
    AgentEnvelope as RuntimeEvent, AgentEvent as RuntimeEventKind,
};
