//! The native composer request/event protocol.
//!
//! Requests carry one immutable proposal to the retained platform editor;
//! events report what it actually observed and for which request. The platform
//! host serializes these values across its boundary, so they stay plain data.
use nsh_core::prelude::*;
use serde::{Deserialize, Serialize};

use super::binding::{Proposal, Source};

/// A caret/selection range in UTF-16 code units, as AppKit reports it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selection {
    pub anchor: usize,
    pub head: usize,
}

impl Selection {
    pub fn collapsed(self) -> bool {
        self.anchor == self.head
    }
}

/// The observed editor state after an adoption.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditorSnapshot {
    pub text: String,
    pub selection: Selection,
    pub editable: bool,
}

/// A completion menu the editor must keep visible across an adoption.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompletionPrecondition {
    pub request_id: u64,
}

/// One immutable request: adopt this text, selection and editability.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditorRequest {
    pub request_id: u64,
    pub text: String,
    pub selection: Option<Selection>,
    pub completion_precondition: Option<CompletionPrecondition>,
    pub editable: bool,
    pub status: String,
    #[serde(with = "label")]
    pub accessibility_label: SharedString,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum EventKind {
    /// The editor adopted the request exactly.
    Adopted,
    /// The user edited the text.
    #[default]
    Changed,
    /// The editor refused the request (mismatch or disabled).
    Rejected,
    /// Setters ran but readback failed: this mount is terminally read-only.
    Quarantined,
}

/// One event from the editor: what it observed, and for which request.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct EditorEvent {
    pub kind: EventKind,
    pub request_id: Option<u64>,
    pub current: EditorSnapshot,
    pub source: Option<Source>,
    pub authority_request: Option<u64>,
    pub marked: bool,
}

/// Layout-only observation from this retained native host. It never grants
/// adoption, creates an edit or changes selection/composition authority.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct EditorMeasure {
    pub width: f32,
    /// Wrapped native text extent including both native vertical insets.
    pub height: f32,
    /// One actual native line (typing face and laid-out fallback runs), with insets.
    pub minimum_height: f32,
}

impl EditorMeasure {
    pub fn valid(self) -> bool {
        self.width.is_finite()
            && self.width > 0.0
            && self.height.is_finite()
            && self.minimum_height.is_finite()
            && self.minimum_height > 0.0
            && self.height >= self.minimum_height
    }
}

/// Immutable attachment paste captured by the retained editor at the gesture.
/// Text paste never enters this event. Files take priority over image bytes.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AttachmentPaste {
    pub proposal: Proposal,
    pub snapshot: EditorSnapshot,
    pub files: Vec<String>,
    pub image: Option<String>,
    pub failure: Option<PasteFailure>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub enum PasteFailure {
    TooLarge,
    Unsupported,
}

/// One key the completion menu claims before the editor handles it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CompletionKey {
    Up,
    Down,
    Accept,
    Dismiss,
    #[default]
    Other,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompletionEvent {
    pub key: CompletionKey,
    pub policy: CompletionPolicy,
}

/// A current menu's immutable native custody claim, not general key permission.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompletionPolicy {
    pub menu: u64,
    pub request: u64,
    pub source: Source,
    pub snapshot: EditorSnapshot,
}

mod label {
    use nsh_core::prelude::SharedString;
    use serde::{Deserialize, Deserializer, Serializer};

    pub(super) fn serialize<S: Serializer>(
        value: &SharedString,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(value.as_ref())
    }
    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<SharedString, D::Error> {
        String::deserialize(deserializer).map(Into::into)
    }
}
