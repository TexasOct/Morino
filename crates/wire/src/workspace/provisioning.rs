//! Durable workspace-provisioning reservation transport.
//!
//! The wire carries the original proposal and reserved membership facts only. The
//! daemon-owned client correlation is never supplied by or returned to a client.
use std::path::Path;

use octarium_api::{
    self as api, BackendId, ServiceId,
    workspace::{
        drafts::{
            self, WorkspaceDraftAgent, WorkspaceDraftAttachment, WorkspaceDraftId,
            WorkspaceDraftIntent, WorkspaceDraftModel, WorkspaceDraftPayload,
            WorkspaceDraftSettings, WorkspaceDraftTarget,
        },
        provisioning::{
            self, WorkspaceReservationRecord, WorkspaceReservationRequest,
            WorkspaceReservationState,
        },
    },
};
use octarium_domain::{
    SessionId,
    workspace::{ProjectId, TerminalAgentKind, WorkspaceId},
};
use serde::{Deserialize, Serialize};

use crate::{
    check_schema,
    error::WireBackendError,
    ids::{WireServiceId, WireSessionKey},
    session::WireSessionOptionChange,
};

pub const OPERATION_WORKSPACE_PROVISIONING: &str = "workspace.provisioning.v1";
pub const FEATURE_WORKSPACE_PROVISIONING_RESERVE: &str = "workspace.provisioning.reserve.v1";

pub const FEATURE_WORKSPACE_PROVISIONING_WORKTREE: &str = "workspace.provisioning.worktree.v1";

const VALIDATION_CLIENT: &str = "wire-validation";

mod execution;
pub use execution::{
    FEATURE_WORKSPACE_EXECUTION, FEATURE_WORKSPACE_IMAGE_EXECUTION, OPERATION_WORKSPACE_EXECUTION,
    OPERATION_WORKSPACE_IMAGE_EXECUTION, WireWorkspaceExecutionAction, WireWorkspaceExecutionReply,
    WireWorkspaceExecutionRequest, WireWorkspaceExecutionState,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireWorkspaceDraftModel {
    pub provider: String,
    pub id: String,
}
impl WireWorkspaceDraftModel {
    pub fn to_api(&self) -> WorkspaceDraftModel {
        WorkspaceDraftModel {
            provider: self.provider.clone(),
            id: self.id.clone(),
        }
    }
}
impl From<&WorkspaceDraftModel> for WireWorkspaceDraftModel {
    fn from(value: &WorkspaceDraftModel) -> Self {
        Self {
            provider: value.provider.clone(),
            id: value.id.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireWorkspaceDraftSettings {
    pub model: Option<WireWorkspaceDraftModel>,
    pub thinking: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<WireSessionOptionChange>,
}
impl WireWorkspaceDraftSettings {
    pub fn to_api(&self) -> WorkspaceDraftSettings {
        WorkspaceDraftSettings {
            model: self.model.as_ref().map(WireWorkspaceDraftModel::to_api),
            thinking: self.thinking.clone(),
            options: self.options.iter().cloned().map(Into::into).collect(),
        }
    }
}
impl From<&WorkspaceDraftSettings> for WireWorkspaceDraftSettings {
    fn from(value: &WorkspaceDraftSettings) -> Self {
        Self {
            model: value.model.as_ref().map(WireWorkspaceDraftModel::from),
            thinking: value.thinking.clone(),
            options: value.options.iter().map(Into::into).collect(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireTerminalAgentKind {
    ClaudeCode,
    OpenCode,
    Codex,
    Pi,
    Antigravity,
    Kilo,
    Cursor,
    Copilot,
    Droid,
}
impl From<TerminalAgentKind> for WireTerminalAgentKind {
    fn from(value: TerminalAgentKind) -> Self {
        match value {
            TerminalAgentKind::ClaudeCode => Self::ClaudeCode,
            TerminalAgentKind::OpenCode => Self::OpenCode,
            TerminalAgentKind::Codex => Self::Codex,
            TerminalAgentKind::Pi => Self::Pi,
            TerminalAgentKind::Antigravity => Self::Antigravity,
            TerminalAgentKind::Kilo => Self::Kilo,
            TerminalAgentKind::Cursor => Self::Cursor,
            TerminalAgentKind::Copilot => Self::Copilot,
            TerminalAgentKind::Droid => Self::Droid,
        }
    }
}
impl From<WireTerminalAgentKind> for TerminalAgentKind {
    fn from(value: WireTerminalAgentKind) -> Self {
        match value {
            WireTerminalAgentKind::ClaudeCode => Self::ClaudeCode,
            WireTerminalAgentKind::OpenCode => Self::OpenCode,
            WireTerminalAgentKind::Codex => Self::Codex,
            WireTerminalAgentKind::Pi => Self::Pi,
            WireTerminalAgentKind::Antigravity => Self::Antigravity,
            WireTerminalAgentKind::Kilo => Self::Kilo,
            WireTerminalAgentKind::Cursor => Self::Cursor,
            WireTerminalAgentKind::Copilot => Self::Copilot,
            WireTerminalAgentKind::Droid => Self::Droid,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WireWorkspaceDraftAgent {
    Session { agent: String },
    Terminal { product: WireTerminalAgentKind },
}
impl WireWorkspaceDraftAgent {
    pub fn to_api(&self) -> WorkspaceDraftAgent {
        match self {
            Self::Session { agent } => WorkspaceDraftAgent::Session {
                agent: agent.clone(),
            },
            Self::Terminal { product } => WorkspaceDraftAgent::Terminal {
                product: (*product).into(),
            },
        }
    }
}
impl From<&WorkspaceDraftAgent> for WireWorkspaceDraftAgent {
    fn from(value: &WorkspaceDraftAgent) -> Self {
        match value {
            WorkspaceDraftAgent::Session { agent } => Self::Session {
                agent: agent.clone(),
            },
            WorkspaceDraftAgent::Terminal { product } => Self::Terminal {
                product: (*product).into(),
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireWorkspaceDraftTarget {
    /// A full commit ID. Only the daemon chooses the managed checkout path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_base: Option<String>,
    pub backend: String,
    pub project: String,
    pub agent: WireWorkspaceDraftAgent,
    pub settings: WireWorkspaceDraftSettings,
}
impl WireWorkspaceDraftTarget {
    pub fn to_api(&self) -> Result<WorkspaceDraftTarget, WireBackendError> {
        Ok(WorkspaceDraftTarget {
            worktree_base: self.worktree_base.clone(),
            backend: BackendId::parse(self.backend.clone()).map_err(WireBackendError::invalid)?,
            project: ProjectId::from_persisted_path(Path::new(&self.project))
                .map_err(|error| WireBackendError::invalid(error.to_string()))?,
            agent: self.agent.to_api(),
            settings: self.settings.to_api(),
        })
    }
}
impl From<&WorkspaceDraftTarget> for WireWorkspaceDraftTarget {
    fn from(value: &WorkspaceDraftTarget) -> Self {
        Self {
            worktree_base: value.worktree_base.clone(),
            backend: value.backend.as_str().to_owned(),
            project: value.project.as_str().to_owned(),
            agent: (&value.agent).into(),
            settings: (&value.settings).into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WireWorkspaceDraftAttachment {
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
impl WireWorkspaceDraftAttachment {
    pub fn to_api(&self) -> WorkspaceDraftAttachment {
        match self {
            Self::Image {
                mime_type,
                data,
                display_name,
            } => WorkspaceDraftAttachment::Image {
                mime_type: mime_type.clone(),
                data: data.clone(),
                display_name: display_name.clone(),
            },
            Self::TextFile { name, text } => WorkspaceDraftAttachment::TextFile {
                name: name.clone(),
                text: text.clone(),
            },
        }
    }
}
impl From<&WorkspaceDraftAttachment> for WireWorkspaceDraftAttachment {
    fn from(value: &WorkspaceDraftAttachment) -> Self {
        match value {
            WorkspaceDraftAttachment::Image {
                mime_type,
                data,
                display_name,
            } => Self::Image {
                mime_type: mime_type.clone(),
                data: data.clone(),
                display_name: display_name.clone(),
            },
            WorkspaceDraftAttachment::TextFile { name, text } => Self::TextFile {
                name: name.clone(),
                text: text.clone(),
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireWorkspaceDraftPayload {
    pub text: String,
    pub attachments: Vec<WireWorkspaceDraftAttachment>,
}
impl WireWorkspaceDraftPayload {
    pub fn to_api(&self) -> WorkspaceDraftPayload {
        WorkspaceDraftPayload {
            text: self.text.clone(),
            attachments: self
                .attachments
                .iter()
                .map(WireWorkspaceDraftAttachment::to_api)
                .collect(),
        }
    }
}
impl From<&WorkspaceDraftPayload> for WireWorkspaceDraftPayload {
    fn from(value: &WorkspaceDraftPayload) -> Self {
        Self {
            text: value.text.clone(),
            attachments: value
                .attachments
                .iter()
                .map(WireWorkspaceDraftAttachment::from)
                .collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireWorkspaceDraftIntent {
    pub operation: String,
    pub draft: String,
    pub source_revision: u64,
    pub target: WireWorkspaceDraftTarget,
    pub payload: WireWorkspaceDraftPayload,
}
impl WireWorkspaceDraftIntent {
    pub fn to_api(&self) -> Result<WorkspaceDraftIntent, WireBackendError> {
        Ok(WorkspaceDraftIntent {
            operation: api::workspace::drafts::WorkspaceProvisioningId::parse(
                self.operation.clone(),
            )
            .map_err(WireBackendError::invalid)?,
            draft: WorkspaceDraftId::parse(self.draft.clone())
                .map_err(WireBackendError::invalid)?,
            source_revision: self.source_revision,
            target: self.target.to_api()?,
            payload: self.payload.to_api(),
        })
    }
}
impl From<&WorkspaceDraftIntent> for WireWorkspaceDraftIntent {
    fn from(value: &WorkspaceDraftIntent) -> Self {
        Self {
            operation: value.operation.as_str().to_owned(),
            draft: value.draft.as_str().to_owned(),
            source_revision: value.source_revision,
            target: (&value.target).into(),
            payload: (&value.payload).into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireWorkspaceReservationState {
    Reserved,
}
impl From<WorkspaceReservationState> for WireWorkspaceReservationState {
    fn from(_: WorkspaceReservationState) -> Self {
        Self::Reserved
    }
}
impl From<WireWorkspaceReservationState> for WorkspaceReservationState {
    fn from(_: WireWorkspaceReservationState) -> Self {
        Self::Reserved
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireWorkspaceReservationOriginal {
    pub intent: WireWorkspaceDraftIntent,
    pub workspace: String,
    pub session: String,
}
impl WireWorkspaceReservationOriginal {
    pub fn to_api(
        &self,
        client: api::workspace::provisioning::WorkspaceProvisioningClient,
    ) -> Result<WorkspaceReservationRequest, WireBackendError> {
        let request = self.decode(client)?;
        request
            .validate()
            .map_err(|error| WireBackendError::from(&error))?;
        Ok(request)
    }

    fn decode(
        &self,
        client: api::workspace::provisioning::WorkspaceProvisioningClient,
    ) -> Result<WorkspaceReservationRequest, WireBackendError> {
        Ok(WorkspaceReservationRequest {
            client,
            intent: self.intent.to_api()?,
            workspace: WorkspaceId::parse(&self.workspace)
                .map_err(|error| WireBackendError::invalid(error.to_string()))?,
            session: SessionId::new(&self.session),
        })
    }
}
impl From<&WorkspaceReservationRequest> for WireWorkspaceReservationOriginal {
    fn from(value: &WorkspaceReservationRequest) -> Self {
        Self {
            intent: (&value.intent).into(),
            workspace: value.workspace.as_str().to_owned(),
            session: value.session.0.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireWorkspaceReservationRecord {
    pub original: WireWorkspaceReservationOriginal,
    pub state: WireWorkspaceReservationState,
    pub revision: u64,
    pub destination: WireSessionKey,
    pub membership_epoch: u64,
    pub effective_agent: String,
    pub effective_settings: WireWorkspaceDraftSettings,
}
impl WireWorkspaceReservationRecord {
    pub fn validate(&self) -> Result<(), WireBackendError> {
        let client =
            api::workspace::provisioning::WorkspaceProvisioningClient::parse(VALIDATION_CLIENT)
                .expect("literal validation client");
        self.to_api(client).map(|_| ())
    }

    pub fn to_api(
        &self,
        client: api::workspace::provisioning::WorkspaceProvisioningClient,
    ) -> Result<WorkspaceReservationRecord, WireBackendError> {
        let original = self.original.decode(client)?;
        let destination = match self.destination.to_api() {
            Ok(destination) => destination,
            Err(error) => {
                // Report invalid original input before a malformed destination.
                original
                    .validate()
                    .map_err(|error| WireBackendError::from(&error))?;
                return Err(error);
            }
        };
        let record = WorkspaceReservationRecord {
            original,
            state: self.state.into(),
            revision: self.revision,
            destination,
            membership_epoch: self.membership_epoch,
            effective_agent: self.effective_agent.clone(),
            effective_settings: self.effective_settings.to_api(),
        };
        record
            .validate()
            .map_err(|error| WireBackendError::from(&error))?;
        Ok(record)
    }
}
impl From<&WorkspaceReservationRecord> for WireWorkspaceReservationRecord {
    fn from(value: &WorkspaceReservationRecord) -> Self {
        Self {
            original: (&value.original).into(),
            state: value.state.into(),
            revision: value.revision,
            destination: (&value.destination).into(),
            membership_epoch: value.membership_epoch,
            effective_agent: value.effective_agent.clone(),
            effective_settings: (&value.effective_settings).into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WireWorkspaceProvisioningAction {
    Reserve {
        expected_service: WireServiceId,
        intent: Box<WireWorkspaceDraftIntent>,
        workspace: String,
        session: String,
    },
    Inspect {
        expected_service: WireServiceId,
        operation: String,
    },
}
impl WireWorkspaceProvisioningAction {
    fn to_command(
        &self,
        client: api::workspace::provisioning::WorkspaceProvisioningClient,
    ) -> Result<WorkspaceProvisioningCommand, WireBackendError> {
        match self {
            Self::Reserve {
                expected_service,
                intent,
                workspace,
                session,
            } => {
                let expected = expected_service.to_api()?;
                if expected.epoch == 0 {
                    return Err(WireBackendError::invalid(
                        "provisioning service epoch is zero",
                    ));
                }
                let intent = intent.to_api()?;
                let request = WorkspaceReservationRequest {
                    client,
                    intent,
                    workspace: WorkspaceId::parse(workspace)
                        .map_err(|error| WireBackendError::invalid(error.to_string()))?,
                    session: SessionId::new(session),
                };
                if request.intent.target.backend != expected.backend {
                    return Err(WireBackendError::invalid(
                        "provisioning target belongs to a different backend",
                    ));
                }
                request
                    .validate()
                    .map_err(|error| WireBackendError::from(&error))?;
                Ok(WorkspaceProvisioningCommand::Reserve {
                    expected,
                    request: Box::new(request),
                })
            }
            Self::Inspect {
                expected_service,
                operation,
            } => {
                let expected = expected_service.to_api()?;
                if expected.epoch == 0 {
                    return Err(WireBackendError::invalid(
                        "provisioning service epoch is zero",
                    ));
                }
                Ok(WorkspaceProvisioningCommand::Inspect {
                    expected,
                    operation: drafts::WorkspaceProvisioningId::parse(operation.clone())
                        .map_err(WireBackendError::invalid)?,
                })
            }
        }
    }
}

/// Fully validated command; the client correlation is daemon-owned and never wire input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceProvisioningCommand {
    Reserve {
        expected: ServiceId,
        request: Box<WorkspaceReservationRequest>,
    },
    Inspect {
        expected: ServiceId,
        operation: drafts::WorkspaceProvisioningId,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireWorkspaceProvisioningRequest {
    pub schema: u32,
    pub action: WireWorkspaceProvisioningAction,
}
impl WireWorkspaceProvisioningRequest {
    pub fn validate(&self) -> Result<(), WireBackendError> {
        check_schema(self.schema)?;
        let client = provisioning::WorkspaceProvisioningClient::parse(VALIDATION_CLIENT)
            .expect("literal validation client");
        self.action.to_command(client)?;
        Ok(())
    }

    pub fn to_command(
        &self,
        client: provisioning::WorkspaceProvisioningClient,
    ) -> Result<WorkspaceProvisioningCommand, WireBackendError> {
        check_schema(self.schema)?;
        self.action.to_command(client)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireWorkspaceProvisioningReply {
    pub schema: u32,
    pub operation: String,
    pub record: Option<WireWorkspaceReservationRecord>,
}
impl WireWorkspaceProvisioningReply {
    pub fn validate(&self) -> Result<(), WireBackendError> {
        check_schema(self.schema)?;
        let operation = drafts::WorkspaceProvisioningId::parse(self.operation.clone())
            .map_err(WireBackendError::invalid)?;
        if let Some(record) = &self.record {
            record.validate()?;
            if record.original.intent.operation.as_str() != operation.as_str() {
                return Err(WireBackendError::invalid(
                    "reservation reply names a different operation",
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
