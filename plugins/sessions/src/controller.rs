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
    client: sync::workspace::client::WorkspaceClient,
    workspace_state: sync::workspace::WorkspaceState,
    permission_decisions: interactions::permissions::PermissionDecisions,
    extension_responses: interactions::extensions::ExtensionResponses,
    custody: Option<Arc<Mutex<custody::Custody>>>,
}

mod custody;
pub(crate) mod error_copy;
pub mod history;
pub mod input;
pub mod interactions;
pub mod lifecycle;
pub mod mailbox;
pub mod sync;

pub use custody::SessionHandle;
#[cfg(any(test, feature = "test-support"))]
pub(crate) use input::test_snapshot;
pub use input::{
    AgentIntent, AgentTarget, AgentView, AttachmentContent, AttachmentSource, AttachmentView,
    ClearIntent, CommandInventory, CompletionView, ComposerView, ConfirmedSend, CreatedSession,
    DiscoveryIntent, DiscoveryState, DiscoveryTarget, DraftFactory, ImportAttachments,
    LocalDeliveryState, LocalMessageView, MAX_COMPOSER_ATTACHMENTS, PendingLocalQueueItem,
    QueueCard, QueueIntent, QueueView, RemoveAttachment, SendIntent, SessionDraftStore,
    SettingsInput, SettingsSlot, SettingsSubmission, SettingsView, StopIntent, StopTarget,
    StopView, advertised, load_workspace_attachment, next_client_message_id,
};
pub use interactions::{
    DecisionIntent, ExtensionIntent, ExtensionTarget, ExtensionView, PermissionTarget,
    PermissionView,
};
pub use lifecycle::{closing, creation, naming};
pub use sync::{WorkspaceObservation, details, transport};

/// Readable authoritative cards before custody/connection projection grants actions.
pub(crate) fn queue_view_from_snapshot(snapshot: &SessionSnapshot) -> QueueView {
    input::queue::items::Items::default().view(snapshot, None)
}
