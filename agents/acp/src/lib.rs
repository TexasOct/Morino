//! ACP client connections backed by the official Agent Client Protocol SDK.

pub mod agent;
mod connection;
mod driver;
mod history;
mod permissions;
mod process;
mod storage;
mod stream;

pub(crate) use agent_client_protocol as protocol;
pub use agent_client_protocol::AcpAgentConfig;
use agent_client_protocol::v1::schema::ToolCallStatus;
pub use connection::{
    AcpConnection, ConfigurationError, ConnectionError, Event, EventWake, SessionOptions,
};
use octarium_domain::session::activity::ActivityState;
pub use stream::{AcpStream, StreamError, StreamEvent, StreamProjection};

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
