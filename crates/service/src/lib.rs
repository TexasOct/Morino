//! Local composition of the transport-independent service contract.
//!
//! [`LocalBackend`] is the single local owner behind [`morino_api::Backend`]. It
//! composes the headless session execution service ([`RuntimeService`], B1-E),
//! the contained file adapter ([`FileServiceAdapter`], B1-M) and the durable
//! workspace registry adapter ([`WorkspaceRegistryAdapter`], B1-M), and it
//! publishes change notifications through one [`EventHub`].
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

mod backend;
pub mod capabilities;
pub mod notifications;

/// Bounded admission capacity for the local service queue.
pub const REQUEST_CAPACITY: usize = 256;
/// Bounded per-observer event capacity before the stream requires a resync.
pub const SUBSCRIPTION_CAPACITY: usize = 256;
/// Bounded retained-request outcomes. Eviction returns `Expired`, never replay.
pub const OUTCOME_CAPACITY: usize = 1024;

pub(crate) use backend::runtime;
pub use backend::{
    LocalBackend, LocalBackendConfig, LocalBackendWorker, ReservedPromptAcceptance,
    ReservedPromptAccepted, SessionNamingReply, SessionNamingRequest, SessionNamingService,
    SessionTitleObserver, TerminalAgentAdmission, TerminalAgentReporter, allocate_service_id,
    project_settings_controls, session_snapshot, try_allocate_service_id,
};
pub use notifications::NotificationService;
#[cfg(test)]
pub(crate) use morino_store::persistence;
pub(crate) use morino_store::{files, workspaces};

#[cfg(test)]
#[path = "../tests/support/test_support.rs"]
mod test_support;
