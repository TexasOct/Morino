//! Composition of one local host process.
//!
//! The host owns what the process owns: [`LocalBackendOwner`], workspace
//! acquisition and admission, execution reservations, rebind and shutdown. It
//! composes the state machine in `octarium-service` and the session cluster in
//! `octarium-sessions` without owning either.

// Temporary internal aliases: none of these has a public facade on the host.
// Moved call sites keep their module spelling (`crate::agents`,
// `crate::persistence`, `crate::sessions`, `crate::runtime`) until the aliases
// disappear with the crate.
pub(crate) use octarium_agents as agents;
use octarium_domain as domain;
#[cfg(test)]
use octarium_pi as pi;
pub(crate) use octarium_service as backend;
pub(crate) use octarium_sessions as sessions;
pub(crate) use octarium_store::{files, persistence, workspaces};
pub(crate) use octarium_telemetry as instrumentation;

/// Agent-neutral session names the moved code spells as `crate::runtime::…`;
/// the vocabulary lives in `octarium-agent-protocol`.
mod runtime {
    #[cfg(test)]
    pub(crate) use octarium_agent_protocol::AgentEvent as RuntimeEventKind;
    pub(crate) use octarium_agent_protocol::{
        AgentCommandError as RuntimeCommandError, AgentEnvelope as RuntimeEvent,
        AgentStatus as RuntimeStatus, AgentStopOutcome as RuntimeStopOutcome,
        AgentWake as EventReadyWake,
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
    SUBSCRIPTION_CAPACITY, TerminalAgentAdmission, TerminalAgentReporter,
    capabilities::desktop as desktop_capabilities,
};
