//! ACP client connections backed by the official Agent Client Protocol SDK.

pub mod agent;
mod connection;
mod driver;
mod history;
mod permissions;
mod process;
mod storage;
mod stream;
mod v2;

pub use agent_client_protocol::AcpAgentConfig;
use agent_client_protocol::v1::schema::ToolCallStatus;
pub use connection::{
    AcpConnection, ConfigurationError, ConnectionError, Event, EventWake, SessionOptions,
};
use morino_domain::session::{
    activity::ActivityState,
    subagents::observation::{ObservationInspectRequest, ObservationTarget},
};
pub use stream::{AcpStream, StreamError, StreamEvent, StreamProjection};

/// Bounded subagent inspection message limit for ACP v2 sessions.
pub const MAX_INSPECTION_MESSAGES: usize = v2::subagents::MAX_MESSAGES;

/// Allocate one ACP v2 subagent inspection request without touching a runtime.
pub fn new_subagent_inspection(
    target: ObservationTarget,
    limit: usize,
) -> Result<ObservationInspectRequest, String> {
    v2::subagents::new_inspection_request(target, limit)
}

/// ACP output content does not imply completion. Only the explicit status does.
pub fn tool_state(status: ToolCallStatus) -> ActivityState {
    match status {
        ToolCallStatus::Pending => ActivityState::Queued,
        ToolCallStatus::InProgress => ActivityState::Running,
        ToolCallStatus::Completed => ActivityState::Succeeded,
        ToolCallStatus::Failed => ActivityState::Failed,
        _ => ActivityState::Running,
    }
}
