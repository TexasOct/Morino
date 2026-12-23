use std::{
    fmt::{Debug, Formatter},
    sync::Arc,
};

use serde::{Deserialize, Serialize};

mod target;
pub use target::{CommandTarget, CommandTargetError, TargetedCommand, targeted_command};
mod validation;
pub use validation::{PromptContentBudget, PromptInputError, PromptInputPolicy};

/// Encoded image bytes retained by a composer or an accepted prompt.
#[derive(Clone, PartialEq, Eq)]
pub struct PromptImage {
    pub mime_type: String,
    pub data: Arc<str>,
    pub display_name: Option<String>,
}

impl Debug for PromptImage {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PromptImage")
            .field("mime_type", &self.mime_type)
            .field("encoded_bytes", &self.data.len())
            .field("display_name", &self.display_name)
            .finish()
    }
}

/// Captured UTF-8 file attachment, never a local filesystem path.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromptFile {
    pub name: String,
    pub text: Arc<str>,
}
impl Debug for PromptFile {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PromptFile")
            .field("name", &self.name)
            .field("bytes", &self.text.len())
            .finish()
    }
}

/// Exact, ordered text-file framing shared by normal Send and reservation preflight.
/// No paths are read and duplicate occurrences are not deduplicated.
pub fn prompt_delivery_text(caption: &str, files: &[PromptFile]) -> String {
    if files.is_empty() {
        return caption.to_owned();
    }
    format!(
        "{caption}{FILE_FRAME_V1}{}",
        serde_json::to_string(files).expect("string serialization")
    )
}

const FILE_FRAME_V1: &str = "\n\nAttached UTF-8 files (Octarium v1 JSON):\n";

/// Recognize the versioned delivery frame on a user message. Legacy and
/// malformed frames remain prose. This is a display format, not authority:
/// names are labels only; previews show only the embedded snapshot.
pub fn split_prompt_files(text: &str) -> Option<(&str, Vec<PromptFile>)> {
    let (caption, payload) = text.rsplit_once(FILE_FRAME_V1).or_else(|| {
        text.strip_prefix(FILE_FRAME_V1.trim_start())
            .map(|payload| ("", payload))
    })?;
    let payload = payload.trim_end();
    let files: Vec<PromptFile> = serde_json::from_str(payload).ok()?;
    if files.is_empty() || serde_json::to_string(&files).ok()?.as_str() != payload {
        return None;
    }
    Some((caption, files))
}

/// Selects a retained draft independently of the runtime's current state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DraftMode {
    Prompt,
    Steer,
    FollowUp,
}

#[cfg(test)]
mod tests;
