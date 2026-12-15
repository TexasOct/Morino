//! Correlated results, decoded by implementations before orchestration.
use octarium_domain::session::history::HistoryBatch;
use serde_json::Value;

use octarium_domain::session::model::ThinkingLevel;

use crate::{AvailableModel, SessionSelection};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClearedQueue {
    pub steering: Vec<String>,
    pub follow_up: Vec<String>,
}

/// The accepted receipt owns the operation; the optional reported operation is
/// only a correlation constraint. It must never select another projection.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentResponse {
    pub id: Option<String>,
    pub command: Option<SessionOperation>,
    pub success: bool,
    pub error: Option<String>,
    pub payload: ResponsePayload,
    pub selection_metadata: Option<SelectionMetadata>,
    /// Opaque bash/unknown-operation evidence. Known operation results,
    /// including command discovery/capabilities, must use `payload`.
    pub output: Option<Value>,
}
#[derive(Clone, Debug, PartialEq)]
pub enum ResponsePayload {
    Ack,
    /// The accepted operation may have taken effect; this is not a rejection
    /// and must never authorize an automatic retry of the original setter.
    UnknownOutcome,
    Commands(Result<CommandInventory, String>),
    Compaction(Option<octarium_domain::session::message::NormalizedMessage>),
    Bash {
        blocks: Vec<octarium_domain::session::message::ContentBlock>,
    },
    Selection(Result<SessionSelection, String>),
    Model(Result<AvailableModel, String>),
    Models(Result<Vec<AvailableModel>, String>),
    ThinkingLevels(Result<Vec<ThinkingLevel>, String>),
    History(Option<HistoryBatch>),
    ClearedQueue(ClearedQueue),
    Prompt {
        queued: bool,
    },
    Other,
}
impl AgentResponse {
    pub fn queued(&self) -> bool {
        matches!(self.payload, ResponsePayload::Prompt { queued: true })
    }
    pub fn cleared(&self) -> ClearedQueue {
        if let ResponsePayload::ClearedQueue(value) = &self.payload {
            value.clone()
        } else {
            ClearedQueue::default()
        }
    }
}

/// Bounded inventory normalized by the implementation. Raw source is evidence
/// only; capability checks consume these facts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandInventory {
    /// Adapter-local full-inventory observation order, scoped to one generation.
    /// None preserves read-only discovery for peers without live observations.
    pub revision: Option<u64>,
    pub commands: Vec<AgentCommand>,
    pub subagents: crate::SubagentCapabilities,
}
impl CommandInventory {
    /// Bound and canonicalize a full observation before retaining or comparing
    /// it. Conflicting same-name entries are ambiguous authority, not a choice
    /// that can be resolved by list order. Identical duplicates may collapse.
    pub fn normalized(self) -> Result<Self, String> {
        let (inventory, conflicts) = self.normalized_without_conflicts()?;
        if conflicts {
            return Err("conflicting command definitions".into());
        }
        Ok(inventory)
    }

    /// Validate the entire observation, then retain only unambiguous names.
    /// The flag tells strict callers whether any definitions were excluded.
    pub fn normalized_without_conflicts(mut self) -> Result<(Self, bool), String> {
        if self.commands.len() > 4096
            || self.commands.iter().any(|command| {
                command.name.is_empty()
                    || command.name.len() > 512
                    || command.name.chars().any(char::is_whitespace)
                    || command
                        .description
                        .as_ref()
                        .is_some_and(|text| text.len() > 65536)
                    || command
                        .input_hint
                        .as_ref()
                        .is_some_and(|text| text.len() > 65536)
                    || command.source.len() > 4096
            })
            || self.commands.iter().fold(0usize, |bytes, command| {
                bytes
                    .saturating_add(command.name.len())
                    .saturating_add(command.source.len())
                    .saturating_add(command.description.as_ref().map_or(0, String::len))
                    .saturating_add(command.input_hint.as_ref().map_or(0, String::len))
            }) > 1024 * 1024
        {
            return Err("invalid or oversized command inventory".into());
        }
        self.commands.sort_by(|a, b| a.name.cmp(&b.name));
        let mut conflicts = false;
        self.commands = self
            .commands
            .chunk_by(|a, b| a.name == b.name)
            .filter_map(|group| {
                let first = &group[0];
                if group[1..].iter().any(|other| other != first) {
                    conflicts = true;
                    None
                } else {
                    Some(first.clone())
                }
            })
            .collect();
        Ok((self, conflicts))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentCommand {
    pub name: String,
    pub description: Option<String>,
    /// Agent-provided argument guidance, never executable default arguments.
    pub input_hint: Option<String>,
    pub source: String,
}

/// Independently validated metadata: a malformed effective model must not hide
/// a foreign session identity, even on a stale settings context.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SelectionMetadata {
    pub session_id: Option<String>,
    pub name: Option<Option<String>>,
    pub file: Option<std::path::PathBuf>,
}

/// Operation identity, independent of a peer's wire tag. The labels are stable
/// receipt/log compatibility names; adapters map their native verbs explicitly.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SessionOperation {
    Prompt,
    RunBash,
    ReadSelection,
    ReadHistory,
    ReadModels,
    SetModel,
    ReadThinkingLevels,
    SetThinking,
    SetOption,
    DecidePermission,
    RenameSession,
    Compact,
    ClearQueue,
    ResumeQueue,
    Abort,
    DiscoverCommands,
    Other(String),
}
impl SessionOperation {
    /// Compatibility label for diagnostics, never an adapter's wire encoder.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Prompt => "prompt",
            Self::RunBash => "bash",
            Self::ReadSelection => "get_state",
            Self::ReadHistory => "get_entries",
            Self::ReadModels => "get_available_models",
            Self::SetModel => "set_model",
            Self::ReadThinkingLevels => "get_available_thinking_levels",
            Self::SetThinking => "set_thinking_level",
            Self::SetOption => "set_option",
            Self::DecidePermission => "decide_permission",
            Self::RenameSession => "set_session_name",
            Self::Compact => "compact",
            Self::ClearQueue => "clear_queue",
            Self::ResumeQueue => "resume_queue",
            Self::Abort => "abort",
            Self::DiscoverCommands => "get_commands",
            Self::Other(_) => "other",
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Other(value) => value,
            _ => self.name(),
        }
    }
}
impl std::ops::Deref for SessionOperation {
    type Target = str;
    fn deref(&self) -> &str {
        self.as_str()
    }
}
