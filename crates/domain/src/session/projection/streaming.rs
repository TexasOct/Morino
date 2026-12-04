use serde_json::Value;

use super::{StreamingBlock, StreamingMessage, StreamingText};
use crate::session::message::{ContentBlock, MessageDelta};

impl StreamingMessage {
    /// Apply one adapter-normalized delta to this sparse streaming draft.
    ///
    /// This is a pure in-memory block merge: it does not read events, clocks,
    /// facades or the filesystem, and it never commits a message. Batch
    /// children are applied recursively in source order. Unsequenced token
    /// chunks are not deduplicated and no sequence or envelope offset is
    /// inspected; the caller owns envelope scope and sequence.
    ///
    /// A missing [`MessageDelta::Unknown`] slot appends after the current
    /// highest slot, starting at 1. This returns the raw evidence for unknown
    /// deltas that have no representable sparse slot because the highest slot
    /// is `usize::MAX`; the caller retains that evidence outside the draft.
    pub fn apply_delta(&mut self, delta: MessageDelta) -> Vec<Value> {
        match delta {
            MessageDelta::Batch(deltas) => {
                let mut unplaced = Vec::new();
                for delta in deltas {
                    unplaced.extend(self.apply_delta(delta));
                }
                unplaced
            }
            MessageDelta::ToolPresentations(presentations) => {
                self.tool_presentations.extend(presentations);
                Vec::new()
            }
            MessageDelta::Text { index, delta } => {
                self.append_text(index, &delta, false);
                Vec::new()
            }
            MessageDelta::Thinking { index, delta } => {
                self.append_text(index, &delta, true);
                Vec::new()
            }
            MessageDelta::TextEnd { index, content } => {
                self.blocks.insert(index, ContentBlock::Text(content));
                Vec::new()
            }
            MessageDelta::ThinkingEnd { index, content } => {
                self.blocks.insert(index, ContentBlock::Thinking(content));
                Vec::new()
            }
            MessageDelta::ToolStart { index, id, name } => {
                self.blocks.insert(
                    index,
                    ContentBlock::ToolCall {
                        id,
                        name,
                        arguments: Value::Object(Default::default()).into(),
                        argument_buffer: String::new(),
                    },
                );
                Vec::new()
            }
            MessageDelta::ToolArguments { index, delta } => {
                if let Some(StreamingBlock::ToolCall {
                    argument_buffer, ..
                }) = self.blocks.edit_if(index, |block| {
                    !delta.is_empty() && matches!(block, StreamingBlock::ToolCall { .. })
                }) {
                    argument_buffer.push_str(&delta);
                }
                Vec::new()
            }
            MessageDelta::ToolEnd { index, block } => {
                self.blocks.insert(index, block);
                Vec::new()
            }
            MessageDelta::Unknown { index, raw } => {
                let index = index.or_else(|| {
                    self.blocks
                        .keys()
                        .next_back()
                        .copied()
                        .unwrap_or_default()
                        .checked_add(1)
                });
                if let Some(index) = index {
                    self.blocks.insert(index, ContentBlock::Unknown(raw.into()));
                    Vec::new()
                } else {
                    vec![raw]
                }
            }
        }
    }

    fn append_text(&mut self, index: usize, delta: &str, thinking: bool) {
        if let Some(StreamingBlock::Text(text) | StreamingBlock::Thinking(text)) =
            self.blocks.edit_if(index, |block| {
                !delta.is_empty()
                    && matches!(block, StreamingBlock::Text(_) | StreamingBlock::Thinking(_))
            })
        {
            text.push_str(delta);
        } else if !self.blocks.contains_key(&index) {
            let text = StreamingText::from(delta);
            let block = if thinking {
                StreamingBlock::Thinking(text)
            } else {
                StreamingBlock::Text(text)
            };
            self.blocks.insert_streaming(index, block);
        }
    }
}

#[cfg(test)]
mod tests;
