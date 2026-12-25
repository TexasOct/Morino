//! The workspace session feature owner, running on the feature worker.
//!
//! One controller holds the workspace observation, permission responding
//! interest and the single draft/queue/action custody for every retained
//! session of that workspace. Backend owns execution, history, reducers, leases,
//! deadlines and release; dropping a view or an observation never releases
//! backend execution. Views receive only a weak [`SessionHandle`].
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use morino_api::{SessionKey, snapshots::SessionSnapshot};

const EVENT_BUDGET: Duration = Duration::from_millis(4);
const EVENT_QUOTA: usize = 64;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DrainResult {
    pub processed: usize,
    pub deferred: usize,
    pub needs_frame: bool,
    pub dirty_sessions: Vec<SessionKey>,
}

pub struct SessionController {
    client: workspace::client::WorkspaceClient,
    workspace_state: workspace::WorkspaceState,
    permission_decisions: permissions::PermissionDecisions,
    extension_responses: extensions::ExtensionResponses,
    custody: Option<Arc<Mutex<custody::Custody>>>,
}

mod actions;
pub use actions::{
    AgentIntent, AgentTarget, AgentView, CommandInventory, CompletionView, CreatedSession,
    DiscoveryIntent, DiscoveryState, DiscoveryTarget, SettingsInput, SettingsSlot,
    SettingsSubmission, SettingsView, advertised,
};
mod custody;
pub use custody::SessionHandle;
mod drafts;
#[cfg(any(test, feature = "test-support"))]
pub(crate) use drafts::composer::test_snapshot;
mod history;
// Client-owned IM window; projection reads it together with the stream.
mod window;
pub use drafts::{
    AttachmentContent, AttachmentSource, AttachmentView, ComposerView, ConfirmedSend, DraftFactory,
    ImportAttachments, MAX_COMPOSER_ATTACHMENTS, RemoveAttachment, SendIntent, SessionDraftStore,
    load_workspace_attachment,
};
pub mod closing;
pub mod creation;
pub mod details;
pub(crate) mod error_copy;
mod extensions;
mod inspections;
pub mod mailbox;
pub mod naming;
pub use extensions::{ExtensionIntent, ExtensionTarget, ExtensionView};
mod permissions;
pub use permissions::{DecisionIntent, PermissionTarget, PermissionView};
mod queue;
pub use queue::{ClearIntent, QueueCard, QueueIntent, QueueView, StopIntent, StopTarget, StopView};
pub mod transport;
pub(crate) mod workspace;
pub use workspace::WorkspaceObservation;

/// Readable authoritative cards before custody/connection projection grants actions.
pub(crate) fn queue_view_from_snapshot(snapshot: &SessionSnapshot) -> QueueView {
    queue::items::Items::default().view(snapshot, None)
}
