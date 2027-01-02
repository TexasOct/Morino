//! Explicit observer history windows. Execution state and originals stay with the daemon.
use morino_api::snapshots::{ReadingWindow, SessionSnapshot};
use serde::{Deserialize, Serialize};

use super::WireSessionSnapshot;
use crate::{
    catalog::{WireSessionSummary, truncate_preview_text},
    conversation::WireConversationSnapshot,
    error::WireBackendError,
};

const OBSERVER_SUMMARY_PREVIEW_LIMIT: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireReadingWindow {
    pub timeline_start: u64,
    pub omitted_entries: u64,
}
impl From<ReadingWindow> for WireReadingWindow {
    fn from(value: ReadingWindow) -> Self {
        Self {
            timeline_start: value.timeline_start,
            omitted_entries: value.omitted_entries,
        }
    }
}

impl From<WireReadingWindow> for ReadingWindow {
    fn from(value: WireReadingWindow) -> Self {
        Self {
            timeline_start: value.timeline_start,
            omitted_entries: value.omitted_entries,
        }
    }
}

impl WireSessionSnapshot {
    /// Normalize a session snapshot into its bounded observer window and
    /// summary preview form without round-tripping through wire DTOs.
    pub fn normalize_observer_window(
        value: &SessionSnapshot,
        timeline_limit: usize,
    ) -> SessionSnapshot {
        let mut windowed = value.windowed(timeline_limit);
        if let Some(text) = windowed.summary.first_message.as_deref() {
            let truncated = truncate_preview_text(text, OBSERVER_SUMMARY_PREVIEW_LIMIT);
            if truncated.len() != text.len() {
                windowed.summary.first_message = Some(std::sync::Arc::from(truncated));
            }
        }
        windowed
    }

    /// Encode an already-normalized observer window without clipping it again.
    pub fn from_observer_window(windowed: &SessionSnapshot) -> Result<Self, WireBackendError> {
        Self::with_reading(
            windowed,
            WireConversationSnapshot::try_from(&windowed.conversation)?,
            windowed.transcript.clone(),
            windowed.reading_window.map(Into::into),
            // A title preview, not a second channel for the first full prompt.
            WireSessionSummary::with_preview_limit(
                &windowed.summary,
                OBSERVER_SUMMARY_PREVIEW_LIMIT,
            ),
        )
    }

    /// Encode an observer window selected by the API snapshot contract.
    ///
    /// `timeline_limit` is the caller's observation policy. Wire only encodes
    /// the resulting snapshot; it never decides how much history is retained.
    pub fn windowed(
        value: &SessionSnapshot,
        timeline_limit: usize,
    ) -> Result<Self, WireBackendError> {
        let windowed = Self::normalize_observer_window(value, timeline_limit);
        Self::from_observer_window(&windowed)
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Instant};

    use morino_api::{
        BackendId, MessageKey, ServiceId, SessionKey, SessionReadState, UnreadCount, WorkspaceKey,
        commands::PromptMode,
        identity::{QueueItemId, RuntimeLease},
        snapshots::{
            InputCapabilities, OpeningSnapshot, QueueItemSnapshot, SessionCommandInventory,
        },
    };
    use morino_domain::{
        RuntimeState, SessionId, SessionSummary, TimelineItem,
        session::{
            history::{CanonicalEntryKind, EntryMeta, SessionEntry, SessionEntryKind},
            message::{
                ContentBlock, ExtensionMethod, ExtensionRequest, MessageRole, NormalizedMessage,
            },
            projection::{ConversationState, StreamingMessage},
            provenance::{CompletionHandoff, StreamEpoch},
        },
        workspace::WorkspaceId,
    };
    use serde_json::Value;

    use super::*;
    use crate::session::WireSessionReadState;

    fn snapshot() -> SessionSnapshot {
        let key = SessionKey {
            workspace: WorkspaceKey {
                backend: BackendId::parse("local").unwrap(),
                workspace: WorkspaceId::new(),
            },
            session: SessionId::new("window-test"),
        };
        SessionSnapshot {
            summary: SessionSummary {
                id: key.session.clone(),
                session_file: None,
                workspace_root: "/tmp/window-test".into(),
                name: None,
                name_display: None,
                first_message: None,
                last_activity: 0,
                runtime_state: RuntimeState::Idle,
                unread_activity: false,
            },
            key,
            opening: None,
            generation: Some(7),
            input_capabilities: None,
            permissions: vec![],
            permission_timeout: None,
            commands: None,
            transition_prepared: false,
            extension_request_version: None,
            editor_text: None,
            revision: 9,
            transcript: Default::default(),
            conversation: (&ConversationState::default()).into(),
            reading_window: None,
            read_state: Default::default(),
            settings: Default::default(),
            runtime: RuntimeState::Idle,
            queue: vec![],
            queue_state: None,
        }
    }
    fn message_model(id: &str, text: String) -> NormalizedMessage {
        let mut message = NormalizedMessage::new(
            MessageRole::User,
            vec![ContentBlock::Text(text)],
            Value::Null,
        );
        message.source_entry_id = Some(id.into());
        message
    }
    fn message(id: &str, text: String) -> TimelineItem {
        TimelineItem::HistoryMessage(message_model(id, text))
    }
    fn pending_entry(id: &str, text: String) -> SessionEntry {
        let message = message_model(id, text);
        let mut meta = EntryMeta::without_raw(Some(id.into()), None, None);
        meta.canonical_kind = CanonicalEntryKind::Message;
        SessionEntry {
            meta,
            kind: SessionEntryKind::Message(message),
        }
    }

    #[test]
    fn encoding_a_narrower_window_preserves_preexisting_history_coverage() {
        let mut source = snapshot();
        source.reading_window = Some(ReadingWindow {
            timeline_start: 400,
            omitted_entries: 500,
        });
        source.conversation.timeline = vec![
            message("older", "older".into()),
            message("newer", "newer".into()),
        ];
        source.conversation.history_entries = ["older", "newer"]
            .into_iter()
            .map(|id| EntryMeta::without_raw(Some(id.into()), None, None))
            .collect();
        let wire = WireSessionSnapshot::windowed(&source, 1).unwrap();
        let client: SessionSnapshot = wire.try_into().unwrap();
        assert_eq!(
            client.reading_window,
            Some(ReadingWindow {
                timeline_start: 401,
                omitted_entries: 501
            })
        );
        assert_eq!(
            client.conversation.timeline,
            source.conversation.timeline[1..]
        );
        assert_eq!(client.conversation.history_entries.len(), 1);
    }

    #[test]
    fn large_retained_payloads_are_not_byte_truncated_and_metadata_stays_scoped() {
        let mut source = snapshot();
        source.summary.first_message = Some(Arc::from("大".repeat(1024 * 1024)));
        source.conversation.timeline = vec![
            message("old", "x".repeat(4 * 1024 * 1024)),
            message("new", "recent".into()),
        ];
        source.conversation.timeline_sequences = vec![Some(10), Some(11)];
        source.conversation.history_entries = vec![
            EntryMeta::new(
                Some("old".into()),
                None,
                None,
                serde_json::json!({"payload": "a".repeat(4 * 1024 * 1024)}),
            ),
            EntryMeta::new(
                Some("new".into()),
                Some("old".into()),
                None,
                serde_json::json!({"payload": "b".repeat(4 * 1024 * 1024)}),
            ),
        ];
        source.conversation.hidden_history_entries =
            vec![serde_json::json!({"hidden": "c".repeat(4 * 1024 * 1024)}).into()].into();
        source.conversation.history_entries[1].canonical_kind = CanonicalEntryKind::Message;
        let encoded = WireSessionSnapshot::windowed(&source, 300).unwrap();
        assert!(serde_json::to_vec(&encoded).unwrap().len() > 4 * 1024 * 1024);
        let view: SessionSnapshot = encoded.try_into().unwrap();
        assert_eq!(
            view.reading_window,
            Some(ReadingWindow {
                timeline_start: 0,
                omitted_entries: 0
            })
        );
        assert_eq!(view.conversation.timeline, source.conversation.timeline);
        assert_eq!(
            view.conversation.timeline_sequences,
            vec![Some(10), Some(11)]
        );
        assert_eq!(view.conversation.history_entries.len(), 2);
        assert_eq!(
            view.conversation.history_entries[0].canonical_kind,
            CanonicalEntryKind::Unknown
        );
        assert_eq!(
            view.conversation.history_entries[1].canonical_kind,
            CanonicalEntryKind::Message
        );
        assert!(
            view.conversation
                .history_entries
                .iter()
                .all(|meta| meta.raw.value().is_null())
        );
        assert!(view.conversation.hidden_history_entries.is_empty());
        assert_eq!(view.generation, source.generation);
        assert!(view.summary.first_message.as_deref().unwrap().len() <= 1024);
        assert_eq!(source.conversation.timeline.len(), 2);
        assert!(
            !source.conversation.history_entries[1].raw.value().is_null(),
            "source is not evicted or mutated"
        );
    }

    #[test]
    fn provisional_and_live_tail_are_kept_whole_beyond_the_window_limit() {
        let mut source = snapshot();
        for index in 0..8 {
            let id = format!("old-{index}");
            source
                .conversation
                .timeline
                .push(message(&id, "confirmed".into()));
            let mut meta = EntryMeta::without_raw(Some(id), None, None);
            meta.canonical_kind = CanonicalEntryKind::Message;
            source.conversation.history_entries.push(meta);
        }
        let mut pending_ids = Vec::new();
        for index in 0..6 {
            let id = format!("pending-{index}");
            let entry = pending_entry(&id, format!("pending {index}"));
            let SessionEntryKind::Message(message) = &entry.kind else {
                unreachable!()
            };
            source
                .conversation
                .timeline
                .push(TimelineItem::HistoryMessage(message.clone()));
            source.conversation.history_entries.push(entry.meta.clone());
            source.conversation.pending_appended_entries.push(entry);
            pending_ids.push(id);
            if index < 5 {
                let mut live = NormalizedMessage::new(
                    MessageRole::Assistant,
                    vec![ContentBlock::Text(format!("live {index}"))],
                    Value::Null,
                );
                live.producer_message_id = Some(format!("producer-{index}"));
                source
                    .conversation
                    .timeline
                    .push(TimelineItem::Message(live));
            }
        }
        source.conversation.timeline_sequences = (0..source.conversation.timeline.len())
            .map(|index| Some(index as u64))
            .collect();
        let total = source.conversation.timeline.len();
        assert!(total > 3);

        let view = source.windowed(3);
        assert_eq!(
            view.conversation.timeline,
            source.conversation.timeline[8..],
            "the window must retain the whole unconfirmed and live suffix"
        );
        assert_eq!(
            view.conversation.timeline_sequences,
            source.conversation.timeline_sequences[8..]
        );
        assert_eq!(
            view.reading_window,
            Some(ReadingWindow {
                timeline_start: 8,
                omitted_entries: 8,
            })
        );
        for meta in &view.conversation.history_entries {
            assert_eq!(
                meta.canonical_kind,
                CanonicalEntryKind::Unknown,
                "pending metadata must not be promoted to confirmed prose"
            );
            assert!(
                pending_ids
                    .iter()
                    .any(|id| meta.id.as_deref() == Some(id.as_str())),
                "only retained pending metadata belongs to the suffix"
            );
        }
    }

    #[test]
    fn a_zero_limit_window_still_keeps_the_live_tail() {
        let mut source = snapshot();
        for index in 0..3 {
            source
                .conversation
                .timeline
                .push(message(&format!("old-{index}"), "confirmed".into()));
        }
        source
            .conversation
            .timeline
            .push(TimelineItem::Message(NormalizedMessage::new(
                MessageRole::Assistant,
                vec![ContentBlock::Text("streaming".into())],
                Value::Null,
            )));
        let view = source.windowed(0);
        assert_eq!(view.conversation.timeline.len(), 1);
        assert_eq!(view.reading_window.unwrap().timeline_start, 3);
    }

    #[test]
    fn a_reading_window_does_not_promote_pending_replacements_to_confirmed_prose() {
        let mut source = snapshot();
        let TimelineItem::HistoryMessage(message) = message("entry", "saved".into()) else {
            unreachable!()
        };
        let mut meta = EntryMeta::without_raw(Some("entry".into()), None, None);
        meta.canonical_kind = CanonicalEntryKind::Message;
        source.conversation.history_entries.push(meta.clone());
        source
            .conversation
            .timeline
            .push(TimelineItem::HistoryMessage(message.clone()));
        source
            .conversation
            .pending_history_updates
            .push(SessionEntry {
                meta,
                kind: SessionEntryKind::Message(message),
            });
        let view: SessionSnapshot = WireSessionSnapshot::windowed(&source, 1)
            .unwrap()
            .try_into()
            .unwrap();
        assert!(view.conversation.pending_history_updates.is_empty());
        assert_eq!(
            view.conversation.history_entries[0].canonical_kind,
            CanonicalEntryKind::Unknown
        );
    }

    #[test]
    fn a_large_newest_entry_does_not_drop_itself_or_older_retained_content() {
        let mut source = snapshot();
        source.conversation.timeline = vec![
            message("old", "small".into()),
            message("new", "x".repeat(4 * 1024 * 1024)),
        ];
        let view: SessionSnapshot = WireSessionSnapshot::windowed(&source, 300)
            .unwrap()
            .try_into()
            .unwrap();
        assert_eq!(view.conversation.timeline, source.conversation.timeline);
        assert_eq!(view.reading_window.unwrap().timeline_start, 0);
        assert_eq!(source.conversation.timeline.len(), 2);
    }

    #[test]
    fn api_window_preserves_all_non_history_fields_and_stream_controls() {
        let mut source = snapshot();
        source.summary.name = Some("named session".into());
        source.summary.first_message = Some(Arc::from("preview".repeat(1024)));
        source.opening = Some(OpeningSnapshot {
            incarnation: 17,
            history_loading: true,
            history_error: None,
            source_revision: 19,
        });
        source.input_capabilities = Some(InputCapabilities::new(true, true, true));
        source.permission_timeout = Some((7, "request".into()));
        source.commands = Some(SessionCommandInventory::new(3, vec![]));
        source.transition_prepared = true;
        source.settings.context = 4;
        source.conversation.timeline = (0..400)
            .map(|index| message(&index.to_string(), "entry".into()))
            .collect();
        source.conversation.timeline_sequences = (0..400).map(Some).collect();
        let mut streaming = StreamingMessage::default();
        streaming
            .blocks
            .insert(0, ContentBlock::Text("stream".repeat(1024)));
        source.conversation.suspended_streams = vec![streaming.clone()];
        source.conversation.streaming = Some(streaming);
        source.conversation.observation_watermark = 23;
        source.conversation.streaming_hidden = true;
        source.conversation.work_started_at = Some(Instant::now());
        source.conversation.steering_queue = vec!["steer".into()];
        source.conversation.follow_up_queue = vec!["follow".into()];
        source.conversation.pending_extension_deadline = Some(Instant::now());
        source
            .conversation
            .extension_statuses
            .insert("status".into(), "active".into());
        source.conversation.subagent_protocol_error = Some("invalid observation".into());
        source.conversation.subagent_status_uncertain = true;
        source.conversation.extension_title = Some("extension".into());
        source.conversation.last_entry_id = Some("last".into());
        source.conversation.leaf_id = Some("leaf".into());
        source.conversation.current_provider = Some("provider".into());
        source.conversation.current_model = Some("model".into());
        source.conversation.current_thinking_level = Some("high".into());
        source.conversation.context_tokens = Some(123);
        source.conversation.pending_extension_request = Some(ExtensionRequest {
            id: "request".into(),
            method: ExtensionMethod::Select,
            title: Some("choose".into()),
            message: None,
            options: vec!["a".into()],
            placeholder: None,
            prefill: None,
            timeout_ms: None,
            raw: Value::Null,
        });
        let stream = StreamEpoch {
            epoch: 1,
            generation: Some(7),
            producer_message_id: Some("producer".into()),
            role: MessageRole::Assistant,
            tool_call_id: None,
            tool_name: None,
            is_error: false,
        };
        source.transcript.sources = 5;
        source.transcript.stream = 6;
        source.transcript.active = Some(stream.clone());
        source.transcript.retained = Some(stream);
        for limit in [0, 1, 300, 400, usize::MAX] {
            let view = source.windowed(limit);
            let start = source.conversation.timeline.len().saturating_sub(limit);
            assert_eq!(
                view.conversation.timeline,
                source.conversation.timeline[start..]
            );
            assert_eq!(
                view.conversation.timeline_sequences,
                source.conversation.timeline_sequences[start..]
            );
            assert_eq!(view.conversation.streaming, source.conversation.streaming);
            assert_eq!(
                view.conversation.suspended_streams,
                source.conversation.suspended_streams
            );
            assert_eq!(
                view.conversation.pending_extension_request,
                source.conversation.pending_extension_request
            );
            assert_eq!(
                view.conversation.observation_watermark,
                source.conversation.observation_watermark
            );
            assert_eq!(view.transcript, source.transcript);
            let mut expected = source.clone();
            expected.conversation.timeline = source.conversation.timeline[start..].to_vec();
            expected.conversation.timeline_sequences =
                source.conversation.timeline_sequences[start..].to_vec();
            expected.reading_window = Some(morino_api::snapshots::ReadingWindow {
                timeline_start: start as u64,
                // This fixture has timeline rows but no saved entry metadata.
                omitted_entries: 0,
            });
            assert_eq!(view, expected, "only historical coverage may change");
        }
        assert_eq!(source.conversation.timeline.len(), 400);
    }

    #[test]
    fn count_window_keeps_up_to_300_items_including_empty_and_exact_boundary() {
        for count in [0usize, 1, 64, 299, 300, 301] {
            let mut source = snapshot();
            source.conversation.timeline = (0..count)
                .map(|index| message(&index.to_string(), "text".into()))
                .collect();
            let view: SessionSnapshot = WireSessionSnapshot::windowed(&source, 300)
                .unwrap()
                .try_into()
                .unwrap();
            let start = count.saturating_sub(300);
            assert_eq!(
                view.conversation.timeline,
                source.conversation.timeline[start..]
            );
            assert_eq!(view.reading_window.unwrap().timeline_start, start as u64);
            assert_eq!(source.conversation.timeline.len(), count);
        }
    }

    #[test]
    fn count_window_rebases_only_retained_completion_handoffs_and_preserves_controls() {
        let mut source = snapshot();
        source.conversation.timeline = (0..400)
            .map(|i| message(&i.to_string(), "text".into()))
            .collect();
        source.transition_prepared = true;
        source.permission_timeout = Some((7, "request".into()));
        let stream = StreamEpoch {
            epoch: 1,
            generation: Some(7),
            producer_message_id: None,
            role: MessageRole::Assistant,
            tool_call_id: None,
            tool_name: None,
            is_error: false,
        };
        source.transcript.completed = [0, 100, 399]
            .into_iter()
            .map(|timeline_index| CompletionHandoff {
                stream: stream.clone(),
                timeline_index,
                blocks: Default::default(),
            })
            .collect();
        let view: SessionSnapshot = WireSessionSnapshot::windowed(&source, 300)
            .unwrap()
            .try_into()
            .unwrap();
        assert_eq!(view.conversation.timeline.len(), 300);
        assert_eq!(
            view.conversation.timeline,
            source.conversation.timeline[100..]
        );
        assert_eq!(view.reading_window.unwrap().timeline_start, 100);
        assert_eq!(view.transcript.completed.len(), 2);
        assert_eq!(view.transcript.completed[0].timeline_index, 0);
        assert_eq!(view.transcript.completed[1].timeline_index, 299);
        assert!(view.transition_prepared);
        assert_eq!(view.permission_timeout, source.permission_timeout);
        assert_eq!(source.transcript.completed.len(), 3);
    }

    #[test]
    fn referenced_completed_output_is_retained_without_a_byte_limit() {
        use morino_domain::session::activity::{ActivityItem, ActivityKind, ActivityState};
        let mut source = snapshot();
        let call = NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::ToolCall {
                id: "finished".into(),
                name: "read".into(),
                arguments: serde_json::json!({}).into(),
                argument_buffer: String::new(),
            }],
            Value::Null,
        );
        source.conversation.timeline = vec![TimelineItem::Message(call)];
        let mut completed = ActivityItem::new(
            "finished".into(),
            "read".into(),
            ActivityKind::Tool,
            ActivityState::Succeeded,
            None,
        );
        completed.output = Some(vec![ContentBlock::Text("x".repeat(4 * 1024 * 1024))]);
        source
            .conversation
            .activities
            .insert("finished".into(), completed);
        source.conversation.activities.insert(
            "live".into(),
            ActivityItem::new(
                "live".into(),
                "waiting".into(),
                ActivityKind::Tool,
                ActivityState::WaitingForInput,
                None,
            ),
        );
        source.conversation.activities.insert(
            "unreferenced".into(),
            ActivityItem::new(
                "unreferenced".into(),
                "read".into(),
                ActivityKind::Tool,
                ActivityState::Succeeded,
                None,
            ),
        );
        let encoded = WireSessionSnapshot::windowed(&source, 300).unwrap();
        assert!(serde_json::to_vec(&encoded).unwrap().len() > 4 * 1024 * 1024);
        let view: SessionSnapshot = encoded.try_into().unwrap();
        assert_eq!(view.conversation.timeline.len(), 1);
        assert_eq!(
            view.conversation.activities["finished"],
            source.conversation.activities["finished"]
        );
        assert!(view.conversation.activities.contains_key("live"));
        assert!(!view.conversation.activities.contains_key("unreferenced"));

        let mut returned = source.conversation.activities["unreferenced"].clone();
        returned.awaiting_process_exit = true;
        source
            .conversation
            .activities
            .insert("unreferenced".into(), returned);
        let bytes =
            serde_json::to_vec(&WireSessionSnapshot::windowed(&source, 300).unwrap()).unwrap();
        let view: SessionSnapshot = serde_json::from_slice::<WireSessionSnapshot>(&bytes)
            .unwrap()
            .try_into()
            .unwrap();
        assert!(view.conversation.activities["unreferenced"].awaiting_process_exit);
        assert!(source.conversation.activities["finished"].output.is_some());
    }

    #[test]
    fn history_windowing_preserves_exact_input_queue_occurrences_and_controls() {
        use std::num::NonZeroU64;

        use morino_domain::session::queue::{QueuePauseReason, QueueState};

        let mut source = snapshot();
        let lease = RuntimeLease {
            service: ServiceId {
                backend: source.key.workspace.backend.clone(),
                epoch: 1,
            },
            session: source.key.clone(),
            generation: 7,
        };
        source.queue = [(1, 2, true), (2, 3, false)]
            .into_iter()
            .map(|(sequence, image_count, mutable)| QueueItemSnapshot {
                item: QueueItemId::new(lease.clone(), NonZeroU64::new(sequence).unwrap()),
                mode: PromptMode::FollowUp,
                text: "same input".into(),
                image_count,
                mutable,
            })
            .collect();
        source.queue_state = Some(QueueState::new(Some(QueuePauseReason::Stopped)));
        source.input_capabilities =
            Some(InputCapabilities::new(true, true, false).with_queue_resume(true));
        // Entries omitted by the count window cannot acknowledge, deduplicate or
        // withdraw input queue custody.
        source.conversation.timeline = (0..301)
            .map(|index| message(&index.to_string(), "x".repeat(4096)))
            .collect();
        let view: SessionSnapshot = WireSessionSnapshot::windowed(&source, 300)
            .unwrap()
            .try_into()
            .unwrap();
        assert_eq!(view.conversation.timeline.len(), 300);
        assert_eq!(view.reading_window.unwrap().timeline_start, 1);
        assert_eq!(view.queue, source.queue);
        assert_ne!(view.queue[0].item, view.queue[1].item);
        assert_eq!(view.input_capabilities, source.input_capabilities);
        assert_eq!(view.queue_state, source.queue_state);
        assert_eq!(source.queue.len(), 2);
    }

    #[test]
    fn window_and_full_snapshot_preserve_service_read_state() {
        let mut source = snapshot();
        let latest = MessageKey {
            session: source.key.clone(),
            source_epoch: 4,
            native_session: SessionId::new("native-window"),
            entry_id: "entry-window".into(),
        };
        source.read_state = SessionReadState {
            read_through: Some(latest.clone()),
            unread: UnreadCount::Count(2),
            latest: Some(latest),
        };
        source.conversation.timeline = vec![message("entry-window", "read".into())];

        let full = WireSessionSnapshot::try_from(&source).unwrap();
        assert_eq!(
            full.read_state,
            WireSessionReadState::from(&source.read_state)
        );
        let back: SessionSnapshot = full.try_into().unwrap();
        assert_eq!(back.read_state, source.read_state);

        let encoded = WireSessionSnapshot::windowed(&source, 300).unwrap();
        assert_eq!(
            encoded.read_state,
            WireSessionReadState::from(&source.read_state)
        );
        let view: SessionSnapshot = encoded.try_into().unwrap();
        assert_eq!(view.read_state, source.read_state);
        assert_eq!(view.conversation.timeline.len(), 1);
    }

    #[test]
    fn unclipped_window_preserves_non_timeline_ancestry_metadata_without_raw() {
        let mut source = snapshot();
        let TimelineItem::HistoryMessage(user_msg) = message("user-1", "hello".into()) else {
            unreachable!()
        };
        let mut user_meta = EntryMeta::new(
            Some("user-1".into()),
            Some("custom-1".into()),
            None,
            serde_json::json!({"id": "user-1"}),
        );
        user_meta.canonical_kind = CanonicalEntryKind::Message;
        let mut custom_meta = EntryMeta::new(
            Some("custom-1".into()),
            Some("model-1".into()),
            None,
            serde_json::json!({"type": "custom", "id": "custom-1"}),
        );
        custom_meta.canonical_kind = CanonicalEntryKind::Other;
        let mut model_meta = EntryMeta::new(
            Some("model-1".into()),
            None,
            None,
            serde_json::json!({"type": "model_change", "id": "model-1"}),
        );
        model_meta.canonical_kind = CanonicalEntryKind::Other;

        source.conversation.timeline = vec![TimelineItem::HistoryMessage(user_msg)];
        source.conversation.history_entries = vec![
            model_meta,
            custom_meta,
            user_meta,
            EntryMeta::without_raw(Some("unrelated".into()), None, None),
        ];
        source.conversation.hidden_history_entries =
            vec![serde_json::json!({"type": "session"}).into()].into();

        let view: SessionSnapshot = WireSessionSnapshot::windowed(&source, 300)
            .unwrap()
            .try_into()
            .unwrap();
        assert_eq!(view.reading_window.unwrap().timeline_start, 0);
        assert_eq!(view.reading_window.unwrap().omitted_entries, 0);
        let ids: Vec<_> = view
            .conversation
            .history_entries
            .iter()
            .filter_map(|meta| meta.id.as_deref())
            .collect();
        assert_eq!(ids, ["model-1", "custom-1", "user-1"]);
        assert_eq!(
            view.conversation.history_entries[0].canonical_kind,
            CanonicalEntryKind::Unknown
        );
        assert_eq!(
            view.conversation.history_entries[1].canonical_kind,
            CanonicalEntryKind::Unknown
        );
        assert_eq!(
            view.conversation.history_entries[2].canonical_kind,
            CanonicalEntryKind::Message
        );
        assert!(
            view.conversation
                .history_entries
                .iter()
                .all(|meta| meta.raw.value().is_null())
        );
    }

    #[test]
    fn observer_window_normalization_matches_wire_and_avoids_spurious_diffs() {
        use crate::session::WireSessionUpdate;

        let mut source = snapshot();
        let long_prompt = "雪".repeat(600);
        assert!(long_prompt.len() > OBSERVER_SUMMARY_PREVIEW_LIMIT);
        source.summary.first_message = Some(Arc::from(long_prompt));
        source.conversation.work_started_at = Some(Instant::now());

        let normalized = WireSessionSnapshot::normalize_observer_window(&source, 120);
        let direct = WireSessionSnapshot::from_observer_window(&normalized).unwrap();
        let full = WireSessionSnapshot::windowed(&source, 120).unwrap();
        assert_eq!(direct.summary, full.summary);
        assert_eq!(direct.reading_window, full.reading_window);
        assert_eq!(
            normalized.summary.first_message.as_deref(),
            full.summary.first_message.as_deref()
        );

        let second = WireSessionSnapshot::normalize_observer_window(&source, 120);
        let update = WireSessionUpdate::between_with_stream_delta(&normalized, &second, 1, Some(2))
            .unwrap();
        assert!(matches!(
            update.fields.summary,
            crate::session::patch::WireFieldUpdate::Unchanged
        ));
        assert!(update.conversation.is_none());
    }
}
