//! Composer input custody: drafts, attachments, ordered queue, stop control,
//! and action submissions (settings, agent picker, command discovery).

pub(crate) mod actions;
pub(crate) mod drafts;
pub(crate) mod queue;

pub use actions::{
    AgentIntent, AgentTarget, AgentView, CommandInventory, CompletionView, CreatedSession,
    DiscoveryIntent, DiscoveryState, DiscoveryTarget, SettingsInput, SettingsSlot,
    SettingsSubmission, SettingsView, advertised,
};
pub use drafts::{
    AttachmentContent, AttachmentSource, AttachmentView, ComposerView, ConfirmedSend, DraftFactory,
    ImportAttachments, MAX_COMPOSER_ATTACHMENTS, RemoveAttachment, SendIntent, SessionDraftStore,
    load_workspace_attachment,
};
#[cfg(any(test, feature = "test-support"))]
pub(crate) use drafts::composer::test_snapshot;
pub use queue::{
    ClearIntent, QueueCard, QueueIntent, QueueView, StopIntent, StopTarget, StopView,
};
