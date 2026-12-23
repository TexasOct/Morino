//! Transient transcript revisions and verified stream-to-history correspondence.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::message::{MessageBlock, MessageRole};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlockIdentity {
    Text,
    Thinking,
    Tool(String),
    Image,
    Unknown,
}
impl BlockIdentity {
    pub fn of<T>(block: &MessageBlock<T>) -> Self {
        match block {
            MessageBlock::Text(_) => Self::Text,
            MessageBlock::Thinking(_) => Self::Thinking,
            MessageBlock::ToolCall { id, .. } => Self::Tool(id.clone()),
            MessageBlock::Image { .. } => Self::Image,
            MessageBlock::Unknown(_) => Self::Unknown,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamEpoch {
    pub epoch: u64,
    pub generation: Option<u64>,
    pub producer_message_id: Option<String>,
    pub role: MessageRole,
    pub tool_call_id: Option<String>,
    pub tool_name: Option<String>,
    pub is_error: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompletionHandoff {
    pub stream: StreamEpoch,
    pub timeline_index: usize,
    /// Actual streaming indexes that also exist at that final Vec position.
    #[serde(with = "crate::numeric_map")]
    pub blocks: BTreeMap<usize, BlockIdentity>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptSnapshot {
    pub sources: u64,
    pub stream: u64,
    pub active: Option<StreamEpoch>,
    /// A closed partial stream; never authorizes a completion handoff.
    pub retained: Option<StreamEpoch>,
    pub completed: Vec<CompletionHandoff>,
}
