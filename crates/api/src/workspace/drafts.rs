//! Client-only pre-workspace custody. No daemon resource exists by implication.
use std::{future::Future, pin::Pin};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use octarium_domain::{
    session::{identity::SessionId, prompt::PromptImage},
    workspace::{ProjectId, TerminalAgentKind, WorkspaceId},
};
use serde::{Deserialize, Serialize};

use crate::{
    error::{BackendError, ErrorCode},
    identity::BackendId,
};

mod execution;
mod identity;
mod settlement;
pub use execution::{
    WorkspaceDraftAcceptance, WorkspaceDraftExecution, WorkspaceDraftHandoff,
    WorkspaceDraftReservation,
};
pub use identity::{ClientWindowId, WorkspaceDraftId, WorkspaceProvisioningId};
pub use settlement::{MAX_SETTLED_WORKSPACE_DRAFTS, SettledWorkspaceDraft};

/// Body order and duplicate attachment occurrences survive persistence exactly.
/// These are frozen bytes/text, never paths whose contents can change at Send.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceDraftPayload {
    pub text: String,
    pub attachments: Vec<WorkspaceDraftAttachment>,
}
impl std::fmt::Debug for WorkspaceDraftPayload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkspaceDraftPayload")
            .field("text_bytes", &self.text.len())
            .field("attachments", &self.attachments.len())
            .finish()
    }
}
impl WorkspaceDraftPayload {
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.attachments.is_empty()
    }

    /// Validate and preserve the exact image occurrences in a frozen reserved Pi prompt.
    pub fn first_prompt_images(&self) -> Result<Vec<PromptImage>, BackendError> {
        validate_payload(self)?;
        if self.is_empty() {
            return Err(invalid("reserved prompt is empty"));
        }
        if self
            .attachments
            .iter()
            .any(|attachment| matches!(attachment, WorkspaceDraftAttachment::TextFile { .. }))
        {
            return Err(BackendError::new(
                ErrorCode::Unsupported,
                "only image attachments can be sent with a reserved Pi prompt",
            ));
        }
        self.prompt_images()
    }

    /// Prepare an ordinary first message without reopening any imported paths.
    pub fn into_first_prompt(self) -> Result<(String, Vec<PromptImage>), BackendError> {
        use octarium_domain::session::prompt::{PromptFile, prompt_delivery_text};

        validate_payload(&self)?;
        if self.is_empty() {
            return Err(invalid("first prompt is empty"));
        }
        let images = self.prompt_images()?;
        let files = self
            .attachments
            .into_iter()
            .filter_map(|attachment| match attachment {
                WorkspaceDraftAttachment::TextFile { name, text } => Some(PromptFile {
                    name,
                    text: text.into(),
                }),
                WorkspaceDraftAttachment::Image { .. } => None,
            })
            .collect::<Vec<_>>();
        let text = if files.is_empty() {
            self.text
        } else {
            prompt_delivery_text(&self.text, &files)
        };
        Ok((text, images))
    }

    fn prompt_images(&self) -> Result<Vec<PromptImage>, BackendError> {
        self.attachments
            .iter()
            .filter_map(|attachment| {
                let WorkspaceDraftAttachment::Image {
                    mime_type,
                    data,
                    display_name,
                } = attachment
                else {
                    return None;
                };
                Some(decode_draft_image(mime_type, data, display_name.as_deref()))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests;

fn decode_draft_image(
    mime_type: &str,
    data: &str,
    display_name: Option<&str>,
) -> Result<PromptImage, BackendError> {
    let bytes = STANDARD
        .decode(data)
        .map_err(|_| invalid("invalid workspace image encoding"))?;
    let valid = match mime_type {
        "image/png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "image/jpeg" => bytes.starts_with(b"\xff\xd8\xff"),
        "image/gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        "image/webp" => bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"),
        _ => false,
    };
    if !valid {
        return Err(invalid(
            "unsupported workspace image format or mismatched MIME type",
        ));
    }
    Ok(PromptImage {
        mime_type: mime_type.into(),
        data: data.into(),
        display_name: display_name.map(str::to_owned),
    })
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkspaceDraftAttachment {
    Image {
        mime_type: String,
        data: String,
        display_name: Option<String>,
    },
    TextFile {
        name: String,
        text: String,
    },
}

/// A saved chooser value, not an installation, capability or launch grant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkspaceDraftAgent {
    Session { agent: String },
    Terminal { product: TerminalAgentKind },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceDraftModel {
    pub provider: String,
    pub id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceDraftSettings {
    pub model: Option<WorkspaceDraftModel>,
    pub thinking: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<octarium_domain::session::settings::SessionOptionChange>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceDraftTarget {
    /// A full commit ID. Only the daemon chooses the managed checkout path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_base: Option<String>,
    pub backend: BackendId,
    pub project: ProjectId,
    pub agent: WorkspaceDraftAgent,
    pub settings: WorkspaceDraftSettings,
}

/// An editable project choice before an agent has been selected or discovered.
/// This is not a complete target and cannot be frozen as a first-Send intent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceDraftProjectSelection {
    pub backend: BackendId,
    pub project: ProjectId,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceDraftContent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_selection: Option<WorkspaceDraftProjectSelection>,
    pub target: Option<WorkspaceDraftTarget>,
    pub payload: WorkspaceDraftPayload,
}

/// Only a locally frozen intent: not provisioning, submitted or accepted proof.
/// The original remains available after destination handoff and settlement.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceDraftIntent {
    pub operation: WorkspaceProvisioningId,
    pub draft: WorkspaceDraftId,
    pub source_revision: u64,
    pub target: WorkspaceDraftTarget,
    pub payload: WorkspaceDraftPayload,
}

/// Client-local proposal, retained before Reserve. These identities are not
/// authentication, registry membership, execution or native acceptance evidence.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceDraftProvisioningOriginal {
    pub intent: WorkspaceDraftIntent,
    pub workspace: WorkspaceId,
    pub session: SessionId,
}
impl WorkspaceDraftProvisioningOriginal {
    /// Validate submitted facts before saving, without inventing a durable
    /// revision or cloning the payload. This grants no backend capability.
    pub fn validate_input(
        target: &WorkspaceDraftTarget,
        payload: &WorkspaceDraftPayload,
        session: &SessionId,
    ) -> Result<(), BackendError> {
        crate::workspace::provisioning::validate_input_parts(target, payload, session)?;
        if payload.is_empty() {
            return Err(invalid("invalid provisioning original"));
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<(), BackendError> {
        crate::workspace::provisioning::validate_original(&self.intent, &self.session)
    }
}

/// Lossless reference to the document's immutable intent, without a third copy
/// of its potentially large payload. Neither this proposal nor a Missing lookup
/// authorizes dispatch or allocating replacement identities.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceDraftProposal {
    pub operation: WorkspaceProvisioningId,
    pub workspace: WorkspaceId,
    pub session: SessionId,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceDraft {
    pub window: ClientWindowId,
    pub draft: WorkspaceDraftId,
    pub revision: u64,
    pub content: WorkspaceDraftContent,
    // Explicit null is an unfrozen draft; absence is a damaged document, not
    // permission to replace an original operation whose custody was lost.
    #[serde(deserialize_with = "required_intent")]
    pub intent: Option<WorkspaceDraftIntent>,
    // Required in the current document version. Absence must not erase a
    // proposal whose Reserve receipt was lost.
    #[serde(deserialize_with = "required_provisioning")]
    pub provisioning: Option<WorkspaceDraftProposal>,
    // Required nullable historical facts. Missing fields cannot silently reset
    // possible delivery or replace the original reservation after restart.
    #[serde(deserialize_with = "required_reservation")]
    pub reservation: Option<WorkspaceDraftReservation>,
    #[serde(deserialize_with = "required_execution")]
    pub execution: Option<WorkspaceDraftExecution>,
    #[serde(deserialize_with = "required_acceptance")]
    pub acceptance: Option<WorkspaceDraftAcceptance>,
    /// A save after freeze invalidates this fence even when content compares equal.
    pub source_unchanged: bool,
    pub settled: Vec<SettledWorkspaceDraft>,
}
fn required_acceptance<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<WorkspaceDraftAcceptance>, D::Error> {
    Option::deserialize(deserializer)
}
fn required_reservation<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<WorkspaceDraftReservation>, D::Error> {
    Option::deserialize(deserializer)
}
fn required_execution<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<WorkspaceDraftExecution>, D::Error> {
    Option::deserialize(deserializer)
}
fn required_provisioning<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<WorkspaceDraftProposal>, D::Error> {
    Option::deserialize(deserializer)
}
fn required_intent<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<WorkspaceDraftIntent>, D::Error> {
    Option::deserialize(deserializer)
}
impl WorkspaceDraft {
    /// Structural custody checks only. Capability/authority must be revalidated
    /// before future execution; saved settings are not a discovery fence.
    pub fn validate(&self) -> Result<(), BackendError> {
        if self.revision == 0 {
            return Err(invalid("workspace draft has no durable revision"));
        }
        validate_content(&self.content)?;
        self.validate_settled()?;
        if self.source_unchanged
            && self.intent.as_ref().is_none_or(|intent| {
                self.content.target.as_ref() != Some(&intent.target)
                    || self.content.payload != intent.payload
            })
        {
            return Err(invalid("invalid workspace draft edit fence"));
        }
        if let Some(intent) = &self.intent {
            if intent.draft != self.draft
                || intent.source_revision == 0
                || intent.source_revision >= self.revision
                || intent.payload.is_empty()
            {
                return Err(invalid("invalid workspace draft intent custody"));
            }
            validate_target(&intent.target)?;
            validate_payload(&intent.payload)?;
        }
        if let Some(proposal) = &self.provisioning {
            let intent = self
                .intent
                .as_ref()
                .ok_or_else(|| invalid("workspace draft proposal has no frozen original"))?;
            if proposal.operation != intent.operation {
                return Err(invalid("workspace draft proposal changed its original"));
            }
            crate::workspace::provisioning::validate_reservation_identity(
                &intent.target,
                &proposal.session,
            )?;
            if let Some(reservation) = &self.reservation {
                reservation.validate_destination(intent, proposal)?;
            }
        } else if self.reservation.is_some() {
            return Err(invalid(if self.intent.is_none() {
                "client reservation has no frozen original"
            } else {
                "client reservation has no proposal"
            }));
        }
        if let Some(execution) = &self.execution {
            let reservation = self
                .reservation
                .as_ref()
                .ok_or_else(|| invalid("client execution has no reservation"))?;
            execution.validate_against(reservation)?;
        }
        if let Some(acceptance) = &self.acceptance {
            if self.execution.is_none() {
                return Err(invalid("client acceptance has no retained execution"));
            }
            acceptance.validate_against(
                self.provisioning.as_ref().expect("validated reservation"),
                self.reservation.as_ref().expect("validated execution"),
            )?;
        }
        if let Some(intent) = &self.intent {
            // Each custody fact requires a separate durable append.
            let appends = 1
                + u64::from(self.provisioning.is_some())
                + u64::from(self.reservation.is_some())
                + u64::from(self.execution.is_some())
                + u64::from(self.acceptance.is_some());
            let minimum = intent
                .source_revision
                .checked_add(appends)
                .ok_or_else(|| invalid("workspace draft custody revision overflow"))?;
            if self.revision < minimum || (self.source_unchanged && self.revision != minimum) {
                return Err(invalid(
                    "workspace draft custody has an impossible revision",
                ));
            }
        }
        Ok(())
    }
}

pub fn validate_content(content: &WorkspaceDraftContent) -> Result<(), BackendError> {
    if content.project_selection.is_some() && content.target.is_some() {
        return Err(invalid("workspace draft has competing editable selections"));
    }
    if let Some(target) = &content.target {
        validate_target(target)?;
    }
    validate_payload(&content.payload)
}
pub(crate) fn validate_target(target: &WorkspaceDraftTarget) -> Result<(), BackendError> {
    if let Some(base) = &target.worktree_base
        && (!matches!(base.len(), 40 | 64) || !base.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(invalid("a worktree requires a full base commit"));
    }
    if let WorkspaceDraftAgent::Session { agent } = &target.agent {
        validate_label(agent)?;
    }
    if let Some(model) = &target.settings.model {
        validate_label(&model.provider)?;
        validate_label(&model.id)?;
    }
    if let Some(thinking) = &target.settings.thinking {
        validate_label(thinking)?;
    }
    Ok(())
}
fn validate_label(value: &str) -> Result<(), BackendError> {
    if value.is_empty()
        || value.trim() != value
        || value.len() > 4096
        || value.chars().any(char::is_control)
    {
        return Err(invalid("invalid workspace draft selection"));
    }
    Ok(())
}
pub(crate) fn validate_payload(payload: &WorkspaceDraftPayload) -> Result<(), BackendError> {
    if payload.attachments.len() > 256 {
        return Err(invalid("too many workspace draft attachments"));
    }
    // Keep both the editable body and its frozen copy within the private
    // document budget, including worst-case JSON escaping. Not an agent limit.
    let mut bytes = payload.text.len();
    for attachment in &payload.attachments {
        match attachment {
            WorkspaceDraftAttachment::Image {
                mime_type,
                data,
                display_name,
            } => {
                bytes = bytes
                    .saturating_add(mime_type.len())
                    .saturating_add(data.len())
                    .saturating_add(display_name.as_ref().map_or(0, String::len));
                validate_label(mime_type)?;
                if data.is_empty() {
                    return Err(invalid("empty workspace draft image"));
                }
                if let Some(name) = display_name {
                    validate_label(name)?;
                }
            }
            WorkspaceDraftAttachment::TextFile { name, text } => {
                bytes = bytes.saturating_add(name.len()).saturating_add(text.len());
                validate_label(name)?;
            }
        }
    }
    if bytes > 4 * 1024 * 1024 {
        return Err(BackendError::new(
            ErrorCode::Oversized,
            "workspace draft payload exceeds the local custody limit",
        ));
    }
    Ok(())
}
fn invalid(detail: &str) -> BackendError {
    BackendError::new(ErrorCode::InvalidInput, detail)
}

/// ID-free local observation. Admission is bounded and nonblocking; accepted IO
/// survives dropping this future. A failed/unknown write requires reload of the
/// same window+operation before any retry, never execution from an unconfirmed
/// in-memory value. No ServiceId, RequestId or fake backend identity is needed.
pub type WorkspaceDraftJob =
    Pin<Box<dyn Future<Output = Result<Option<WorkspaceDraft>, BackendError>> + Send>>;

pub trait WorkspaceDraftPersistence: Send + Sync {
    fn load(&self, window: ClientWindowId) -> Result<WorkspaceDraftJob, BackendError>;
    /// Create/update the editable content only; an unresolved intent is retained.
    /// expected_revision=0 creates the one document for this logical window.
    fn save(
        &self,
        window: ClientWindowId,
        draft: WorkspaceDraftId,
        expected_revision: u64,
        content: WorkspaceDraftContent,
    ) -> Result<WorkspaceDraftJob, BackendError>;
    /// Explicit Send freezes an already-durable, nonempty, fully selected draft.
    /// It does NOT dispatch anything. An unresolved operation cannot be replaced.
    fn freeze(
        &self,
        window: ClientWindowId,
        draft: WorkspaceDraftId,
        expected_revision: u64,
        operation: WorkspaceProvisioningId,
    ) -> Result<WorkspaceDraftJob, BackendError>;
    /// Durably retain the exact frozen original's proposed identities before
    /// Reserve. A matching retry returns existing custody even after later
    /// edits; substitution fails closed. This neither reserves nor sends input.
    fn prepare_provisioning(
        &self,
        window: ClientWindowId,
        draft: WorkspaceDraftId,
        expected_revision: u64,
        original: WorkspaceDraftProvisioningOriginal,
    ) -> Result<WorkspaceDraftJob, BackendError>;
    /// Retain a fully correlated reservation without another payload copy.
    /// Exact duplicates are read-only, including after later editable saves.
    fn retain_reservation(
        &self,
        window: ClientWindowId,
        draft: WorkspaceDraftId,
        expected_revision: u64,
        reservation: WorkspaceDraftReservation,
    ) -> Result<WorkspaceDraftJob, BackendError>;
    /// Append one original may-have-sent identity. An existing marker is a
    /// Conflict, even if identical: reloading/duplicate IO never permits Execute.
    /// A NEW successful write alone is still not a permit; the caller must also
    /// retain the original live prepared request. Uncertain IO cannot release it.
    fn begin_execution(
        &self,
        window: ClientWindowId,
        draft: WorkspaceDraftId,
        expected_revision: u64,
        execution: WorkspaceDraftExecution,
    ) -> Result<WorkspaceDraftJob, BackendError>;
    /// Retain an already correlated historical ACK after execution custody.
    /// An identical receipt observes the existing document. The editable body
    /// and frozen original stay intact through acceptance retention.
    fn retain_acceptance(
        &self,
        window: ClientWindowId,
        draft: WorkspaceDraftId,
        expected_revision: u64,
        acceptance: WorkspaceDraftAcceptance,
    ) -> Result<WorkspaceDraftJob, BackendError>;
    /// Archive the exact source only after the destination proof is durable.
    /// `allow_clear` records the caller's check for newer buffered edits.
    fn settle_source(
        &self,
        window: ClientWindowId,
        draft: WorkspaceDraftId,
        expected_revision: u64,
        handoff: WorkspaceDraftHandoff,
        allow_clear: bool,
    ) -> Result<WorkspaceDraftJob, BackendError>;
}
