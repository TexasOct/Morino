//! Saved-history read results for clients that retain presentation state.
use std::path::PathBuf;

use octarium_domain::{
    files::FileFingerprint,
    session::{
        history::HistoryBatch, projection::ConversationSnapshot,
        subagents::observation::RetainedObservation,
    },
};

use crate::{
    commands::{ModelChoice, ThinkingChoice},
    identity::SessionKey,
};

/// Physical history candidates before catalog-dependent display resolution.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecordedHistorySelection {
    pub model: Option<ModelChoice>,
    pub thinking: Option<ThinkingChoice>,
    pub preceding_model_change: Option<ModelChoice>,
    pub has_messages: bool,
}

/// Provenance of the session-file snapshot used to decode the batch and recorded
/// selection. Saved observer data retains its own source epoch and revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionHistoryPreviewSource {
    pub path: PathBuf,
    pub fingerprint: FileFingerprint,
    pub recorded_cwd: PathBuf,
    pub format_version: u32,
}

/// A scoped saved-file read. Runtime and retained-session observations continue
/// to come from the service's ordinary snapshots and events.
#[derive(Clone, Debug)]
pub struct SessionHistoryPreview {
    pub session: SessionKey,
    pub source: SessionHistoryPreviewSource,
    pub history: HistoryBatch,
    /// Pure history projection built on the read worker. This carries saved
    /// content and its separate observer provenance; it is not a canonical
    /// session observation or a runtime/settings confirmation.
    pub conversation: Box<ConversationSnapshot>,
    pub recorded: RecordedHistorySelection,
    pub observation: Box<RetainedObservation>,
}
