//! Session execution seam: the neutral runtime host and its item types.
//!
//! Scheduling uses the agent-neutral protocol types shared by all transports.

pub mod host;

pub(crate) use octarium_agent_protocol::{
    AgentCommandError, AgentEnvelope, AgentEvent, AgentStatus, AgentStopOutcome, AgentWake,
};
