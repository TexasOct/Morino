//! Borrowed stream inputs and retained revision identity, independent of the host.
use std::{collections::BTreeMap, sync::Arc, time::Instant};

use octarium_api::{
    RequestId, SessionHistoryPreview, SessionHistoryPreviewSource, snapshots::SessionSnapshot,
};
use octarium_domain::{
    ActivityItem, ConversationPhase, TimelineItem,
    session::{
        activity::ObservedToolTiming,
        history::EntryMeta,
        message::NormalizedMessage,
        projection::StreamingMessage,
        provenance::{CompletionHandoff, StreamEpoch},
    },
};

/// Borrowed paint input. Saved reads never reuse canonical transcript counters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TranscriptRevision<'a> {
    Canonical(u64),
    Windowed {
        revision: u64,
        start: u64,
    },
    Paged {
        revision: u64,
        start: u64,
        pages: u64,
    },
    Detached(u64),
    Child {
        identity: &'a str,
        evidence: &'a str,
    },
    Saved {
        request: &'a RequestId,
        source: &'a SessionHistoryPreviewSource,
    },
    NoStream,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct SavedOrigin {
    request: RequestId,
    source: SessionHistoryPreviewSource,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoredRevision {
    Canonical(u64),
    Windowed {
        revision: u64,
        start: u64,
    },
    Paged {
        revision: u64,
        start: u64,
        pages: u64,
    },
    Detached(u64),
    Child {
        identity: Arc<str>,
        evidence: Arc<str>,
    },
    Saved(Arc<SavedOrigin>),
    NoStream,
}

impl TranscriptRevision<'_> {
    pub fn matches(self, stored: &StoredRevision) -> bool {
        match (self, stored) {
            (
                Self::Child { identity, evidence },
                StoredRevision::Child {
                    identity: old_identity,
                    evidence: old_evidence,
                },
            ) => identity == old_identity.as_ref() && evidence == old_evidence.as_ref(),
            (Self::Detached(value), StoredRevision::Detached(old)) => value == *old,
            (Self::Canonical(value), StoredRevision::Canonical(old)) => value == *old,
            (
                Self::Windowed { revision, start },
                StoredRevision::Windowed {
                    revision: old,
                    start: old_start,
                },
            ) => revision == *old && start == *old_start,
            (
                Self::Paged {
                    revision,
                    start,
                    pages,
                },
                StoredRevision::Paged {
                    revision: old,
                    start: old_start,
                    pages: old_pages,
                },
            ) => revision == *old && start == *old_start && pages == *old_pages,
            (Self::Saved { request, source }, StoredRevision::Saved(old)) => {
                *request == old.request && *source == old.source
            }
            (Self::NoStream, StoredRevision::NoStream) => true,
            _ => false,
        }
    }

    pub fn retain(self) -> StoredRevision {
        match self {
            Self::Child { identity, evidence } => StoredRevision::Child {
                identity: identity.into(),
                evidence: evidence.into(),
            },
            Self::Detached(value) => StoredRevision::Detached(value),
            Self::Canonical(value) => StoredRevision::Canonical(value),
            Self::Windowed { revision, start } => StoredRevision::Windowed { revision, start },
            Self::Paged {
                revision,
                start,
                pages,
            } => StoredRevision::Paged {
                revision,
                start,
                pages,
            },
            Self::Saved { request, source } => StoredRevision::Saved(Arc::new(SavedOrigin {
                request: request.clone(),
                source: source.clone(),
            })),
            Self::NoStream => StoredRevision::NoStream,
        }
    }
}

/// One producer-keyed, temporary message. It never becomes a canonical record.
/// Only an actual commit ID authorizes a handoff to session history.
#[derive(Clone, Debug, PartialEq)]
pub struct LiveMessage {
    pub(crate) key: String,
    pub(crate) message: NormalizedMessage,
    pub(crate) canonical_id: Option<String>,
    pub(crate) streaming: bool,
    pub(crate) block_offset: Option<usize>,
    /// Sparse native source slots for an aggregated result, not display offsets.
    pub(crate) block_indices: Option<Vec<usize>>,
}

impl LiveMessage {
    pub fn new(key: impl Into<String>, message: NormalizedMessage) -> Self {
        Self {
            key: key.into(),
            message,
            canonical_id: None,
            streaming: false,
            block_offset: None,
            block_indices: None,
        }
    }
    pub fn with_canonical_id(mut self, id: Option<String>) -> Self {
        self.canonical_id = id;
        self
    }
    pub fn with_block_offset(mut self, offset: Option<usize>) -> Self {
        self.block_offset = offset;
        self
    }
    pub(crate) fn source_index(&self, local: usize) -> usize {
        self.block_indices
            .as_ref()
            .and_then(|indices| indices.get(local))
            .copied()
            .unwrap_or_else(|| local.saturating_add(self.block_offset.unwrap_or(0)))
    }
    pub fn with_streaming(mut self, streaming: bool) -> Self {
        self.streaming = streaming;
        self
    }
}

#[derive(Clone, Copy)]
#[non_exhaustive]
pub struct TranscriptRead<'a> {
    pub timeline: &'a [TimelineItem],
    /// Authoritative entry metadata, joined only by an exact canonical entry ID.
    pub history_entries: &'a [EntryMeta],
    pub timeline_sequences: &'a [Option<u64>],
    pub suspended_streams: &'a [StreamingMessage],
    pub live_messages: &'a [LiveMessage],
    pub streaming: Option<&'a StreamingMessage>,
    pub streaming_hidden: bool,
    pub phase: &'a ConversationPhase,
    pub activities: &'a BTreeMap<String, ActivityItem>,
    pub tool_timings: Option<&'a BTreeMap<String, ObservedToolTiming>>,
    pub sources: TranscriptRevision<'a>,
    pub stream: TranscriptRevision<'a>,
    pub active: Option<&'a StreamEpoch>,
    pub retained: Option<&'a StreamEpoch>,
    pub completed: &'a [CompletionHandoff],
    pub work_started_at: Option<Instant>,
}

impl<'a> TranscriptRead<'a> {
    pub fn from_snapshot(snapshot: &'a SessionSnapshot) -> Self {
        let conversation = &snapshot.conversation;
        let revision = &snapshot.transcript;
        Self {
            timeline: &conversation.timeline,
            history_entries: &conversation.history_entries,
            timeline_sequences: &conversation.timeline_sequences,
            suspended_streams: &conversation.suspended_streams,
            live_messages: &[],
            streaming: conversation.streaming.as_ref(),
            streaming_hidden: conversation.streaming_hidden,
            phase: &conversation.phase,
            activities: &conversation.activities,
            tool_timings: Some(&conversation.tool_timings),
            sources: snapshot.reading_window.map_or(
                TranscriptRevision::Canonical(revision.sources),
                |window| TranscriptRevision::Windowed {
                    revision: revision.sources,
                    start: window.timeline_start,
                },
            ),
            stream: TranscriptRevision::Canonical(revision.stream),
            active: revision.active.as_ref(),
            retained: revision.retained.as_ref(),
            completed: &revision.completed,
            work_started_at: conversation.work_started_at,
        }
    }

    pub fn from_preview(request: &'a RequestId, preview: &'a SessionHistoryPreview) -> Self {
        let conversation = &preview.conversation;
        Self {
            timeline: &conversation.timeline,
            history_entries: &conversation.history_entries,
            timeline_sequences: &[],
            suspended_streams: &[],
            live_messages: &[],
            streaming: None,
            streaming_hidden: false,
            phase: &conversation.phase,
            activities: &conversation.activities,
            tool_timings: None,
            sources: TranscriptRevision::Saved {
                request,
                source: &preview.source,
            },
            stream: TranscriptRevision::NoStream,
            active: None,
            retained: None,
            completed: &[],
            work_started_at: None,
        }
    }
}

impl<'a> TranscriptRead<'a> {
    /// Add reducer-owned placement and switched native previews.
    pub fn with_observation_order(
        mut self,
        sequences: &'a [Option<u64>],
        suspended: &'a [StreamingMessage],
    ) -> Self {
        self.timeline_sequences = sequences;
        self.suspended_streams = suspended;
        self
    }

    /// Carry canonical entry metadata without assigning time to unrelated live previews.
    pub fn with_history_entries(mut self, entries: &'a [EntryMeta]) -> Self {
        self.history_entries = entries;
        self
    }

    /// Borrow an absolute live tail instead of the native single-message stream.
    /// Keys must remain stable within this transcript's retained identity.
    pub fn with_live_messages(mut self, messages: &'a [LiveMessage]) -> Self {
        self.live_messages = messages;
        self
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        timeline: &'a [TimelineItem],
        streaming: Option<&'a StreamingMessage>,
        streaming_hidden: bool,
        phase: &'a ConversationPhase,
        activities: &'a BTreeMap<String, ActivityItem>,
        sources: TranscriptRevision<'a>,
        stream: TranscriptRevision<'a>,
        active: Option<&'a StreamEpoch>,
        retained: Option<&'a StreamEpoch>,
        completed: &'a [CompletionHandoff],
        work_started_at: Option<Instant>,
    ) -> Self {
        Self {
            timeline,
            history_entries: &[],
            timeline_sequences: &[],
            suspended_streams: &[],
            live_messages: &[],
            streaming,
            streaming_hidden,
            phase,
            activities,
            tool_timings: None,
            sources,
            stream,
            active,
            retained,
            completed,
            work_started_at,
        }
    }
}
