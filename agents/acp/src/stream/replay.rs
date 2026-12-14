//! `session/load` is an authoritative history boundary, not a local prompt.
use std::collections::BTreeMap;

use agent_client_protocol::v1::schema as acp;
use octarium_domain::session::{
    event::SessionEvent,
    history::{EntryMeta, HistoryBatch, SessionEntry, SessionEntryKind},
    message::{ContentBlock, MessageRole, NormalizedMessage},
};
use serde_json::json;

use super::{StreamError, StreamEvent, StreamProjection, Turn, content};
use crate::Event;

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
        updates: impl crate::storage::ReplaySource,
        scope: String,
    ) -> Result<(HistoryBatch, Vec<StreamEvent>), StreamError> {
        self.replaying = true;
        self.replay_scope = Some(scope);
        self.imported_message_keys.clear();
        let result = self.replay_updates(updates);
        self.imported_turn = if result.is_ok() {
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
        update: &acp::SessionUpdate,
    ) -> Result<bool, StreamError> {
        let Some(imported) = &self.imported_turn else {
            return Ok(false);
        };
        Ok(match update {
            acp::SessionUpdate::AgentMessageChunk(chunk)
            | acp::SessionUpdate::AgentThoughtChunk(chunk) => {
                if self.turn.is_none() {
                    true
                } else if let Some(id) = &chunk.message_id {
                    let position = id.to_string();
                    imported.messages.contains_key(&position)
                        || self
                            .imported_message_keys
                            .get(&position)
                            .is_some_and(|key| {
                                self.tools.contains("messages", key).unwrap_or(false)
                            })
                } else {
                    false
                }
            }
            acp::SessionUpdate::ToolCall(call) => {
                if self.turn.is_none() {
                    true
                } else {
                    let source_id = call.tool_call_id.to_string();
                    self.imported_tools.contains(&source_id)
                        && self.tool(&source_id)?.is_some_and(|tool| !tool.ended)
                }
            }
            acp::SessionUpdate::ToolCallUpdate(update) => self
                .imported_tools
                .contains(&update.tool_call_id.to_string()),
            acp::SessionUpdate::Plan(_) => self.turn.is_none(),
            _ => false,
        })
    }

    pub(super) fn imported_continuation(
        &mut self,
        update: &acp::SessionNotification,
    ) -> Result<Vec<SessionEvent>, StreamError> {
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
        updates: impl crate::storage::ReplaySource,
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
                acp::SessionUpdate::UserMessageChunk(chunk) => {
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
                            id,
                            messages: BTreeMap::new(),
                            approx_bytes: BTreeMap::new(),
                            evicted: Vec::new(),
                            order: Vec::new(),
                            focus: None,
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
                acp::SessionUpdate::AgentMessageChunk(_)
                | acp::SessionUpdate::AgentThoughtChunk(_)
                | acp::SessionUpdate::ToolCall(_)
                | acp::SessionUpdate::ToolCallUpdate(_)
                | acp::SessionUpdate::Plan(_) => {
                    user_open = None;
                    if self.turn.is_none() {
                        let id = self.key(&["history", "detached"]);
                        self.turn = Some(Turn {
                            receipt: 0,
                            id,
                            messages: BTreeMap::new(),
                            approx_bytes: BTreeMap::new(),
                            evicted: Vec::new(),
                            order: Vec::new(),
                            focus: None,
                            segment: 0,
                        });
                    }
                    // An ID-less assistant segment cannot span a tool boundary:
                    // merging it would move later text ahead of that tool.
                    // Flush pending turn accumulators at tool boundaries so batch
                    // ordering stays exact without O(N^2) per-chunk encoding.
                    if matches!(
                        update.update,
                        acp::SessionUpdate::ToolCall(_) | acp::SessionUpdate::ToolCallUpdate(_)
                    ) {
                        {
                            let turn = self.turn.as_mut().ok_or(StreamError::NoActivePrompt)?;
                            flush_turn(turn, &self.tools, &mut batch, &mut positions)?;
                            turn.segment = turn.segment.saturating_add(1);
                            turn.focus = None;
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
                acp::SessionUpdate::UsageUpdate(_) => {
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
                    && message
                        .raw
                        .value()
                        .get("replayed")
                        .and_then(serde_json::Value::as_bool)
                        == Some(true)
                    && let Some(id) = &entry.meta.id
                {
                    self.tools
                        .put_message(id, message)
                        .map_err(StreamError::Storage)?;
                }
            }
            turn.messages.clear();
            turn.approx_bytes.clear();
            turn.evicted.clear();
        }
        batch.leaf_id = parent.clone();
        self.parent = parent;
        Ok((batch, source))
    }
}

/// ID-less user chunks have no producer identity. Use the complete contiguous
/// source run plus its equal-run occurrence, never a global replay position.
fn fallback_user_keys(
    updates: &impl crate::storage::ReplaySource,
) -> Result<BTreeMap<usize, String>, StreamError> {
    use sha2::{Digest, Sha256};
    let mut keys = BTreeMap::new();
    let mut occurrences = BTreeMap::<String, usize>::new();
    let mut index = 0;
    while index < updates.len() {
        if !matches!(&updates.get(index).map_err(StreamError::Storage)?.update, acp::SessionUpdate::UserMessageChunk(chunk) if chunk.message_id.is_none())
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
            if !matches!(&update.update, acp::SessionUpdate::UserMessageChunk(chunk) if chunk.message_id.is_none())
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
    tools: &crate::storage::Store,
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
    turn.approx_bytes.clear();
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
    if serde_json::to_vec(&encoded)
        .map_err(|_| StreamError::InvalidContent)?
        .len()
        > crate::connection::EVENT_BYTES
    {
        return Err(StreamError::Capacity);
    }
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
mod tests;
