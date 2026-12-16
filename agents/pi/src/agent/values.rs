//! Semantic values shared with the catalog migration without moving wire codecs.
use octarium_agent_protocol as a;

use crate::protocol as p;
impl From<p::ModelIdentity> for a::ModelIdentity {
    fn from(v: p::ModelIdentity) -> Self {
        Self {
            provider: v.provider,
            id: v.id,
        }
    }
}
impl From<a::ModelIdentity> for p::ModelIdentity {
    fn from(v: a::ModelIdentity) -> Self {
        Self {
            provider: v.provider,
            id: v.id,
        }
    }
}
impl From<p::ThinkingLevel> for a::ThinkingLevel {
    fn from(v: p::ThinkingLevel) -> Self {
        Self::from(v.as_str())
    }
}
impl From<a::ThinkingLevel> for p::ThinkingLevel {
    fn from(v: a::ThinkingLevel) -> Self {
        Self::from(v.as_str().to_owned())
    }
}
impl From<p::AvailableModel> for a::AvailableModel {
    fn from(v: p::AvailableModel) -> Self {
        Self {
            provider: v.provider,
            id: v.id,
            name: v.name,
            reasoning: v.reasoning,
            metadata: v.metadata,
        }
    }
}
impl From<a::AvailableModel> for p::AvailableModel {
    fn from(v: a::AvailableModel) -> Self {
        Self {
            provider: v.provider,
            id: v.id,
            name: v.name,
            reasoning: v.reasoning,
            metadata: v.metadata,
        }
    }
}
impl From<p::SelectionSnapshot> for a::SessionSelection {
    fn from(v: p::SelectionSnapshot) -> Self {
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
impl From<a::SessionSelection> for p::SelectionSnapshot {
    fn from(v: a::SessionSelection) -> Self {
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
impl From<crate::history::saved::RecordedSelection> for a::RecordedSelection {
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
impl From<a::RecordedSelection> for crate::history::saved::RecordedSelection {
    fn from(v: a::RecordedSelection) -> Self {
        Self {
            model: v.model.map(Into::into),
            thinking: v.thinking.map(Into::into),
            preceding_model_change: v.preceding_model_change.map(Into::into),
            has_messages: v.has_messages,
        }
    }
}
