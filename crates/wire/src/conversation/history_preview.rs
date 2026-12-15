//! Preview of a saved session file: its source fingerprint, recorded selections
//! and the owned conversation observed before the session is opened.
//!
//! The preview is read-only. It grants no live session or execution authority.

use octarium_api as api;
use serde::{Deserialize, Serialize};

use super::subagents::WireRetainedObservation;
use crate::{
    conversation::{WireConversationSnapshot, WireHistoryBatch},
    error::WireBackendError,
    files::WireFileFingerprint,
    ids::WirePath,
    lifecycle::{WireModelChoice, WireThinkingChoice},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireSessionHistoryPreviewSource {
    pub path: WirePath,
    pub fingerprint: WireFileFingerprint,
    pub recorded_cwd: WirePath,
    pub format_version: u32,
}

impl TryFrom<&api::SessionHistoryPreviewSource> for WireSessionHistoryPreviewSource {
    type Error = WireBackendError;

    fn try_from(value: &api::SessionHistoryPreviewSource) -> Result<Self, Self::Error> {
        Ok(Self {
            path: WirePath::from_path(&value.path)?,
            fingerprint: (&value.fingerprint).into(),
            recorded_cwd: WirePath::from_path(&value.recorded_cwd)?,
            format_version: value.format_version,
        })
    }
}

impl TryFrom<WireSessionHistoryPreviewSource> for api::SessionHistoryPreviewSource {
    type Error = WireBackendError;

    fn try_from(value: WireSessionHistoryPreviewSource) -> Result<Self, Self::Error> {
        Ok(Self {
            path: value.path.to_path_buf(),
            fingerprint: (&value.fingerprint).into(),
            recorded_cwd: value.recorded_cwd.to_path_buf(),
            format_version: value.format_version,
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireRecordedHistorySelection {
    pub model: Option<WireModelChoice>,
    pub thinking: Option<WireThinkingChoice>,
    pub preceding_model_change: Option<WireModelChoice>,
    pub has_messages: bool,
}

impl From<&api::RecordedHistorySelection> for WireRecordedHistorySelection {
    fn from(value: &api::RecordedHistorySelection) -> Self {
        Self {
            model: value.model.as_ref().map(Into::into),
            thinking: value.thinking.as_ref().map(Into::into),
            preceding_model_change: value.preceding_model_change.as_ref().map(Into::into),
            has_messages: value.has_messages,
        }
    }
}

impl From<WireRecordedHistorySelection> for api::RecordedHistorySelection {
    fn from(value: WireRecordedHistorySelection) -> Self {
        Self {
            model: value
                .model
                .map(|model| api::commands::ModelChoice::new(model.provider, model.id)),
            thinking: value
                .thinking
                .map(|thinking| api::commands::ThinkingChoice(thinking.0)),
            preceding_model_change: value
                .preceding_model_change
                .map(|model| api::commands::ModelChoice::new(model.provider, model.id)),
            has_messages: value.has_messages,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireSessionHistoryPreview {
    pub session: crate::ids::WireSessionKey,
    pub source: WireSessionHistoryPreviewSource,
    pub history: WireHistoryBatch,
    pub conversation: Box<WireConversationSnapshot>,
    pub recorded: WireRecordedHistorySelection,
    pub observation: Box<WireRetainedObservation>,
}

impl TryFrom<&api::SessionHistoryPreview> for WireSessionHistoryPreview {
    type Error = WireBackendError;

    fn try_from(value: &api::SessionHistoryPreview) -> Result<Self, Self::Error> {
        Ok(Self {
            session: (&value.session).into(),
            source: (&value.source).try_into()?,
            history: (&value.history).into(),
            conversation: Box::new(WireConversationSnapshot::try_from(&*value.conversation)?),
            recorded: (&value.recorded).into(),
            observation: Box::new((&*value.observation).into()),
        })
    }
}

impl TryFrom<WireSessionHistoryPreview> for api::SessionHistoryPreview {
    type Error = WireBackendError;

    fn try_from(value: WireSessionHistoryPreview) -> Result<Self, Self::Error> {
        Ok(Self {
            session: value.session.to_api()?,
            source: value.source.try_into()?,
            history: value.history.into(),
            conversation: Box::new((*value.conversation).try_into()?),
            recorded: value.recorded.into(),
            observation: Box::new((*value.observation).into()),
        })
    }
}

#[cfg(test)]
mod tests {
    use octarium_api as api;

    use super::*;

    #[test]
    fn history_preview_source_and_selection_roundtrip() {
        let source = api::SessionHistoryPreviewSource {
            path: std::path::PathBuf::from("/tmp/session.jsonl"),
            fingerprint: octarium_domain::files::FileFingerprint {
                size: 12,
                modified_nanos: Some(34),
                identity: Some((1, 2)),
                content_digest: [7; 32],
            },
            recorded_cwd: std::path::PathBuf::from("/tmp"),
            format_version: 1,
        };
        let wire = WireSessionHistoryPreviewSource::try_from(&source).unwrap();
        let json = serde_json::to_value(&wire).unwrap();
        assert_eq!(json["format_version"], 1);
        assert_eq!(json["path"], "/tmp/session.jsonl");
        let restored: api::SessionHistoryPreviewSource = wire.try_into().unwrap();
        assert_eq!(restored, source);

        let recorded = api::RecordedHistorySelection {
            model: Some(api::commands::ModelChoice::new("provider", "model")),
            thinking: Some(api::commands::ThinkingChoice("high".into())),
            preceding_model_change: None,
            has_messages: true,
        };
        let wire = WireRecordedHistorySelection::from(&recorded);
        let restored: api::RecordedHistorySelection = wire.into();
        assert_eq!(restored, recorded);
    }
}
