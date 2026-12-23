//! Semantic values shared with the catalog migration without moving wire codecs.

use octarium_agent_protocol::{self as agent_protocol, SessionSelection};

use crate::protocol::{self, SelectionSnapshot};
impl From<protocol::ModelIdentity> for agent_protocol::ModelIdentity {
    fn from(v: protocol::ModelIdentity) -> Self {
        Self {
            provider: v.provider,
            id: v.id,
        }
    }
}
impl From<agent_protocol::ModelIdentity> for protocol::ModelIdentity {
    fn from(v: agent_protocol::ModelIdentity) -> Self {
        Self {
            provider: v.provider,
            id: v.id,
        }
    }
}
impl From<protocol::ThinkingLevel> for agent_protocol::ThinkingLevel {
    fn from(v: protocol::ThinkingLevel) -> Self {
        Self::from(v.as_str())
    }
}
impl From<agent_protocol::ThinkingLevel> for protocol::ThinkingLevel {
    fn from(v: agent_protocol::ThinkingLevel) -> Self {
        Self::from(v.as_str().to_owned())
    }
}
impl From<protocol::AvailableModel> for agent_protocol::AvailableModel {
    fn from(v: protocol::AvailableModel) -> Self {
        Self {
            provider: v.provider,
            id: v.id,
            name: v.name,
            reasoning: v.reasoning,
            metadata: v.metadata,
        }
    }
}
impl From<agent_protocol::AvailableModel> for protocol::AvailableModel {
    fn from(v: agent_protocol::AvailableModel) -> Self {
        Self {
            provider: v.provider,
            id: v.id,
            name: v.name,
            reasoning: v.reasoning,
            metadata: v.metadata,
        }
    }
}
impl From<SelectionSnapshot> for SessionSelection {
    fn from(v: SelectionSnapshot) -> Self {
        Self {
            settings: None,
            session_id: v.session_id,
            model: v.model.map(Into::into),
            thinking_level: v.thinking_level.map(Into::into),
            session_name: v.session_name,
            session_file: v.session_file,
            is_streaming: v.is_streaming,
            is_compacting: v.is_compacting,
        }
    }
}
impl From<SessionSelection> for SelectionSnapshot {
    fn from(v: SessionSelection) -> Self {
        Self {
            session_id: v.session_id,
            model: v.model.map(Into::into),
            thinking_level: v.thinking_level.map(Into::into),
            session_name: v.session_name,
            session_file: v.session_file,
            is_streaming: v.is_streaming,
            is_compacting: v.is_compacting,
        }
    }
}
impl From<crate::history::saved::RecordedSelection> for agent_protocol::RecordedSelection {
    fn from(v: crate::history::saved::RecordedSelection) -> Self {
        Self {
            model: v.model.map(Into::into),
            thinking: v.thinking.map(Into::into),
            preceding_model_change: v.preceding_model_change.map(Into::into),
            has_messages: v.has_messages,
            options: Vec::new(),
        }
    }
}
impl From<agent_protocol::RecordedSelection> for crate::history::saved::RecordedSelection {
    fn from(v: agent_protocol::RecordedSelection) -> Self {
        Self {
            model: v.model.map(Into::into),
            thinking: v.thinking.map(Into::into),
            preceding_model_change: v.preceding_model_change.map(Into::into),
            has_messages: v.has_messages,
        }
    }
}
