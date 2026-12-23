//! Composition of one local host process.
//!
//! The host owns what the process owns: [`LocalBackendOwner`], workspace
//! acquisition and admission, execution reservations, rebind and shutdown. It
//! composes the state machine in `octarium-service` and the session cluster in
//! `octarium-sessions` without owning either.

pub(crate) use octarium_store::{files, persistence, workspaces};

/// Agent-neutral contracts shared by host modules.
mod runtime {
    #[cfg(test)]
    pub(crate) use octarium_agent_protocol::AgentEvent;
    pub(crate) use octarium_agent_protocol::{
        AgentCommandError, AgentEnvelope, AgentStatus, AgentStopOutcome, AgentWake,
    };
}

mod backend_host;
mod config;
pub mod execution_reservations;

#[cfg(test)]
#[path = "../tests/support/test_support.rs"]
mod test_support;
pub use backend_host::{
    AdoptedSplit, HostBinding, HostError, LocalBackendHost, LocalBackendOwner, OwnerAdmissionToken,
    OwnerShutdownPoll, RuntimeDependencies, RuntimePollJob, WorkspaceAcquirePoll,
    WorkspaceAcquireToken, activate, install_runtime_poll_spawner,
};
pub use config::StartupConfig;
pub use octarium_service::{
    SUBSCRIPTION_CAPACITY, TerminalAgentAdmission, TerminalAgentReporter, capabilities::desktop,
};
