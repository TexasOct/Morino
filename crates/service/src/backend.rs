//! Local composition of the transport-independent service contract.
//!
//! [`LocalBackend`] is the single local owner behind [`morino_api::Backend`]. It
//! composes the headless session execution service
//! ([`morino_sessions::service::RuntimeService`], B1-E), the contained file adapter
//! ([`crate::files::FileServiceAdapter`], B1-M) and the durable workspace registry
//! adapter ([`crate::workspaces::WorkspaceRegistryAdapter`], B1-M), and it publishes
//! change notifications through one [`morino_api::events::EventHub`].
//!
//! `command`/`query` only admit a bounded request and return a typed
//! [`morino_api::RequestHandle`]; a dedicated worker owns the mutable
//! authoritative state and performs the real work, so no UI frame ever holds a
//! service lock.
//!
//! Contract boundaries deliberately preserved here:
//!
//! - admission is nonblocking; a full or closed queue is a structured error and never an accepted
//!   operation;
//! - dropping a handle does not replay or cancel an admitted operation;
//! - snapshot capture and listener registration share one revision barrier;
//! - request outcomes are retained separately from the event stream.

use morino_agent_protocol::ModelCatalogReader;
use morino_api::{
    Capabilities, CommandResult, Query, QueryResult,
    backend::HistoryPageOwner,
    identity::{BackendId, WorkspaceKey},
    requests::{Completion, RequestHandle},
};

type CommandRequest = RequestHandle<CommandResult>;
pub use terminal::agents::{TerminalAgentAdmission, TerminalAgentReporter};

type OwnedQuery = (Query, Option<HistoryPageOwner>);
type QueryRequest = RequestHandle<QueryResult>;
type QueryCompletion = Completion<QueryResult>;

/// Parameters required to bring a local backend online.
pub struct LocalBackendConfig {
    /// Stable identity persisted once by storage, independent of any endpoint.
    pub backend_id: BackendId,
    /// Workspace scope every resource reference is validated against.
    pub workspace: WorkspaceKey,
    pub capabilities: Capabilities,
    /// Reads the workspace's offline model/thinking catalog without starting Pi.
    /// Production captures [`morino_agent_protocol::AgentCatalog::model_catalog`]; tests
    /// inject a deterministic semantic reader. It never consults a developer SDK store
    /// unless the caller supplies it.
    pub offline_reader: ModelCatalogReader,
}

mod compose;
mod dispatch;
mod handle;
mod history;
mod lifecycle;
mod preview;
mod provisioning;
mod queue;
pub(crate) mod runtime;
mod session;
mod snapshot;
mod state;
mod subagents;
mod summaries;
mod terminal;
mod worker;

pub use handle::{LocalBackend, allocate_service_id, try_allocate_service_id};
pub use provisioning::{ReservedPromptAcceptance, ReservedPromptAccepted};
pub use session::settings::project_settings_controls;
pub use session::{
    SessionNamingReply, SessionNamingRequest, SessionNamingService, SessionTitleObserver,
};
pub use snapshot::session_snapshot;
pub use worker::LocalBackendWorker;

#[cfg(test)]
mod tests;
