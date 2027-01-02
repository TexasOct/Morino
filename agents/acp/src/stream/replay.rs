//! `session/load` is an authoritative history boundary, not a local prompt.
use std::collections::BTreeMap;

use agent_client_protocol::v1::schema::{self, SessionNotification};
use morino_domain::session::{
    event::SessionEvent,
    history::{EntryMeta, HistoryBatch, SessionEntry, SessionEntryKind},
    message::{ContentBlock, MessageRole, NormalizedMessage},
};
use serde_json::{Value, json};

use super::{StreamError, StreamEvent, StreamProjection, Turn, content};
use crate::{Event, storage::{ReplaySource, Store}};

pub(super) fn empty_history() -> HistoryBatch {
    HistoryBatch {
        entries: Vec::new(),
        leaf_id: None,
        usage: None,
        hooks: Vec::new(),
        hook_retention: None,
    }
}

impl StreamProjection {
    pub(super) fn replay(
        &mut self,
        updates: impl ReplaySource,
        scope: String,
    ) -> Result<(HistoryBatch, Vec<StreamEvent>), StreamError> {
        self.replaying = true;
        self.replay_scope = Some(scope);
        self.imported_message_keys.clear();
        self.loaded_message_ids.clear();
        self.continued_imported_messages.clear();
        let result = self.replay_updates(updates);
        self.imported_turn = if result.is_ok() {
            self.loaded_message_ids = self.imported_message_keys.keys().cloned().collect();
            self.turn.take()
        } else {
            self.turn = None;
            None
        };
        self.replaying = false;
        result
    }

    pub(super) fn is_imported_continuation(
        &self,
        update: &schema::SessionUpdate,
    ) -> Result<bool, StreamError> {
        if self.imported_turn.is_none() {
            return Ok(false);
        }
        Ok(match update {
            schema::SessionUpdate::AgentMessageChunk(chunk)
            | schema::SessionUpdate::AgentThoughtChunk(chunk) => {
                if self.turn.is_none() {
                    true
                } else if let Some(id) = &chunk.message_id {
                    // A loaded history ID is not sufficient: producers may reuse
                    // messageIds for a new live turn. Only a loaded message that
                    // already received a post-load continuation stays detached.
                    self.continued_imported_messages.contains(&id.to_string())
                } else {
                    false
                }
            }
            schema::SessionUpdate::ToolCall(call) => {
                if self.turn.is_none() {
                    true
                } else {
                    let source_id = call.tool_call_id.to_string();
                    self.imported_tools.contains(&source_id)
                        && self.tool(&source_id)?.is_some_and(|tool| !tool.ended)
                }
            }
            schema::SessionUpdate::ToolCallUpdate(update) => self
                .imported_tools
                .contains(&update.tool_call_id.to_string()),
            schema::SessionUpdate::Plan(_) => self.turn.is_none(),
            _ => false,
        })
    }

    pub(super) fn imported_continuation(
        &mut self,
        update: &SessionNotification,
    ) -> Result<Vec<SessionEvent>, StreamError> {
        let loaded_id = match &update.update {
            schema::SessionUpdate::AgentMessageChunk(chunk)
            | schema::SessionUpdate::AgentThoughtChunk(chunk) => {
                chunk.message_id.as_ref().and_then(|id| {
                    let id = id.to_string();
                    self.loaded_message_ids.contains(&id).then_some(id)
                })
            }
            _ => None,
        };
        let live = self.turn.take();
        self.turn = self.imported_turn.take();
        self.replaying = true;
        let previous = self
            .turn
            .as_ref()
            .map(|turn| turn.messages.clone())
            .unwrap_or_default();
        self.continuation_chunk = true;
        let mapped = self.notification(update);
        self.continuation_chunk = false;
        let mut entries = Vec::new();
        if mapped.is_ok() {
            let messages = self
                .turn
                .as_ref()
                .map(|turn| {
                    turn.messages
                        .iter()
                        .filter(|&(id, message)| previous.get(id) != Some(message))
                        .map(|(id, message)| (id.clone(), message.clone()))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            for (id, mut message) in messages {
                message.state = None;
                entries.push(self.entry(id, message));
            }
        }
        let spilled = (|| {
            if let Some(turn) = &mut self.turn {
                for (id, message) in &turn.messages {
                    self.tools
                        .put_message(id, message)
                        .map_err(StreamError::Storage)?;
                }
                turn.messages.clear();
            }
            Ok::<_, StreamError>(())
        })();
        self.imported_turn = self.turn.take();
        self.turn = live;
        self.replaying = false;
        let mut events = mapped?;
        spilled?;
        if let Some(id) = loaded_id {
            self.continued_imported_messages.insert(id);
        }
        events.retain(|event| {
            !matches!(
                event,
                SessionEvent::MessageStart { .. }
                    | SessionEvent::MessageUpdate { .. }
                    | SessionEvent::MessageEnd { .. }
            )
        });
        events.extend(entries);
        Ok(events)
    }

    fn replay_updates(
        &mut self,
        updates: impl ReplaySource,
    ) -> Result<(HistoryBatch, Vec<StreamEvent>), StreamError> {
        let mut batch = empty_history();
        let mut source = Vec::new();
        let mut positions = BTreeMap::<String, usize>::new();
        let fallback_keys = fallback_user_keys(&updates)?;
        let mut user_open: Option<(Option<String>, String)> = None;
        for position in 0..updates.len() {
            let update = updates.get(position).map_err(StreamError::Storage)?;
            if update.session_id != self.session {
                return Err(StreamError::ForeignSession);
            }
            match &update.update {
                schema::SessionUpdate::UserMessageChunk(chunk) => {
                    let source_id = chunk.message_id.as_ref().map(ToString::to_string);
                    let same_user = user_open
                        .as_ref()
                        .is_some_and(|(previous, _)| previous == &source_id);
                    if !same_user {
                        if let Some(turn) = &mut self.turn {
                            flush_turn(turn, &self.tools, &mut batch, &mut positions)?;
                        }
                        let id = if let Some(source_id) = &source_id {
                            self.key(&["history", "user", source_id])
                        } else {
                            self.key(&[
                                "history",
                                "anonymous-user",
                                fallback_keys
                                    .get(&position)
                                    .ok_or(StreamError::InvalidContent)?,
                            ])
                        };
                        self.turn = Some(Turn {
                            receipt: 0,
                            in_flight: Vec::new(),
                            id,
                            messages: BTreeMap::new(),
                            evicted: Vec::new(),
                            order: Vec::new(),
                            flushed_order_prefix: 0,
                            focus: None,
                            focus_message_id: None,
                            steered_focus_alias: None,
                            segment: 0,
                        });
                    }
                    let turn = self.turn.as_ref().ok_or(StreamError::NoActivePrompt)?;
                    let id = self.key(&[&turn.id, "user"]);
                    let mut message = if same_user {
                        let index = *positions.get(&id).ok_or(StreamError::InvalidContent)?;
                        let SessionEntryKind::Message(message) = &batch.entries[index].kind else {
                            return Err(StreamError::InvalidContent);
                        };
                        message.clone()
                    } else {
                        let mut message =
                            NormalizedMessage::new(MessageRole::User, Vec::new(), json!([]));
                        message.producer_message_id = Some(id.clone());
                        message
                    };
                    match (message.blocks.last_mut(), content::block(&chunk.content)?) {
                        (Some(ContentBlock::Text(previous)), ContentBlock::Text(delta)) => {
                            previous.push_str(&delta)
                        }
                        (_, block) => message.blocks.push(block),
                    }
                    message
                        .raw
                        .value_mut()
                        .as_array_mut()
                        .ok_or(StreamError::InvalidContent)?
                        .push(
                            serde_json::to_value(chunk).map_err(|_| StreamError::InvalidContent)?,
                        );
                    store(&mut batch, &mut positions, id.clone(), message)?;
                    user_open = Some((source_id, id));
                }
                schema::SessionUpdate::AgentMessageChunk(_)
                | schema::SessionUpdate::AgentThoughtChunk(_)
                | schema::SessionUpdate::ToolCall(_)
                | schema::SessionUpdate::ToolCallUpdate(_)
                | schema::SessionUpdate::Plan(_) => {
                    user_open = None;
                    if self.turn.is_none() {
                        let id = self.key(&["history", "detached"]);
                        self.turn = Some(Turn {
                            receipt: 0,
                            in_flight: Vec::new(),
                            id,
                            messages: BTreeMap::new(),
                            evicted: Vec::new(),
                            order: Vec::new(),
                            flushed_order_prefix: 0,
                            focus: None,
                            focus_message_id: None,
                            steered_focus_alias: None,
                            segment: 0,
                        });
                    }
                    // An ID-less assistant segment cannot span a tool boundary:
                    // merging it would move later text ahead of that tool.
                    // Flush pending turn accumulators at tool boundaries so batch
                    // ordering stays exact without O(N^2) per-chunk encoding.
                    if matches!(
                        update.update,
                        schema::SessionUpdate::ToolCall(_)
                            | schema::SessionUpdate::ToolCallUpdate(_)
                    ) {
                        {
                            let turn = self.turn.as_mut().ok_or(StreamError::NoActivePrompt)?;
                            flush_turn(turn, &self.tools, &mut batch, &mut positions)?;
                            turn.segment = turn.segment.saturating_add(1);
                            turn.focus = None;
                            turn.focus_message_id = None;
                            turn.steered_focus_alias = None;
                        }
                    }
                    for event in self.notification(&update)? {
                        match event {
                            SessionEvent::EntryAppended { entry } => {
                                if let SessionEntryKind::Message(message) = entry.kind {
                                    let id =
                                        entry.meta.id.clone().ok_or(StreamError::InvalidContent)?;
                                    store(&mut batch, &mut positions, id, message)?;
                                }
                            }
                            event @ SessionEvent::PlanUpdated(_) => {
                                source.push(StreamEvent::Session(event))
                            }
                            _ => {}
                        }
                    }
                    if let Some(turn) = &mut self.turn
                        && !turn.evicted.is_empty()
                    {
                        for (id, mut message) in turn.evicted.drain(..) {
                            message.state = None;
                            store(&mut batch, &mut positions, id, message)?;
                        }
                    }
                }
                schema::SessionUpdate::UsageUpdate(_) => {
                    for event in self.notification(&update)? {
                        if let SessionEvent::UsageUpdated(usage) = event {
                            batch.usage = Some(usage);
                        }
                    }
                }
                _ => source.push(StreamEvent::Source(Event::Update(Box::new(update)))),
            }
        }
        if let Some(turn) = &mut self.turn {
            flush_turn(turn, &self.tools, &mut batch, &mut positions)?;
        }
        let mut parent = None;
        for entry in &mut batch.entries {
            let SessionEntryKind::Message(message) = &entry.kind else {
                continue;
            };
            entry.meta = EntryMeta::new(
                entry.meta.id.clone(),
                parent,
                None,
                crate::history::encode(message),
            );
            parent = entry.meta.id.clone();
        }
        self.history_parents = batch
            .entries
            .iter()
            .filter_map(|entry| {
                entry
                    .meta
                    .id
                    .clone()
                    .map(|id| (id, entry.meta.parent_id.clone()))
            })
            .collect();
        // Retain every imported assistant accumulator, not only the last turn.
        // Explicit producer IDs may receive a suffix after the load frontier.
        if let Some(turn) = &mut self.turn {
            for entry in &batch.entries {
                if let SessionEntryKind::Message(message) = &entry.kind
                    && message.role == MessageRole::Assistant
                    && message.raw.value().get("replayed").and_then(Value::as_bool) == Some(true)
                    && let Some(id) = &entry.meta.id
                {
                    self.tools
                        .put_message(id, message)
                        .map_err(StreamError::Storage)?;
                }
            }
            turn.messages.clear();
            turn.evicted.clear();
        }
        batch.leaf_id = parent.clone();
        self.parent = parent;
        Ok((batch, source))
    }
}

/// ID-less user chunks have no producer identity. Use the complete contiguous
/// source run plus its equal-run occurrence, never a global replay position.
fn fallback_user_keys(updates: &impl ReplaySource) -> Result<BTreeMap<usize, String>, StreamError> {
    use sha2::{Digest, Sha256};
    let mut keys = BTreeMap::new();
    let mut occurrences = BTreeMap::<String, usize>::new();
    let mut index = 0;
    while index < updates.len() {
        if !matches!(&updates.get(index).map_err(StreamError::Storage)?.update, schema::SessionUpdate::UserMessageChunk(chunk) if chunk.message_id.is_none())
        {
            index += 1;
            continue;
        }
        let start = index;
        let mut digest = Sha256::new();
        // Hash the exact JSON sequence incrementally; never allocate an entire
        // contiguous anonymous run merely to identify it.
        digest.update(b"[");
        while index < updates.len() {
            let update = updates.get(index).map_err(StreamError::Storage)?;
            if !matches!(&update.update, schema::SessionUpdate::UserMessageChunk(chunk) if chunk.message_id.is_none())
            {
                break;
            }
            if index > start {
                digest.update(b",");
            }
            digest.update(serde_json::to_vec(&update).map_err(|_| StreamError::InvalidContent)?);
            index += 1;
        }
        digest.update(b"]");
        let digest: String = digest
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let occurrence = occurrences.entry(digest.clone()).or_default();
        keys.insert(start, format!("{digest}:{}", *occurrence));
        *occurrence += 1;
    }
    Ok(keys)
}

fn flush_turn(
    turn: &mut Turn,
    tools: &Store,
    batch: &mut HistoryBatch,
    positions: &mut BTreeMap<String, usize>,
) -> Result<(), StreamError> {
    // Store in producer arrival order. BTreeMap iteration would reorder
    // distinct messageIds lexicographically inside one segment.
    let order = std::mem::take(&mut turn.order);
    for id in order {
        let mut message = match turn.messages.remove(&id) {
            Some(message) => message,
            None => match tools.message(&id).map_err(StreamError::Storage)? {
                Some(message) => message,
                None => continue,
            },
        };
        // Historical chunks alone prove no prompt outcome.
        message.state = None;
        store(batch, positions, id, message)?;
    }
    turn.messages.clear();
    turn.evicted.clear();
    Ok(())
}

fn store(
    batch: &mut HistoryBatch,
    positions: &mut BTreeMap<String, usize>,
    id: String,
    mut message: NormalizedMessage,
) -> Result<(), StreamError> {
    message.source_entry_id = Some(id.clone());
    let encoded = crate::history::encode(&message);
    let entry = SessionEntry {
        meta: EntryMeta::new(Some(id.clone()), None, None, encoded),
        kind: SessionEntryKind::Message(message),
    };
    if let Some(index) = positions.get(&id) {
        batch.entries[*index] = entry;
    } else {
        positions.insert(id, batch.entries.len());
        batch.entries.push(entry);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use morino_domain::session::{activity::ActivityState, message::ContentBlock};
    use serde_json::{Value, json};

    use super::*;

    mod capacity {
        use std::time::Duration;

        use agent_client_protocol::AcpAgentConfig;
        use morino_domain::{ConversationState, session::history::SessionEntryKind};

        use super::*;
        use crate::{connection::SessionOptions, stream::AcpStream};

        #[test]
        fn cold_messages_and_tools_survive_old_lifetime_limits_and_keep_exact_joins() {
            let mut projection =
                StreamProjection::new(schema::SessionId::new("native"), "spill".into());
            projection
                .begin_prompt(
                    1,
                    &[schema::ContentBlock::Text(schema::TextContent::new(
                        "begin",
                    ))],
                )
                .unwrap();
            for index in 0..600 {
                let mut value = text(
                    "agent_thought_chunk",
                    &format!("{index}:{}", "x".repeat(20 * 1024)),
                );
                value["messageId"] = json!(format!("message-{index}"));
                projection
                    .notification(&updates(vec![value]).remove(0))
                    .unwrap();
                assert!(projection.turn.as_ref().unwrap().messages.len() <= 16);
            }
            let mut original_join = None;
            for index in 0..1100 {
                let value = json!({"sessionUpdate":"tool_call","toolCallId":format!("tool-{index}"),
                    "title":"Read", "kind":"read", "status":"in_progress", "rawInput":{"path":format!("file-{index}")}});
                let events = projection
                    .notification(&updates(vec![value]).remove(0))
                    .unwrap();
                if index == 0 {
                    original_join = events.iter().find_map(|event| match event {
                        SessionEvent::ToolStart { tool_call_id, .. } => Some(tool_call_id.clone()),
                        _ => None,
                    });
                }
            }
            let late = json!({"sessionUpdate":"tool_call_update", "toolCallId":"tool-0", "status":"completed",
                "content":[{"type":"content","content":{"type":"text","text":"late exact output"}}]});
            let events = projection
                .notification(&updates(vec![late]).remove(0))
                .unwrap();
            assert!(events.iter().any(|event| matches!(event, SessionEvent::ToolEnd { tool_call_id, .. } if Some(tool_call_id) == original_join.as_ref())));
            assert!(projection.tool("tool-1099").unwrap().is_some());
            let terminal = projection
                .finish_prompt(
                    1,
                    &Ok(schema::PromptResponse::new(schema::StopReason::EndTurn)),
                )
                .unwrap();
            let ended: Vec<_> = terminal
                .iter()
                .filter_map(|event| match event {
                    SessionEvent::MessageEnd { message } => Some(message),
                    _ => None,
                })
                .collect();
            assert_eq!(ended.len(), 600);
            for (index, message) in ended.iter().enumerate() {
                assert_eq!(
                    message.blocks,
                    vec![ContentBlock::Thinking(format!(
                        "{index}:{}",
                        "x".repeat(20 * 1024)
                    ))]
                );
                assert_eq!(message.state, Some(ActivityState::Succeeded));
            }
            assert!(projection.turn.is_none());
        }

        #[test]
        fn a_broken_cold_record_still_settles_every_exact_preview_once() {
            let mut projection =
                StreamProjection::new(schema::SessionId::new("native"), "failure".into());
            let mut state = ConversationState::default();
            for event in projection
                .begin_prompt(
                    1,
                    &[schema::ContentBlock::Text(schema::TextContent::new(
                        "begin",
                    ))],
                )
                .unwrap()
            {
                state.apply(event);
            }
            for index in 0..20 {
                let mut value = text("agent_thought_chunk", &format!("thought-{index}"));
                value["messageId"] = json!(format!("message-{index}"));
                for event in projection
                    .notification(&updates(vec![value]).remove(0))
                    .unwrap()
                {
                    state.apply(event);
                }
            }
            let turn = projection.turn.as_ref().unwrap();
            let cold = turn
                .order
                .iter()
                .find(|key| !turn.messages.contains_key(*key))
                .unwrap()
                .clone();
            projection
                .tools
                .put(
                    "messages",
                    &cold,
                    &json!({"invalid":"unreadable normalized record"}),
                )
                .unwrap();
            assert!(matches!(
                projection.finish_prompt(
                    1,
                    &Ok(schema::PromptResponse::new(schema::StopReason::EndTurn))
                ),
                Err(StreamError::Storage(_))
            ));
            assert!(
                projection.turn.is_some(),
                "a failed read must not consume the receipt"
            );
            let terminal = projection.refuse_prompt("cold history unavailable".into());
            assert_eq!(
                terminal
                    .iter()
                    .filter(|event| matches!(event, SessionEvent::MessageEnd { .. }))
                    .count(),
                20
            );
            assert_eq!(
                terminal
                    .iter()
                    .filter(|event| matches!(event, SessionEvent::AgentSettled))
                    .count(),
                1
            );
            for event in terminal {
                state.apply(event);
            }
            assert!(state.streaming.is_none());
            assert!(state.suspended_streams.is_empty());
            assert_eq!(
                state.phase,
                morino_domain::session::conversation::ConversationPhase::Failed
            );
            assert!(projection.refuse_prompt("same fault".into()).is_empty());
        }

        fn completion_stream(count: usize) -> (AcpStream, ConversationState, tempfile::TempDir) {
            let directory = tempfile::tempdir().unwrap();
            let config = AcpAgentConfig::new("python3").args([
                format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR")),
                "complete".into(),
            ]);
            let mut stream = AcpStream::connect(
                config,
                SessionOptions::new(directory.path()),
                "completion".into(),
            )
            .unwrap();
            let mut state = ConversationState::default();
            for event in stream
                .projection
                .begin_prompt(
                    1,
                    &[schema::ContentBlock::Text(schema::TextContent::new(
                        "begin",
                    ))],
                )
                .unwrap()
            {
                state.apply(event);
            }
            for index in 0..count {
                let notification =
                    serde_json::from_value(json!({"sessionId":stream.session_id(),"update":{
                        "sessionUpdate":"agent_thought_chunk", "messageId":format!("message-{index}"),
                        "content":{"type":"text","text":format!("thought-{index}")}
                    }}))
                    .unwrap();
                let events = stream.projection.notification(&notification).unwrap();
                if count <= 40 {
                    for event in events {
                        state.apply(event);
                    }
                }
            }
            stream.pending.clear();
            stream.sources.push_back(Event::PromptFinished {
                id: 1,
                result: Ok(schema::PromptResponse::new(schema::StopReason::EndTurn)),
            });
            stream.sources.push_back(Event::ForeignSession {
                session: schema::SessionId::new("later-source"),
            });
            stream.batch_open = true;
            (stream, state, directory)
        }

        #[test]
        fn large_prompt_completion_is_drained_before_its_receipt_without_expanding_the_queue() {
            let (mut stream, _state, _directory) = completion_stream(2100);
            let mut ended = 0;
            let mut settled = 0;
            let mut receipt = 0;
            let mut later = 0;
            while let Some(event) = stream.next_in_batch() {
                assert!(
                    stream.pending.len() <= 3,
                    "cold transcript must not become an unbounded pending queue"
                );
                match event {
                    StreamEvent::Session(event) => {
                        if let SessionEvent::MessageEnd { message } = &event {
                            assert_eq!(
                                message.blocks,
                                vec![ContentBlock::Thinking(format!("thought-{ended}"))]
                            );
                            assert_eq!(message.state, Some(ActivityState::Succeeded));
                            ended += 1;
                        }
                        if matches!(event, SessionEvent::AgentSettled) {
                            settled += 1;
                        }
                    }
                    StreamEvent::Source(Event::PromptFinished { id: 1, .. }) => {
                        assert_eq!((ended, settled), (2100, 1));
                        receipt += 1;
                    }
                    StreamEvent::Source(Event::ForeignSession { .. }) => {
                        assert_eq!(receipt, 1);
                        later += 1;
                    }
                    other => panic!("unexpected completion event: {other:?}"),
                }
            }
            assert_eq!((ended, settled, receipt, later), (2100, 1, 1, 1));
            assert!(stream.projection.turn.is_none());
            assert!(!stream.batch_pending());
        }

        #[test]
        fn incremental_cold_read_failure_retires_previews_before_one_refusal_and_original_receipt()
        {
            let (mut stream, mut state, _directory) = completion_stream(40);
            let cold = stream.projection.turn.as_ref().unwrap().order[1].clone();
            stream
                .projection
                .tools
                .put("messages", &cold, &json!({"invalid":"cold record"}))
                .unwrap();
            let mut ended = 0;
            let mut failed = 0;
            let mut settled = 0;
            let mut refused = 0;
            let mut receipt = 0;
            while let Some(event) = stream.next_in_batch() {
                assert!(stream.pending.len() <= 3);
                match event {
                    StreamEvent::Session(event) => {
                        if let SessionEvent::MessageEnd { message } = &event {
                            if ended != 1 {
                                assert_eq!(
                                    message.blocks,
                                    vec![ContentBlock::Thinking(format!("thought-{ended}"))],
                                    "an unrelated cold-record fault must not erase readable content"
                                );
                            }
                            ended += 1;
                            failed += usize::from(message.state == Some(ActivityState::Failed));
                        }
                        if matches!(event, SessionEvent::AgentSettled) {
                            settled += 1;
                        }
                        state.apply(event);
                    }
                    StreamEvent::Refused(StreamError::Storage(_)) => {
                        assert_eq!((ended, settled), (40, 1));
                        refused += 1;
                    }
                    StreamEvent::Source(Event::PromptFinished { id: 1, .. }) => {
                        assert_eq!(refused, 1);
                        receipt += 1;
                    }
                    StreamEvent::Source(Event::ForeignSession { .. }) => assert_eq!(receipt, 1),
                    other => panic!("unexpected failure event: {other:?}"),
                }
            }
            assert_eq!(
                (ended, failed, settled, refused, receipt),
                (40, 39, 1, 1, 1)
            );
            assert!(stream.projection.turn.is_none());
            assert!(state.streaming.is_none());
            assert!(state.suspended_streams.is_empty());
            assert_eq!(
                state.phase,
                morino_domain::session::conversation::ConversationPhase::Failed
            );
            assert!(stream.poisoned);
        }

        #[test]
        fn large_imported_message_and_diffs_succeed_without_capacity_errors() {
            let values = (0..70)
                .map(|_| text("user_message_chunk", &"x".repeat(128 * 1024)))
                .collect();
            let mut projection =
                StreamProjection::new(schema::SessionId::new("native"), "large-replay".into());
            let (batch, _) = projection
                .replay(updates(values), "authority".into())
                .expect("replaying > 8 MiB message must succeed");
            assert_eq!(batch.entries.len(), 1);
            let SessionEntryKind::Message(message) = &batch.entries[0].kind else {
                panic!("expected message entry");
            };
            assert_eq!(message.plain_text().len(), 70 * 128 * 1024);

            // Live projection of > 1 MiB and > 8 MiB diffs must succeed.
            let mut live =
                StreamProjection::new(schema::SessionId::new("native"), "large-diff".into());
            live.begin_prompt(
                1,
                &[schema::ContentBlock::Text(schema::TextContent::new(
                    "edit",
                ))],
            )
            .unwrap();
            let one_mib_diff = json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "diff-1m",
                "title": "Edit mount.rs",
                "kind": "edit",
                "status": "completed",
                "content": [{
                    "type": "diff",
                    "path": "/tmp/mount.rs",
                    "oldText": "a".repeat(540 * 1024),
                    "newText": "b".repeat(540 * 1024)
                }]
            });
            let events = live
                .notification(&updates(vec![one_mib_diff.clone()]).remove(0))
                .expect("live > 1 MiB diff must succeed");
            assert!(
                events
                    .iter()
                    .any(|event| matches!(event, SessionEvent::ToolEnd { .. }))
            );
            let nine_mib_diff = json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "diff-9m",
                "title": "Edit giant.rs",
                "kind": "edit",
                "status": "completed",
                "content": [{
                    "type": "diff",
                    "path": "/tmp/giant.rs",
                    "oldText": "a".repeat(5 * 1024 * 1024),
                    "newText": "b".repeat(5 * 1024 * 1024)
                }]
            });
            let events = live
                .notification(&updates(vec![nine_mib_diff.clone()]).remove(0))
                .expect("live > 8 MiB diff must succeed");
            assert!(
                events
                    .iter()
                    .any(|event| matches!(event, SessionEvent::ToolEnd { .. }))
            );

            // Replay of > 1 MiB and > 8 MiB diffs must succeed too.
            let mut replay =
                StreamProjection::new(schema::SessionId::new("native"), "large-diff-replay".into());
            let (batch, _) = replay
                .replay(updates(vec![one_mib_diff, nine_mib_diff]), "authority".into())
                .expect("replay of > 1 MiB and > 8 MiB diffs must succeed");
            assert_eq!(batch.entries.len(), 4);
        }

        #[test]
        fn large_multi_chunk_replay_keeps_compact_metadata_and_lossless_content() {
            let mut values = Vec::new();
            for _ in 0..400 {
                let mut value = text("agent_message_chunk", &"a".repeat(1024));
                value["messageId"] = json!("big-msg");
                values.push(value);
            }
            let mut projection =
                StreamProjection::new(schema::SessionId::new("native"), "compact".into());
            let (batch, _) = projection
                .replay(updates(values), "authority".into())
                .unwrap();
            assert_eq!(batch.entries.len(), 1);
            let SessionEntryKind::Message(message) = &batch.entries[0].kind else {
                panic!("expected message entry");
            };
            assert_eq!(message.plain_text().len(), 400 * 1024);
            assert_eq!(message.raw.value()["replayed"], json!(true));
            assert_eq!(message.raw.value()["chunkCount"], json!(400));
            assert!(
                message.raw.value().get("chunks").is_none(),
                "replayed entries must not retain raw chunk arrays"
            );
        }

        #[test]
        fn large_tool_replay_compacts_raw_metadata_while_preserving_blocks_and_arguments() {
            let large_output = "o".repeat(200 * 1024);
            let large_input = "i".repeat(64 * 1024);
            let values = vec![json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "big-tool",
                "title": "Run big command",
                "kind": "execute",
                "status": "completed",
                "rawInput": { "command": large_input },
                "content": [{ "type": "content", "content": { "type": "text", "text": large_output } }],
                "rawOutput": { "stdout": large_output }
            })];
            let mut projection =
                StreamProjection::new(schema::SessionId::new("native"), "compact-tool".into());
            let (batch, _) = projection
                .replay(updates(values), "authority".into())
                .unwrap();
            assert_eq!(batch.entries.len(), 2);
            let SessionEntryKind::Message(call_msg) = &batch.entries[0].kind else {
                panic!("expected tool call entry");
            };
            let SessionEntryKind::Message(result_msg) = &batch.entries[1].kind else {
                panic!("expected tool result entry");
            };
            assert!(call_msg.raw.value().get("rawInput").is_none());
            assert!(call_msg.raw.value().get("rawOutput").is_none());
            assert!(call_msg.raw.value().get("content").is_none());
            assert!(result_msg.raw.value().get("rawOutput").is_none());
            assert!(result_msg.raw.value().get("content").is_none());
            assert!(call_msg.raw.json_len() < 1024);
            assert!(result_msg.raw.json_len() < 1024);
            assert!(matches!(
                &call_msg.blocks[0],
                ContentBlock::ToolCall { arguments, .. }
                    if arguments.value()["command"].as_str().map(str::len) == Some(64 * 1024)
            ));
            assert_eq!(result_msg.plain_text().len(), 200 * 1024);
        }

        #[test]
        fn benign_trailing_updates_and_late_tool_metadata_are_ignored_without_poisoning_stream() {
            let directory = tempfile::tempdir().unwrap();
            let config = AcpAgentConfig::new("python3").args([
                format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR")),
                "complete".into(),
            ]);
            let mut stream = AcpStream::connect(
                config,
                SessionOptions::new(directory.path()),
                "benign-ignore".into(),
            )
            .unwrap();
            stream
                .prompt(vec![schema::ContentBlock::Text(schema::TextContent::new(
                    "first",
                ))])
                .unwrap();

            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            let mut finished_first = false;
            while !finished_first {
                for event in stream.poll() {
                    match event {
                        StreamEvent::Refused(error) => panic!("unexpected refusal: {error}"),
                        StreamEvent::Source(Event::PromptFinished {
                            id: 1,
                            result: Ok(_),
                        }) => {
                            finished_first = true;
                        }
                        _ => {}
                    }
                }
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(stream.projection.turn.is_none());

            let session_id = stream.session_id().clone();
            let late_tool_meta: schema::SessionNotification = serde_json::from_value(json!({
                "sessionId": session_id,
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "tool-1",
                    "_meta": {"terminal_exit": {"terminal_id": "term-1", "exit_code": 0}}
                }
            }))
            .unwrap();
            let trailing_chunk: schema::SessionNotification = serde_json::from_value(json!({
                "sessionId": stream.session_id(),
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "trailing"}
                }
            }))
            .unwrap();

            stream
                .sources
                .push_back(Event::Update(Box::new(late_tool_meta)));
            stream
                .sources
                .push_back(Event::Update(Box::new(trailing_chunk)));
            stream.batch_open = true;

            let drained = stream.poll();
            assert!(!stream.poisoned);
            assert!(
                !drained
                    .iter()
                    .any(|event| matches!(event, StreamEvent::Refused(_)))
            );
            assert!(drained.iter().any(|event| matches!(
                event,
                StreamEvent::Ignored(StreamError::LateEndedToolUpdate)
            )));
            assert!(
                drained.iter().any(|event| matches!(
                    event,
                    StreamEvent::Ignored(StreamError::NoActivePrompt)
                ))
            );

            stream
                .prompt(vec![schema::ContentBlock::Text(schema::TextContent::new(
                    "second",
                ))])
                .unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            let mut finished_second = false;
            while !finished_second {
                for event in stream.poll() {
                    match event {
                        StreamEvent::Refused(error) => panic!("unexpected refusal: {error}"),
                        StreamEvent::Source(Event::PromptFinished {
                            id: 2,
                            result: Ok(_),
                        }) => {
                            finished_second = true;
                        }
                        _ => {}
                    }
                }
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(!stream.poisoned);
            stream.shutdown(Duration::from_secs(3)).unwrap();
        }
    }

    fn updates(values: Vec<Value>) -> Vec<schema::SessionNotification> {
        values
            .into_iter()
            .map(|update| {
                serde_json::from_value(json!({"sessionId":"native","update":update})).unwrap()
            })
            .collect()
    }
    fn text(kind: &str, value: &str) -> Value {
        json!({"sessionUpdate":kind,"content":{"type":"text","text":value}})
    }
    fn messages(batch: &HistoryBatch) -> Vec<&NormalizedMessage> {
        batch
            .entries
            .iter()
            .map(|entry| match &entry.kind {
                SessionEntryKind::Message(message) => message,
                _ => panic!("expected message"),
            })
            .collect()
    }
    fn project(
        attachment: &str,
        values: Vec<Value>,
    ) -> (StreamProjection, HistoryBatch, Vec<StreamEvent>) {
        let mut projection =
            StreamProjection::new(schema::SessionId::new("native"), attachment.into());
        let (batch, events) = projection
            .replay(updates(values), "authority".into())
            .unwrap();
        (projection, batch, events)
    }

    #[test]
    fn chronological_segments_and_explicit_user_ids_survive_repeated_loads() {
        let mut first_user = text("user_message_chunk", "hello ");
        first_user["messageId"] = json!("user-a");
        let mut second_chunk = text("user_message_chunk", "world");
        second_chunk["messageId"] = json!("user-a");
        let mut next_user = text("user_message_chunk", "distinct user");
        next_user["messageId"] = json!("user-b");
        let values = vec![
            first_user,
            second_chunk,
            next_user,
            text("agent_message_chunk", "before"),
            json!({"sessionUpdate":"tool_call","toolCallId":"read","title":"Read","kind":"read","status":"in_progress","rawInput":{"path":"a"}}),
            json!({"sessionUpdate":"tool_call_update","toolCallId":"read","status":"completed","content":[{"type":"content","content":{"type":"text","text":"contents"}}]}),
            text("agent_message_chunk", "after"),
        ];
        let (_, batch, events) = project("attachment-a", values.clone());
        let (_, again, _) = project("attachment-b", values);
        assert_eq!(
            batch, again,
            "a new attachment must not replace historical identities"
        );
        assert!(
            events.is_empty(),
            "load must not invent live turn or completion events"
        );
        let messages = messages(&batch);
        assert_eq!(messages.len(), 6);
        assert_eq!(
            messages[0].blocks,
            vec![ContentBlock::Text("hello world".into())]
        );
        assert_eq!(
            messages[1].blocks,
            vec![ContentBlock::Text("distinct user".into())]
        );
        assert_eq!(
            messages[2].blocks,
            vec![ContentBlock::Text("before".into())]
        );
        assert!(matches!(
            messages[3].blocks[0],
            ContentBlock::ToolCall { .. }
        ));
        assert_eq!(messages[4].role, MessageRole::ToolResult);
        assert_eq!(messages[4].state, Some(ActivityState::Succeeded));
        assert_eq!(messages[5].blocks, vec![ContentBlock::Text("after".into())]);
        assert_eq!(messages[2].state, None);
        assert_eq!(messages[5].state, None);
        assert_eq!(messages[0].raw.value().as_array().unwrap().len(), 2);
        for (index, entry) in batch.entries.iter().enumerate() {
            assert_eq!(
                entry.meta.parent_id,
                index
                    .checked_sub(1)
                    .and_then(|previous| batch.entries[previous].meta.id.clone())
            );
        }
        assert_eq!(batch.leaf_id, batch.entries.last().unwrap().meta.id);
        let retained = crate::history::retained(
            &batch
                .entries
                .iter()
                .map(|entry| entry.meta.clone())
                .collect::<Vec<_>>(),
            batch.leaf_id.clone(),
        )
        .unwrap();
        assert_eq!(
            retained, batch,
            "detached queries retain all normalized tool/message facts"
        );
    }

    #[test]
    fn incomplete_tools_keep_observed_state_and_late_completion_keeps_the_same_join() {
        let (mut projection, batch, events) = project(
            "live-attachment",
            vec![
                text("user_message_chunk", "read this"),
                json!({"sessionUpdate":"tool_call","toolCallId":"pending","title":"Read","kind":"read","status":"in_progress","rawInput":{"path":"a"}}),
                json!({"sessionUpdate":"tool_call_update","toolCallId":"pending","content":[{"type":"content","content":{"type":"text","text":"partial"}}]}),
            ],
        );
        assert!(events.is_empty());
        let old = batch.entries.iter().find(|entry| matches!(&entry.kind, SessionEntryKind::Message(message) if message.role == MessageRole::ToolResult)).unwrap();
        let SessionEntryKind::Message(message) = &old.kind else {
            unreachable!()
        };
        assert_eq!(message.state, Some(ActivityState::Running));
        assert_eq!(
            message.result_presentation.as_ref().unwrap().state,
            Some(ActivityState::Running)
        );
        assert_eq!(message.blocks, vec![ContentBlock::Text("partial".into())]);
        let late = updates(vec![
            json!({"sessionUpdate":"tool_call_update","toolCallId":"pending","status":"failed"}),
        ])
        .remove(0);
        let events = projection.notification(&late).unwrap();
        let result = events.iter().find_map(|event| match event {
            SessionEvent::EntryAppended { entry } if matches!(&entry.kind, SessionEntryKind::Message(message) if message.role == MessageRole::ToolResult) => Some(entry),
            _ => None,
        }).unwrap();
        assert_eq!(
            result.meta.id, old.meta.id,
            "late facts update the original historical join"
        );
        assert!(events.iter().any(|event| matches!(
            event,
            SessionEvent::ToolEnd {
                state: ActivityState::Failed,
                ..
            }
        )));
        let orphan = updates(vec![
            json!({"sessionUpdate":"tool_call_update","toolCallId":"absent","status":"completed"}),
        ])
        .remove(0);
        assert_eq!(
            projection.notification(&orphan).unwrap_err(),
            StreamError::OrphanTool
        );
    }

    #[test]
    fn imported_completed_tools_accept_late_evidence_without_ending_a_live_prompt() {
        let (mut projection, batch, _) = project(
            "attachment",
            vec![
                text("user_message_chunk", "read"),
                json!({"sessionUpdate":"tool_call","toolCallId":"complete","title":"Read","kind":"read","status":"completed","rawOutput":"initial"}),
            ],
        );
        let original = batch.entries.iter().find(|entry| matches!(&entry.kind, SessionEntryKind::Message(message) if message.role == MessageRole::ToolResult)).unwrap();
        projection
            .begin_prompt(
                77,
                &[schema::ContentBlock::Text(schema::TextContent::new(
                    "new input",
                ))],
            )
            .unwrap();
        let late = updates(vec![json!({"sessionUpdate":"tool_call_update","toolCallId":"complete","status":"completed","rawOutput":"late evidence"})]).remove(0);
        let events = projection
            .notification(&late)
            .expect("exact imported provenance permits a late snapshot");
        let result = events.iter().find_map(|event| match event {
            SessionEvent::EntryAppended { entry } if matches!(&entry.kind, SessionEntryKind::Message(message) if message.role == MessageRole::ToolResult) => Some(entry),
            _ => None,
        }).unwrap();
        assert_eq!(result.meta.id, original.meta.id);
        let SessionEntryKind::Message(message) = &result.kind else {
            unreachable!()
        };
        assert_eq!(message.state, Some(ActivityState::Succeeded));
        assert!(message.blocks.iter().any(
            |block| matches!(block, ContentBlock::Text(text) if text.contains("late evidence"))
        ));
        assert!(
            projection
                .turn
                .as_ref()
                .is_some_and(|turn| turn.receipt == 77)
        );
        assert!(!events.iter().any(|event| matches!(
            event,
            SessionEvent::AgentSettled | SessionEvent::TurnEnd { .. }
        )));
        let orphan = updates(vec![
            json!({"sessionUpdate":"tool_call_update","toolCallId":"foreign","status":"completed"}),
        ])
        .remove(0);
        assert_eq!(
            projection.notification(&orphan).unwrap_err(),
            StreamError::OrphanTool
        );
    }

    #[test]
    fn explicit_source_ids_do_not_alias_or_move_when_earlier_turns_are_omitted() {
        let identified = |kind: &str, value: &str, id: &str| {
            let mut update = text(kind, value);
            update["messageId"] = json!(id);
            update
        };
        let tail = vec![
            identified("user_message_chunk", "second", "user-b"),
            identified("agent_message_chunk", "answer", "assistant-b"),
            json!({"sessionUpdate":"tool_call","toolCallId":"stable-read","title":"Read","kind":"read","status":"completed"}),
        ];
        let mut all = vec![
            identified("user_message_chunk", "first", "user-a"),
            identified("agent_message_chunk", "earlier", "assistant-a"),
        ];
        all.extend(tail.clone());
        let (_, full, _) = project("first-attachment", all);
        let (_, truncated, _) = project("second-attachment", tail);
        for entry in &truncated.entries {
            let corresponding = full
                .entries
                .iter()
                .find(|old| old.meta.id == entry.meta.id)
                .expect("identity must come from the source, not replay position");
            assert_eq!(entry.kind, corresponding.kind);
        }
    }

    #[test]
    fn live_turn_reusing_a_loaded_message_id_keeps_its_own_message() {
        let mut historical = text("agent_message_chunk", "old answer");
        historical["messageId"] = json!("m1");
        let (mut projection, batch, _) = project(
            "attachment",
            vec![text("user_message_chunk", "old question"), historical],
        );
        let old_entry_id = batch.entries[1].meta.id.clone().unwrap();

        projection
            .begin_prompt(
                1,
                &[schema::ContentBlock::Text(schema::TextContent::new("new"))],
            )
            .unwrap();
        let mut live = text("agent_message_chunk", "new answer");
        live["messageId"] = json!("m1");
        let events = projection
            .notification(&updates(vec![live]).remove(0))
            .unwrap();
        assert!(
            events.iter().any(|event| matches!(
                event,
                SessionEvent::MessageStart { .. } | SessionEvent::MessageUpdate { .. }
            )),
            "live chunk was misrouted as an imported continuation: {events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, SessionEvent::EntryAppended { .. }))
        );
        assert!(
            projection
                .turn
                .as_ref()
                .is_some_and(|turn| turn.order.len() == 1),
            "the live turn lost its intermediate message"
        );
        let stored = projection
            .tools
            .message(&old_entry_id)
            .unwrap()
            .expect("loaded history message remains retained");
        assert_eq!(
            stored.plain_text(),
            "old answer",
            "the loaded history entry was rewritten instead of the live turn"
        );

        let finished = projection
            .finish_prompt(
                1,
                &Ok(schema::PromptResponse::new(schema::StopReason::EndTurn)),
            )
            .unwrap();
        let messages: Vec<_> = finished
            .iter()
            .filter_map(|event| match event {
                SessionEvent::MessageEnd { message } => Some(message.plain_text()),
                _ => None,
            })
            .collect();
        assert_eq!(messages, vec!["new answer"]);
    }

    #[test]
    fn detached_continuations_accumulate_earlier_messages_and_repeated_new_snapshots() {
        let mut earlier = text("agent_message_chunk", "earlier");
        earlier["messageId"] = json!("first");
        let mut later = text("agent_message_chunk", "later");
        later["messageId"] = json!("second");
        let (mut projection, batch, _) = project(
            "attachment",
            vec![
                text("user_message_chunk", "one"),
                earlier,
                text("user_message_chunk", "two"),
                later,
            ],
        );
        let mut continuation = text("agent_message_chunk", " suffix");
        continuation["messageId"] = json!("first");
        let event = projection
            .notification(&updates(vec![continuation.clone()]).remove(0))
            .unwrap();
        let entry = event
            .iter()
            .find_map(|event| match event {
                SessionEvent::EntryAppended { entry } => Some(entry),
                _ => None,
            })
            .unwrap();
        let SessionEntryKind::Message(message) = &entry.kind else {
            unreachable!()
        };
        assert_eq!(
            message.blocks,
            vec![ContentBlock::Text("earlier suffix".into())]
        );
        assert_eq!(entry.meta.parent_id, batch.entries[1].meta.parent_id);
        assert!(!event.iter().any(|event| matches!(
            event,
            SessionEvent::AgentStart
                | SessionEvent::AgentSettled
                | SessionEvent::TurnStart
                | SessionEvent::TurnEnd { .. }
        )));
        let mut new = text("agent_message_chunk", "new");
        new["messageId"] = json!("third");
        let first = projection
            .notification(&updates(vec![new.clone()]).remove(0))
            .unwrap();
        new["content"]["text"] = json!(" tail");
        let second = projection
            .notification(&updates(vec![new]).remove(0))
            .unwrap();
        let entry = |events: Vec<SessionEvent>| {
            events
                .into_iter()
                .find_map(|event| match event {
                    SessionEvent::EntryAppended { entry } => Some(entry),
                    _ => None,
                })
                .unwrap()
        };
        let first = entry(first);
        let second = entry(second);
        assert_eq!(first.meta.id, second.meta.id);
        assert_eq!(
            first.meta.parent_id, second.meta.parent_id,
            "a snapshot must not parent itself"
        );
        assert_eq!(projection.parent, first.meta.id);
        let live = projection
            .begin_prompt(
                1,
                &[schema::ContentBlock::Text(schema::TextContent::new("live"))],
            )
            .unwrap();
        assert!(
            live.iter()
                .any(|event| matches!(event, SessionEvent::AgentStart))
        );
        let late = entry(
            projection
                .notification(&updates(vec![continuation]).remove(0))
                .unwrap(),
        );
        assert_eq!(late.meta.id, batch.entries[1].meta.id);
        let SessionEntryKind::Message(message) = &late.kind else {
            unreachable!()
        };
        assert_eq!(
            message.blocks,
            vec![ContentBlock::Text("earlier suffix suffix".into())]
        );
        assert!(
            projection
                .turn
                .as_ref()
                .is_some_and(|turn| turn.receipt == 1),
            "detached source facts cannot settle or replace the live input"
        );
    }

    #[test]
    fn plans_and_absolute_usage_are_retained_without_prompt_outcomes() {
        let (_, batch, events) = project(
            "attachment",
            vec![
                text("user_message_chunk", "plan"),
                json!({"sessionUpdate":"plan","entries":[{"content":"Inspect","priority":"medium","status":"in_progress"}]}),
                json!({"sessionUpdate":"usage_update","used":42,"size":1000}),
            ],
        );
        assert_eq!(batch.usage.as_ref().unwrap().context_tokens, Some(42));
        assert_eq!(
            batch.usage.as_ref().unwrap().counters_available,
            Some(false)
        );
        assert_eq!(events.len(), 1);
        assert!(matches!(
            &events[0],
            StreamEvent::Session(SessionEvent::PlanUpdated(_))
        ));
        assert_eq!(batch.entries.len(), 1);
    }

    #[test]
    fn large_aggregate_replay_is_lossless_and_foreign_replay_is_refused() {
        let mut projection =
            StreamProjection::new(schema::SessionId::new("native"), "attachment".into());
        let huge = (0..24)
            .map(|_| text("user_message_chunk", &"x".repeat(128 * 1024)))
            .collect();
        let (batch, _) = projection
            .replay(updates(huge), "authority".into())
            .unwrap();
        assert_eq!(batch.entries.len(), 1);
        let message = messages(&batch)[0];
        assert_eq!(
            message.blocks,
            vec![ContentBlock::Text("x".repeat(24 * 128 * 1024))]
        );
        assert_eq!(message.raw.value().as_array().unwrap().len(), 24);
        let mut foreign = updates(vec![text("user_message_chunk", "foreign")]);
        foreign[0].session_id = schema::SessionId::new("other");
        assert_eq!(
            projection.replay(foreign, "authority".into()).unwrap_err(),
            StreamError::ForeignSession
        );
    }

    #[test]
    fn reused_message_id_across_replayed_turns_preserves_both_entries() {
        let mut first = text("agent_message_chunk", "first answer");
        first["messageId"] = json!("same-id");
        let mut second = text("agent_message_chunk", "second answer");
        second["messageId"] = json!("same-id");
        let (_, batch, _) = project(
            "attachment",
            vec![
                text("user_message_chunk", "one"),
                first,
                text("user_message_chunk", "two"),
                second,
            ],
        );
        let assistant: Vec<_> = messages(&batch)
            .iter()
            .filter(|message| message.role == MessageRole::Assistant)
            .map(|message| message.blocks.clone())
            .collect();
        assert_eq!(
            assistant,
            vec![
                vec![ContentBlock::Text("first answer".into())],
                vec![ContentBlock::Text("second answer".into())],
            ]
        );
    }

    #[test]
    fn reused_tool_call_id_across_replayed_turns_preserves_both_entries() {
        let (_, batch, _) = project(
            "attachment",
            vec![
                text("user_message_chunk", "turn 1"),
                json!({"sessionUpdate":"tool_call","toolCallId":"call_1","title":"First","kind":"read","status":"completed","rawOutput":"out-1"}),
                text("user_message_chunk", "turn 2"),
                json!({"sessionUpdate":"tool_call","toolCallId":"call_1","title":"Second","kind":"read","status":"completed","rawOutput":"out-2"}),
            ],
        );
        let msgs = messages(&batch);
        let tool_calls: Vec<_> = msgs
            .iter()
            .filter(|msg| {
                msg.role == MessageRole::Assistant
                    && matches!(msg.blocks.as_slice(), [ContentBlock::ToolCall { .. }])
            })
            .collect();
        let tool_results: Vec<_> = msgs
            .iter()
            .filter(|msg| msg.role == MessageRole::ToolResult)
            .collect();
        assert_eq!(tool_calls.len(), 2);
        assert_eq!(tool_results.len(), 2);
        assert_ne!(tool_results[0].tool_call_id, tool_results[1].tool_call_id);
        assert_eq!(
            tool_results[0].blocks,
            vec![ContentBlock::Text("out-1".into())]
        );
        assert_eq!(
            tool_results[1].blocks,
            vec![ContentBlock::Text("out-2".into())]
        );
    }

    #[test]
    fn live_turn_reusing_ended_imported_tool_id_creates_fresh_live_tool() {
        let (mut projection, batch, _) = project(
            "attachment",
            vec![
                text("user_message_chunk", "imported"),
                json!({"sessionUpdate":"tool_call","toolCallId":"call_1","title":"Old","kind":"read","status":"completed","rawOutput":"old-out"}),
            ],
        );
        let imported_tool_id = batch
            .entries
            .iter()
            .find_map(|entry| match &entry.kind {
                SessionEntryKind::Message(msg) if msg.role == MessageRole::ToolResult => {
                    msg.tool_call_id.clone()
                }
                _ => None,
            })
            .unwrap();

        projection
            .begin_prompt(
                1,
                &[schema::ContentBlock::Text(schema::TextContent::new("live"))],
            )
            .unwrap();

        let live_start = updates(vec![
            json!({"sessionUpdate":"tool_call","toolCallId":"call_1","title":"New","kind":"read","status":"in_progress"}),
        ])
        .remove(0);
        let start_events = projection.notification(&live_start).unwrap();
        let live_tool_id = start_events
            .iter()
            .find_map(|event| match event {
                SessionEvent::ToolStart { tool_call_id, .. } => Some(tool_call_id.clone()),
                _ => None,
            })
            .expect("live turn must emit a fresh ToolStart when reusing an ended imported tool ID");
        assert_ne!(live_tool_id, imported_tool_id);

        let live_end = updates(vec![
            json!({"sessionUpdate":"tool_call_update","toolCallId":"call_1","status":"completed","rawOutput":"new-out"}),
        ])
        .remove(0);
        let end_events = projection.notification(&live_end).unwrap();
        assert!(end_events.iter().any(|event| matches!(
            event,
            SessionEvent::ToolEnd {
                tool_call_id,
                state: ActivityState::Succeeded,
                ..
            } if tool_call_id == &live_tool_id
        )));
    }
}
