//! Local composition of the transport-independent service contract.
//!
//! [`LocalBackend`] is the single local owner behind [`octarium_api::Backend`]. It
//! composes the headless session execution service ([`RuntimeService`], B1-E),
//! the contained file adapter ([`FileServiceAdapter`], B1-M) and the durable
//! workspace registry adapter ([`WorkspaceRegistryAdapter`], B1-M), and it
//! publishes change notifications through one [`EventHub`].
//!
//! `command`/`query` only admit a bounded request and return a typed
//! [`octarium_api::RequestHandle`]; a dedicated worker owns the mutable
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

#[cfg(test)]
use std::path::PathBuf;
use std::{
    collections::{HashMap, VecDeque},
    num::NonZeroUsize,
    sync::{Arc, Mutex, PoisonError, atomic::AtomicU64},
};

use octarium_api::{
    Backend, BackendError, BackendHandle, BackendSnapshot, Capabilities, Command, CommandResult,
    ErrorCode, Query, QueryResult, SessionReadState, SnapshotSubscription,
    events::{BackendEvent, EventHub},
    files::SaveTarget,
    identity::{
        BackendId, EventCursor, RequestId, ResourceKey, ServiceId, SessionKey, WorkspaceKey,
    },
    requests::{
        AdmittedRequest, Completion, RequestHandle, RequestQueue, RequestReceiver, RequestSequence,
        RetainedOutcome,
    },
    snapshots::SessionSnapshot,
};
use octarium_domain::session::catalog::SessionCatalog;

use crate::domain::SessionId;
use crate::files::FileServiceAdapter;
use crate::sessions::resource::SessionResource;
use crate::sessions::service::RuntimeService;
use crate::workspaces::WorkspaceRegistryAdapter;
pub(crate) use crate::{OUTCOME_CAPACITY, REQUEST_CAPACITY, SUBSCRIPTION_CAPACITY};
use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;

type CommandRequest = RequestHandle<CommandResult>;
pub(crate) use queue::completion::CommandCompletion;
pub use terminal::agents::{TerminalAgentAdmission, TerminalAgentReporter};

type OwnedQuery = (Query, Option<octarium_api::backend::HistoryPageOwner>);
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
    /// Production captures [`octarium_agent_protocol::AgentCatalog::model_catalog`]; tests
    /// inject a deterministic semantic reader. It never consults a developer SDK store
    /// unless the caller supplies it.
    pub offline_reader: octarium_agent_protocol::ModelCatalogReader,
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

pub(crate) use handle::{Inner, ServiceIdentity};
pub use handle::{LocalBackend, allocate_service_id, try_allocate_service_id};
pub use provisioning::{ReservedPromptAcceptance, ReservedPromptAccepted};
pub use session::settings::project_settings_controls;
pub use snapshot::session_snapshot;
pub(crate) use snapshot::settings_snapshot;
pub(crate) use state::{BackendState, SessionClosePreparation, WorkspaceReleasePreparation};
pub use worker::LocalBackendWorker;

#[cfg(test)]
mod tests;
