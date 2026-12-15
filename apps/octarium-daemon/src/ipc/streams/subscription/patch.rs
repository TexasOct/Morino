//! One subscription's delivered baseline; never shared between clients.
use std::{collections::HashMap, sync::Arc};

use octarium_api::{
    SessionKey,
    events::BackendEvent,
    snapshots::{BackendSnapshot, SessionSnapshot},
};
use octarium_wire::{error::WireBackendError, lifecycle::WireSubscriptionEventBody};

use super::codec::wire_event;

#[derive(Default)]
pub(super) struct SubscriptionPatchState {
    revision: u64,
    sessions: HashMap<SessionKey, Arc<SessionSnapshot>>,
    metadata: bool,
    control_only: bool,
}

impl SubscriptionPatchState {
    pub(super) fn new(snapshot: &BackendSnapshot) -> Self {
        Self {
            revision: snapshot.cursor.revision,
            metadata: false,
            control_only: false,
            sessions: snapshot
                .sessions
                .iter()
                .map(|session| (session.key.clone(), session.clone()))
                .collect(),
        }
    }
    pub(super) fn metadata(revision: u64) -> Self {
        Self {
            revision,
            metadata: true,
            control_only: false,
            sessions: HashMap::new(),
        }
    }
    pub(super) fn workspace_control(snapshot: &BackendSnapshot) -> Self {
        Self {
            revision: snapshot.cursor.revision,
            control_only: true,
            sessions: snapshot
                .sessions
                .iter()
                .map(|session| (session.key.clone(), Arc::new(session.workspace_control())))
                .collect(),
            ..Self::default()
        }
    }

    pub(super) fn prepare(&self, event: BackendEvent) -> BackendEvent {
        if self.control_only
            && let BackendEvent::SessionChanged(session) = event
        {
            return BackendEvent::SessionChanged(Arc::new(session.workspace_control()));
        }
        event
    }

    /// Omitted metadata-mode events must not advance the delivered baseline.
    pub(super) fn observes(&self, event: &BackendEvent) -> bool {
        !self.metadata
            || matches!(
                event,
                BackendEvent::SessionChanged(_)
                    | BackendEvent::SessionRemoved(_)
                    | BackendEvent::SessionReleased(_)
                    | BackendEvent::WorkspaceReleased(_)
            )
    }
    /// The revision this subscription has delivered; patches never cross it.
    pub(super) const fn revision(&self) -> u64 {
        self.revision
    }
    /// `revision` is the delivered cursor of the event being encoded. It is the
    /// delta's own sequence, so a receiving client can check both ends of the
    /// interval before applying any field.
    pub(super) fn encode(
        &self,
        event: &BackendEvent,
        revision: u64,
    ) -> Result<WireSubscriptionEventBody, WireBackendError> {
        if self.metadata {
            return match event {
                BackendEvent::SessionChanged(next) => {
                    Ok(WireSubscriptionEventBody::SessionMetadataChanged {
                        session: Box::new(octarium_wire::session::WireSessionMetadata::from(
                            next.as_ref(),
                        )),
                    })
                }
                _ if self.observes(event) => wire_event(event.clone()),
                _ => Err(WireBackendError::invalid(
                    "event is not part of metadata observation",
                )),
            };
        }
        if let BackendEvent::SessionChanged(next) = event
            && let Some(before) = self.sessions.get(&next.key)
        {
            return Ok(WireSubscriptionEventBody::SessionUpdated {
                update: Box::new(
                    octarium_wire::session::WireSessionUpdate::between_with_stream_delta(
                        before,
                        next,
                        self.revision,
                        Some(revision),
                    )?,
                ),
            });
        }
        wire_event(event.clone())
    }
    pub(super) fn commit(&mut self, event: BackendEvent, revision: u64) {
        if self.metadata {
            self.revision = revision;
            return;
        }
        match event {
            BackendEvent::SessionChanged(session) => {
                self.sessions.insert(session.key.clone(), session);
            }
            BackendEvent::SessionRemoved(session) => {
                self.sessions.remove(&session);
            }
            BackendEvent::SessionReleased(lease) => {
                self.sessions.remove(&lease.session);
            }
            BackendEvent::WorkspaceReleased(workspace) => {
                self.sessions.retain(|key, _| key.workspace != workspace);
            }
            _ => {}
        }
        self.revision = revision;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use octarium_api::{
        BackendId, ServiceId, SessionKey, WorkspaceKey,
        events::BackendEvent,
        identity::EventCursor,
        snapshots::{BackendSnapshot, SessionCommandInventory, SessionSnapshot},
    };
    use octarium_domain::{SessionId, workspace::WorkspaceId};
    use octarium_wire::{
        ids::WireSessionKey,
        lifecycle::{WireSubscriptionEventBody, WireSubscriptionResource},
    };

    use super::{
        super::codec::{backend_event_requested, event_requested, wire_event},
        SubscriptionPatchState,
    };

    fn snapshot() -> SessionSnapshot {
        let key = SessionKey {
            workspace: WorkspaceKey {
                backend: BackendId::parse("local").unwrap(),
                workspace: WorkspaceId::new(),
            },
            session: SessionId::new("session"),
        };
        SessionSnapshot {
            reading_window: None,
            read_state: Default::default(),
            summary: octarium_domain::SessionSummary {
                id: key.session.clone(),
                session_file: None,
                workspace_root: "/tmp/session-update".into(),
                name: None,
                name_display: None,
                first_message: None,
                last_activity: 0,
                runtime_state: octarium_domain::RuntimeState::Idle,
                unread_activity: false,
            },
            key,
            opening: None,
            generation: Some(1),
            input_capabilities: None,
            permissions: vec![],
            permission_timeout: None,
            commands: None,
            transition_prepared: false,
            extension_request_version: None,
            editor_text: None,
            revision: 1,
            transcript: Default::default(),
            conversation: (&octarium_domain::ConversationState::default()).into(),
            settings: Default::default(),
            runtime: octarium_domain::RuntimeState::Idle,
            queue: vec![],
            queue_state: None,
        }
    }

    fn backend(session: SessionSnapshot) -> BackendSnapshot {
        BackendSnapshot {
            cursor: EventCursor {
                service: ServiceId {
                    backend: session.key.workspace.backend.clone(),
                    epoch: 7,
                },
                revision: 10,
            },
            registry: Default::default(),
            sessions: vec![Arc::new(session)],
            terminal_agents: vec![],
            queue_recoveries: vec![],
        }
    }

    #[test]
    fn baselines_are_subscription_local_and_advance_only_after_delivery() {
        let before = snapshot();
        let initial = backend(before.clone());
        let mut first = SubscriptionPatchState::new(&initial);
        let second = SubscriptionPatchState::new(&initial);
        let mut catalog = before.clone();
        catalog.commands = Some(SessionCommandInventory::new(1, vec![]));
        let event = BackendEvent::SessionChanged(Arc::new(catalog.clone()));
        let encoded = first.encode(&event, 11).unwrap();
        assert_eq!(
            encoded,
            first.encode(&event, 11).unwrap(),
            "preparation does not commit delivery"
        );
        let WireSubscriptionEventBody::SessionUpdated { update } = encoded else {
            panic!("patch")
        };
        assert_eq!(update.base_revision, 10);
        assert!(
            update.conversation.is_none()
                && update.transcript.is_none()
                && update.settings.is_none()
        );
        assert_eq!(update.apply(&before).unwrap(), catalog);
        first.commit(event, 14); // Filtered streams may skip revisions.
        let mut settings = catalog.clone();
        settings.settings.context = 2;
        let event = BackendEvent::SessionChanged(Arc::new(settings.clone()));
        let WireSubscriptionEventBody::SessionUpdated { update } =
            first.encode(&event, 15).unwrap()
        else {
            panic!("patch")
        };
        assert_eq!(update.base_revision, 14);
        assert_eq!(
            update.fields.commands,
            octarium_wire::session::WireFieldUpdate::Unchanged
        );
        assert_eq!(update.apply(&catalog).unwrap(), settings);
        let WireSubscriptionEventBody::SessionUpdated { update } =
            second.encode(&event, 11).unwrap()
        else {
            panic!("patch")
        };
        assert_eq!(update.base_revision, 10);
        assert_ne!(
            update.fields.commands,
            octarium_wire::session::WireFieldUpdate::Unchanged
        );
        assert_eq!(update.apply(&before).unwrap(), settings);
    }

    #[test]
    fn removing_or_releasing_a_baseline_requires_a_new_full_session() {
        for release_workspace in [false, true] {
            let before = snapshot();
            let mut updates = SubscriptionPatchState::new(&backend(before.clone()));
            updates.commit(
                if release_workspace {
                    BackendEvent::WorkspaceReleased(before.key.workspace.clone())
                } else {
                    BackendEvent::SessionRemoved(before.key.clone())
                },
                11,
            );
            assert!(matches!(
                updates
                    .encode(&BackendEvent::SessionChanged(Arc::new(before)), 12)
                    .unwrap(),
                WireSubscriptionEventBody::SessionChanged { .. }
            ));
        }
    }

    #[test]
    fn workspace_controls_strip_body_before_diffing_and_preserve_completion() {
        use octarium_domain::session::projection::{StreamingMessage, WorkCompletion};
        use octarium_wire::session::WireSessionSnapshot;

        let before = snapshot();
        let mut after = before.clone();
        after.conversation.streaming = Some(StreamingMessage::default());
        after.transcript.stream = 11;
        after.conversation.work_completion = Some(WorkCompletion {
            duration: std::time::Duration::from_secs(9),
            failed: false,
        });
        after.summary.unread_activity = true;
        after.revision += 1;
        let state = SubscriptionPatchState::workspace_control(&backend(before.clone()));
        let prepared = state.prepare(BackendEvent::SessionChanged(Arc::new(after.clone())));
        let WireSubscriptionEventBody::SessionUpdated { update } =
            state.encode(&prepared, 11).unwrap()
        else {
            panic!("expected patch")
        };
        let initial: SessionSnapshot = WireSessionSnapshot::try_from(&before.workspace_control())
            .unwrap()
            .try_into()
            .unwrap();
        let merged = update.apply(&initial).unwrap();
        assert_eq!(merged, after.workspace_control());
        assert_eq!(
            merged.conversation.work_completion,
            after.conversation.work_completion
        );
        assert!(merged.summary.unread_activity);
        assert!(merged.conversation.streaming.is_none());
        assert_eq!(merged.transcript, Default::default());
    }

    #[test]
    fn session_subscriptions_receive_their_workspace_release() {
        let before = snapshot();
        let resources = vec![WireSubscriptionResource::Session(WireSessionKey::from(
            &before.key,
        ))];
        let event = BackendEvent::WorkspaceReleased(before.key.workspace.clone());
        assert!(backend_event_requested(&resources, &event));
        assert!(event_requested(&resources, &wire_event(event).unwrap()));
    }

    #[test]
    fn timeline_appends_only_against_the_delivered_session_baseline() {
        use octarium_domain::{
            TimelineItem,
            session::message::{ContentBlock, MessageRole, NormalizedMessage},
        };
        use octarium_wire::conversation::WireTimelinePatch;

        fn timeline_message(id: &str) -> TimelineItem {
            let mut message = NormalizedMessage::new(
                MessageRole::Assistant,
                vec![ContentBlock::Text(id.into())],
                serde_json::json!({}),
            );
            message.source_entry_id = Some(id.into());
            TimelineItem::Message(message)
        }

        let mut before = snapshot();
        before.conversation.timeline = vec![timeline_message("a"), timeline_message("b")];
        before.conversation.timeline_sequences = vec![Some(1), Some(2)];
        let initial = backend(before.clone());
        let mut state = SubscriptionPatchState::new(&initial);

        let mut after = before.clone();
        after.conversation.timeline.push(timeline_message("c"));
        after.conversation.timeline_sequences.push(Some(3));
        let event = BackendEvent::SessionChanged(Arc::new(after.clone()));
        let WireSubscriptionEventBody::SessionUpdated { update } =
            state.encode(&event, 11).unwrap()
        else {
            panic!("patch")
        };
        assert_eq!(update.base_revision, 10);
        assert!(matches!(
            update.conversation.as_ref().unwrap().timeline,
            WireTimelinePatch::Append(_)
        ));
        assert_eq!(update.apply(&before).unwrap(), after);
        state.commit(event, 11);

        let mut third = after.clone();
        third.conversation.timeline.push(timeline_message("d"));
        third.conversation.timeline_sequences.push(Some(4));
        let event = BackendEvent::SessionChanged(Arc::new(third.clone()));
        let WireSubscriptionEventBody::SessionUpdated { update } =
            state.encode(&event, 12).unwrap()
        else {
            panic!("patch")
        };
        assert_eq!(update.base_revision, 11);
        let WireTimelinePatch::Append(append) = &update.conversation.as_ref().unwrap().timeline
        else {
            panic!("append")
        };
        assert_eq!(
            append.after.identity,
            octarium_wire::conversation::WireTimelineEntryIdentity::SourceEntry("c".into())
        );
        assert_eq!(update.apply(&after).unwrap(), third);
    }

    #[test]
    fn a_streaming_token_append_is_delivered_as_a_suffix_delta() {
        use octarium_domain::session::{
            message::{ContentBlock, MessageDelta, MessageRole, NormalizedMessage},
            projection::StreamingMessage,
            provenance::StreamEpoch,
        };
        use octarium_wire::{
            conversation::WireConversationFieldUpdate, session::WireSessionUpdate,
        };

        let mut before = snapshot();
        let mut message =
            NormalizedMessage::new(MessageRole::Assistant, vec![], serde_json::Value::Null);
        message.observation_sequence = Some(11);
        let mut draft = StreamingMessage {
            message: Some(message),
            ..Default::default()
        };
        draft.blocks.insert(2, ContentBlock::Text("雪".repeat(512)));
        before.conversation.streaming = Some(draft);
        before.transcript.sources = 7;
        before.transcript.stream = 3;
        before.transcript.active = Some(StreamEpoch {
            epoch: 3,
            generation: before.generation,
            producer_message_id: None,
            role: MessageRole::Assistant,
            tool_call_id: None,
            tool_name: None,
            is_error: false,
        });

        // Encoding never changes the delivered baseline.
        let state = SubscriptionPatchState::new(&backend(before.clone()));

        let mut after = before.clone();
        after.transcript.stream += 1;
        after
            .conversation
            .streaming
            .as_mut()
            .unwrap()
            .apply_delta(MessageDelta::Text {
                index: 2,
                delta: " 🦀".into(),
            });

        let event = BackendEvent::SessionChanged(Arc::new(after.clone()));
        let WireSubscriptionEventBody::SessionUpdated { update } =
            state.encode(&event, 11).unwrap()
        else {
            panic!("patch")
        };

        let delta = update
            .stream_delta
            .as_ref()
            .expect("a suffix, not the draft");
        assert_eq!(delta.revision, 11);
        assert_eq!(delta.ops.len(), 1);
        assert_eq!(delta.ops[0].offset_bytes, "雪".len() * 512);
        assert_eq!(delta.ops[0].suffix, " 🦀");
        // The suffix replaces the whole-draft field, it does not accompany it.
        let conversation = update.conversation.as_ref().expect("conversation fields");
        assert_eq!(
            conversation.fields.streaming,
            WireConversationFieldUpdate::Unchanged
        );
        assert!(update.matches_delivery(10, 11));
        let encoded = serde_json::to_vec(&update).unwrap();
        assert_eq!(update.apply(&before).unwrap(), after);

        let legacy = WireSessionUpdate::between(&before, &after, 10).unwrap();
        assert!(legacy.stream_delta.is_none());
        assert!(encoded.len() < serde_json::to_vec(&legacy).unwrap().len());
    }
}
