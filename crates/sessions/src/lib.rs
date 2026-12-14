//! Per-session runtime coordination and retained state, independent of GPUI.
//!
//! The crate owns the session lifecycle half of the local backend: the retained
//! [`SessionResource`] projection, the [`runtime::host::SessionRuntimeHost`]
//! execution seam, the [`service::RuntimeService`] scheduling authority, and the
//! session logging inventory in `octarium-telemetry`.

use octarium_domain as domain;
#[cfg_attr(not(test), allow(dead_code))]
#[cfg(any(test, feature = "test-support"))]
use octarium_pi as pi;
#[cfg(test)]
use octarium_store::workspaces;

/// The crate's own root, so test modules written for `crate::sessions::…`
/// resolve unchanged now that the cluster is its own crate.
#[cfg(test)]
pub(crate) use crate as sessions;

pub mod agents;
pub(crate) use octarium_telemetry as instrumentation;
pub mod resource;
pub mod runtime;
pub mod service;

#[cfg_attr(not(test), allow(dead_code))]
#[cfg(any(test, feature = "test-support"))]
#[path = "../tests/support/test_support.rs"]
mod test_support;

pub use resource::{
    BlockIdentity, CloseStateError, EventRejection, RoutedEvent, RuntimeAttachError, RuntimeLease,
    SessionResource, TranscriptRevision, WorkspaceSwitchCommit, WorkspaceSwitchError,
    WorkspaceSwitchPrepare,
    settings::{
        SessionSettings, SettingsFailure, SettingsFailureKind, SettingsIntent, SettingsOperation,
        SettingsStage,
    },
};
pub use runtime::host::{
    AcceptedPrompt, DeferredIntent, PendingCommand, PendingIntent, PromptReceipt,
    SessionRuntimeHost,
};
pub use service::{
    BoundedPollFailure, DispatchRevocation, DispatchRevoked, DrainResult, ExecutionFeedback,
    ExecutionReady, IdleRelease, RetiringStart, RoutedExecutionEvent, RuntimeDispatchOwner,
    RuntimeDispatchPermit, RuntimeService, StartOutcome, WorkerJob, WorkerSpawner,
};
