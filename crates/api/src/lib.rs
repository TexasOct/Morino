//! Transport-independent local service contracts. No Pi envelopes or UI entities.
pub mod backend;
pub mod capabilities;
pub mod commands;
pub mod draft_scope;
pub mod error;
pub mod events;
pub mod files;
pub mod git;
pub mod identity;
pub mod notifications;
pub mod observe;
pub mod permission;
pub mod queries;
pub mod requests;
pub mod session;
pub mod snapshots;
pub mod terminal_agents;
pub mod workspace;
pub use backend::{Backend, BackendHandle};
pub use capabilities::{Capabilities, LocalLifetimePolicy};
pub use commands::{
    Command, CommandResult, QueueControlKind, QueueControlReceipt, QueueControlRecovery,
    QueueRecoveryKey, QueueRecoverySnapshot, QueuedText,
};
pub use draft_scope::DraftScope;
pub use error::{BackendError, ErrorCode};
pub use events::{Subscription, SubscriptionPoll, Wake};
pub use identity::{BackendId, FileKey, RequestId, ServiceId, SessionKey, WorkspaceKey};
pub use permission::{PermissionConsumerRequest, PermissionDecisionOwner};
pub use queries::{Query, QueryResult};
pub use requests::{Cancellation, RequestHandle, RequestPoll};
pub use session::{
    HISTORY_RETENTION, HistoryRetention, MAX_ENTRY_ID_UTF16, MessageKey, QueueRecoveryConsumer,
    QueueRecoveryOwner, RecordedHistorySelection, SessionCloseOwner, SessionDelivery, SessionDraft,
    SessionDraftPersistence, SessionHistoryPage, SessionHistoryPreview,
    SessionHistoryPreviewSource, SessionReadState, UnreadCount, is_valid_entry_id,
    session_delivery,
};
pub use snapshots::{BackendSnapshot, SnapshotSubscription};
