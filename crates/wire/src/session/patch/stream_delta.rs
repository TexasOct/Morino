//! Observer-only suffixes. This is a diff of delivered snapshots, not a
//! substitute for the runtime's event stream or for a canonical history receipt.
use octarium_api::snapshots::SessionSnapshot;
use octarium_domain::session::{
    message::MessageDelta,
    projection::{StreamingBlock, StreamingMessage, StreamingText},
};
use serde::{Deserialize, Serialize};

use crate::{conversation::StreamEpoch, error::WireBackendError};

const MAX_OPS: usize = 64;
const MAX_SUFFIX_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireStreamDelta {
    // Session and subscription base revision are on the containing update.
    pub sources: u64,
    pub stream: StreamEpoch,
    /// Local draft occurrence. This also identifies anonymous provider drafts.
    pub observation_sequence: u64,
    /// Sequence on the delivered subscription, not the source epoch.
    pub revision: u64,
    pub ops: Vec<WireStreamAppend>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireStreamAppend {
    pub slot: usize,
    pub kind: WireStreamAppendKind,
    pub offset_bytes: usize,
    pub suffix: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireStreamAppendKind {
    Text,
    Thinking,
    ToolArguments,
}

fn active(snapshot: &SessionSnapshot) -> Option<(StreamEpoch, u64, &StreamingMessage)> {
    let stream = snapshot.transcript.active.as_ref()?;
    let draft = snapshot.conversation.streaming.as_ref()?;
    let message = draft.message.as_ref()?;
    let sequence = message.observation_sequence?;
    let producer = |id: &str| !id.trim().is_empty();
    if draft.closed
        || snapshot.conversation.streaming_hidden
        || snapshot.generation.is_none()
        || snapshot.generation != stream.generation
        || message
            .producer_message_id
            .as_deref()
            .filter(|id| producer(id))
            != stream.producer_message_id.as_deref()
        || message.role != stream.role
        || message.tool_call_id != stream.tool_call_id
        || message.tool_name != stream.tool_name
    {
        return None;
    }
    Some((stream.clone(), sequence, draft))
}

// `transcript.stream` advances on each provider update; it is an
// invalidation counter, not the active stream epoch. Keep the actual
// membership and custody facts fixed, and allow that counter to advance.
fn same_stream_scope(before: &SessionSnapshot, next: &SessionSnapshot) -> bool {
    let before = &before.transcript;
    let next = &next.transcript;
    before.sources == next.sources
        && before.active == next.active
        && before.retained == next.retained
        && before.completed == next.completed
        && before.stream <= next.stream
}

impl WireStreamDelta {
    pub(super) fn between(
        before: &SessionSnapshot,
        after: &SessionSnapshot,
        revision: u64,
    ) -> Option<Self> {
        let (stream, observation_sequence, old) = active(before)?;
        let (new_stream, new_sequence, new) = active(after)?;
        if stream != new_stream
            || observation_sequence != new_sequence
            || !same_stream_scope(before, after)
            || old.blocks.len() != new.blocks.len()
        {
            return None;
        }
        let mut ops = Vec::new();
        let mut bytes = 0;
        for (slot, old_block) in old.blocks.iter() {
            let new_block = new.blocks.get(slot)?;
            if old_block == new_block {
                continue;
            }
            let (kind, old, new) = append_pair(old_block, new_block)?;
            let size = new.len().checked_sub(old.len())?;
            bytes += size.min(MAX_SUFFIX_BYTES + 1);
            if size == 0 || bytes > MAX_SUFFIX_BYTES || ops.len() == MAX_OPS {
                return None;
            }
            ops.push(WireStreamAppend {
                slot: *slot,
                kind,
                offset_bytes: old.len(),
                suffix: new.suffix_after(old)?,
            });
        }
        if ops.is_empty() {
            return None;
        }
        let delta = Self {
            sources: before.transcript.sources,
            stream,
            observation_sequence,
            revision,
            ops,
        };
        // Check complete parity, including draft metadata and tool presentation.
        let mut candidate = after.clone();
        candidate.conversation.streaming = before.conversation.streaming.clone();
        delta.apply(before, &mut candidate).ok()?;
        (candidate.conversation.streaming.as_ref()? == new).then_some(delta)
    }

    pub(super) fn apply(
        &self,
        before: &SessionSnapshot,
        next: &mut SessionSnapshot,
    ) -> Result<(), WireBackendError> {
        let invalid = || WireBackendError::invalid("stream append has no matching baseline");
        let (stream, sequence, draft) = active(before).ok_or_else(invalid)?;
        if self.stream != stream
            || self.observation_sequence != sequence
            || self.sources != before.transcript.sources
            || !same_stream_scope(before, next)
            || before.generation != next.generation
            || before.opening.as_ref().map(|opening| opening.incarnation)
                != next.opening.as_ref().map(|opening| opening.incarnation)
            || before.summary.session_file != next.summary.session_file
            || before.revision != next.revision
            || next.conversation.streaming.as_ref() != Some(draft)
            || next.conversation.streaming_hidden
            || self.ops.is_empty()
            || self.ops.len() > MAX_OPS
        {
            return Err(invalid());
        }
        let mut candidate = draft.clone();
        let mut last = None;
        let mut bytes = 0usize;
        for op in &self.ops {
            bytes = bytes.saturating_add(op.suffix.len());
            if bytes > MAX_SUFFIX_BYTES
                || op.suffix.is_empty()
                || last.is_some_and(|n| n >= op.slot)
            {
                return Err(invalid());
            }
            last = Some(op.slot);
            let block = candidate.blocks.get(&op.slot).ok_or_else(invalid)?;
            let length = match (block, op.kind) {
                (StreamingBlock::Text(text), WireStreamAppendKind::Text)
                | (StreamingBlock::Thinking(text), WireStreamAppendKind::Thinking)
                | (
                    StreamingBlock::ToolCall {
                        argument_buffer: text,
                        ..
                    },
                    WireStreamAppendKind::ToolArguments,
                ) => text.len(),
                _ => return Err(invalid()),
            };
            if length != op.offset_bytes {
                return Err(invalid());
            }
            let index = op.slot;
            let delta = op.suffix.clone();
            let delta = match op.kind {
                WireStreamAppendKind::Text => MessageDelta::Text { index, delta },
                WireStreamAppendKind::Thinking => MessageDelta::Thinking { index, delta },
                WireStreamAppendKind::ToolArguments => MessageDelta::ToolArguments { index, delta },
            };
            if !candidate.apply_delta(delta).is_empty() {
                return Err(invalid());
            }
        }
        next.conversation.streaming = Some(candidate);
        Ok(())
    }
}

fn append_pair<'a>(
    old: &'a StreamingBlock,
    new: &'a StreamingBlock,
) -> Option<(WireStreamAppendKind, &'a StreamingText, &'a StreamingText)> {
    Some(match (old, new) {
        (StreamingBlock::Text(old), StreamingBlock::Text(new)) => {
            (WireStreamAppendKind::Text, old, new)
        }
        (StreamingBlock::Thinking(old), StreamingBlock::Thinking(new)) => {
            (WireStreamAppendKind::Thinking, old, new)
        }
        (
            StreamingBlock::ToolCall {
                id,
                name,
                arguments,
                argument_buffer: old,
            },
            StreamingBlock::ToolCall {
                id: next_id,
                name: next_name,
                arguments: next_args,
                argument_buffer: new,
            },
        ) if id == next_id && name == next_name && arguments == next_args => {
            (WireStreamAppendKind::ToolArguments, old, new)
        }
        _ => return None,
    })
}
