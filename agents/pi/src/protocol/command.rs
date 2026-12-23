use octarium_domain::session::PromptImage;
use serde::{Serialize, Serializer};

use super::ThinkingLevel;

mod kind;
pub use kind::CommandKind;

/// Commands sent to Pi's JSONL RPC entrance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PiCommand {
    GetState,
    GetCommands,
    GetEntries {
        #[serde(skip_serializing_if = "Option::is_none")]
        since: Option<String>,
    },
    GetAvailableModels,
    SetModel {
        provider: String,
        #[serde(rename = "modelId")]
        model_id: String,
    },
    GetAvailableThinkingLevels,
    SetThinkingLevel {
        level: ThinkingLevel,
    },
    Prompt {
        message: String,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        images: Vec<PiPromptImage>,
        #[serde(rename = "streamingBehavior", skip_serializing_if = "Option::is_none")]
        streaming_behavior: Option<StreamingBehavior>,
    },
    SetSessionName {
        name: String,
    },
    /// Pi RPC manual compaction. This is distinct from the TUI-only `/compact`
    /// slash command, which is never sent through `prompt` by Octarium.
    Compact {
        #[serde(rename = "customInstructions", skip_serializing_if = "Option::is_none")]
        custom_instructions: Option<String>,
    },
    ClearQueue,
    Abort,
    Bash {
        command: String,
    },
}

impl PiCommand {
    /// Product prompt normalization belongs at the Pi wire entrance, not on
    /// neutral draft/image values. Image bytes are shared until serialization.
    pub fn prompt(text: &str, images: &[PromptImage], behavior: Option<StreamingBehavior>) -> Self {
        Self::Prompt {
            message: text.trim().to_owned(),
            images: images.iter().cloned().map(PiPromptImage).collect(),
            streaming_behavior: behavior,
        }
    }

    pub fn kind(&self) -> CommandKind {
        match self {
            Self::GetState => CommandKind::GetState,
            Self::GetCommands => CommandKind::GetCommands,
            Self::GetEntries { .. } => CommandKind::GetEntries,
            Self::GetAvailableModels => CommandKind::GetAvailableModels,
            Self::SetModel { .. } => CommandKind::SetModel,
            Self::GetAvailableThinkingLevels => CommandKind::GetAvailableThinkingLevels,
            Self::SetThinkingLevel { .. } => CommandKind::SetThinkingLevel,
            Self::Prompt { .. } => CommandKind::Prompt,
            Self::SetSessionName { .. } => CommandKind::SetSessionName,
            Self::Compact { .. } => CommandKind::Compact,
            Self::ClearQueue => CommandKind::ClearQueue,
            Self::Abort => CommandKind::Abort,
            Self::Bash { .. } => CommandKind::Bash,
        }
    }
}

/// Pi's image block encoding. Display-only filenames never enter the protocol.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PiPromptImage(PromptImage);

impl Serialize for PiPromptImage {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Image<'a> {
            #[serde(rename = "type")]
            kind: &'static str,
            #[serde(rename = "mimeType")]
            mime_type: &'a str,
            data: &'a str,
        }
        Image {
            kind: "image",
            mime_type: &self.0.mime_type,
            data: &self.0.data,
        }
        .serialize(serializer)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum StreamingBehavior {
    #[serde(rename = "steer")]
    Steer,
    #[serde(rename = "followUp")]
    FollowUp,
}

/// An absent ID lets the supervisor allocate its usual request ID.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PiRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(flatten)]
    pub command: PiCommand,
}

impl From<PiCommand> for PiRequest {
    fn from(command: PiCommand) -> Self {
        Self { id: None, command }
    }
}

#[cfg(test)]
mod tests;
