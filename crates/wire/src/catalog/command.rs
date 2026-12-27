//! Wire command variants, results, and API conversions.

use std::{
    num::NonZeroU64,
    sync::Arc,
    time::{Duration, Instant},
};

use morino_api::{
    Command, CommandResult, commands::ReleasePreparation, identity::ExtensionRequestVersion,
};
use morino_domain::workspace::ProjectId;
use serde::{Deserialize, Serialize};

use super::{WireProjectMetadata, WireSessionCommand, WireWorkspaceDefinition};
use crate::{
    conversation::{
        WirePromptImage,
        subagents::{WireObservationInspectRequest, WireObservationSteerRequest},
    },
    error::WireBackendError,
    files::{WireFileFingerprint, WireLineEnding, WireSaveTarget},
    ids::{
        WireBackendId, WireFileKey, WirePath, WirePreparationToken, WireRequestId, WireServiceId,
        WireSessionKey, WireWorkspaceKey,
    },
    lifecycle::WireRuntimeLease,
    session::{
        WireDeliveryReceipt, WireExtensionAnswer, WireMessageKey, WirePermissionDecision,
        WirePromptMode, WireQueueControlReceipt, WireQueueItemAction, WireQueueItemId,
        WireQueueItemReceipt, WireQueuePayload, WireQueueRecoveryKey, WireReleasePreparation,
        WireSessionInitialState, WireSessionOpenSource, WireSettingsIntent,
    },
    workspace::naming::{WireWorkspaceNameProvenance, WireWorkspaceNaming},
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireCommand {
    OpenSession {
        session: WireSessionKey,
    },
    CreateSession {
        workspace: WireWorkspaceKey,
    },
    RenameSession {
        session: WireSessionKey,
        name: String,
        expected_service: WireServiceId,
        expected_opening_incarnation: u64,
    },
    SetSessionTitle {
        session: WireSessionKey,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// Persists the service-owned read position, not client-local UI progress.
    MarkRead {
        service: WireServiceId,
        through: WireMessageKey,
    },
    ArchiveSession {
        session: WireSessionKey,
        archived_at: u64,
    },
    RestoreSession {
        session: WireSessionKey,
    },
    SaveFile {
        file: WireFileKey,
        generation: u64,
        text: String,
        line_ending: WireLineEnding,
        target: WireSaveTarget,
    },
    RegisterProject {
        root: WirePath,
        display_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
    UpdateProject {
        project: WireProjectMetadata,
    },
    RenameProject {
        backend: WireBackendId,
        project: WirePath,
        expected_generation: String,
        expected_revision: u64,
        name: String,
    },
    SetProjectAgent {
        project: WirePath,
        agent: String,
    },
    RemoveProject {
        project: WirePath,
    },
    RegisterWorkspace {
        definition: WireWorkspaceDefinition,
    },
    UpdateWorkspace {
        definition: WireWorkspaceDefinition,
    },
    RenameWorkspace {
        workspace: WireWorkspaceKey,
        expected_revision: u64,
        name: String,
    },
    RemoveWorkspace {
        workspace: WireWorkspaceKey,
    },
    FlushPersistence,
    ClaimQueueRecovery {
        key: WireQueueRecoveryKey,
    },
    AcknowledgeQueueRecovery {
        key: WireQueueRecoveryKey,
        claim: WireRequestId,
    },
    OpenSessionAt {
        session: WireSessionKey,
        source: WireSessionOpenSource,
        workspace_root: WirePath,
    },
    OpenSessionInitialized {
        session: WireSessionKey,
        source: WireSessionOpenSource,
        workspace_root: WirePath,
        initial: WireSessionInitialState,
    },
    CreateSessionInitialized {
        workspace: WireWorkspaceKey,
        initial: WireSessionInitialState,
    },
    CreateSessionWithProjectAgent {
        workspace: WireWorkspaceKey,
        agent: String,
    },
    EnsureSessionRuntime {
        session: WireSessionKey,
    },
    DiscoverSessionCommands {
        session: WireSessionKey,
    },
    Prompt {
        session: WireSessionKey,
        text: String,
        mode: WirePromptMode,
    },
    PromptWithImages {
        session: WireSessionKey,
        text: String,
        images: Vec<WirePromptImage>,
        mode: WirePromptMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client_message_id: Option<String>,
    },
    Settings {
        session: WireSessionKey,
        intent: WireSettingsIntent,
    },
    CompactSession {
        lease: WireRuntimeLease,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        custom_instructions: Option<String>,
    },
    DecidePermission {
        lease: WireRuntimeLease,
        request: String,
        decision: WirePermissionDecision,
    },
    ClearQueue {
        lease: WireRuntimeLease,
    },
    ChangeQueueItem {
        lease: WireRuntimeLease,
        item: WireQueueItemId,
        action: WireQueueItemAction,
    },
    StopWork {
        lease: WireRuntimeLease,
    },
    InspectSubagentObservation {
        lease: WireRuntimeLease,
        request: WireObservationInspectRequest,
    },
    RefreshSubagentObservation {
        lease: WireRuntimeLease,
    },
    SteerSubagentObservation {
        lease: WireRuntimeLease,
        request: WireObservationSteerRequest,
    },
    CancelSubagentInspection {
        lease: WireRuntimeLease,
        request_id: String,
    },
    ReleaseSession {
        lease: WireRuntimeLease,
    },
    PrepareSessionClose {
        session: WireSessionKey,
    },
    PrepareSessionCloseAt {
        session: WireSessionKey,
        incarnation: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lease: Option<WireRuntimeLease>,
    },
    PrepareSessionCloseAtBy {
        session: WireSessionKey,
        incarnation: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lease: Option<WireRuntimeLease>,
        deadline_after_ms: u64,
    },
    CancelSessionClose {
        token: WirePreparationToken,
    },
    CommitSessionClose {
        token: WirePreparationToken,
    },
    RespondToExtension {
        lease: WireRuntimeLease,
        request: String,
        version: u64,
        answer: WireExtensionAnswer,
    },
    PrepareWorkspaceRelease {
        workspace: WireWorkspaceKey,
    },
    PrepareWorkspaceReleaseBy {
        workspace: WireWorkspaceKey,
        deadline_after_ms: u64,
    },
    ApproveWorkspaceRelease {
        token: WirePreparationToken,
        leases: Vec<WireRuntimeLease>,
    },
    CancelWorkspaceRelease {
        token: WirePreparationToken,
    },
    CommitWorkspaceRelease {
        token: WirePreparationToken,
    },
}

impl WireCommand {
    pub fn name(&self) -> &'static str {
        match self {
            Self::OpenSession { .. } => "open_session",
            Self::CreateSession { .. } => "create_session",
            Self::RenameSession { .. } => "rename_session",
            Self::SetSessionTitle { .. } => "set_session_title",
            Self::MarkRead { .. } => "mark_read",
            Self::ArchiveSession { .. } => "archive_session",
            Self::RestoreSession { .. } => "restore_session",
            Self::SaveFile { .. } => "save_file",
            Self::RegisterProject { .. } => "register_project",
            Self::UpdateProject { .. } => "update_project",
            Self::RenameProject { .. } => "rename_project",
            Self::SetProjectAgent { .. } => "set_project_agent",
            Self::RemoveProject { .. } => "remove_project",
            Self::RegisterWorkspace { .. } => "register_workspace",
            Self::UpdateWorkspace { .. } => "update_workspace",
            Self::RenameWorkspace { .. } => "rename_workspace",
            Self::RemoveWorkspace { .. } => "remove_workspace",
            Self::FlushPersistence => "flush_persistence",
            Self::ClaimQueueRecovery { .. } => "claim_queue_recovery",
            Self::AcknowledgeQueueRecovery { .. } => "acknowledge_queue_recovery",
            Self::OpenSessionAt { .. } => "open_session_at",
            Self::OpenSessionInitialized { .. } => "open_session_initialized",
            Self::CreateSessionInitialized { .. } => "create_session_initialized",
            Self::CreateSessionWithProjectAgent { .. } => "create_session_with_project_agent",
            Self::EnsureSessionRuntime { .. } => "ensure_session_runtime",
            Self::DiscoverSessionCommands { .. } => "discover_session_commands",
            Self::Prompt { .. } => "prompt",
            Self::PromptWithImages { .. } => "prompt_with_images",
            Self::Settings { .. } => "settings",
            Self::CompactSession { .. } => "compact_session",
            Self::DecidePermission { .. } => "decide_permission",
            Self::ClearQueue { .. } => "clear_queue",
            Self::ChangeQueueItem { .. } => "change_queue_item",
            Self::StopWork { .. } => "stop_work",
            Self::InspectSubagentObservation { .. } => "inspect_subagent_observation",
            Self::RefreshSubagentObservation { .. } => "refresh_subagent_observation",
            Self::SteerSubagentObservation { .. } => "steer_subagent_observation",
            Self::CancelSubagentInspection { .. } => "cancel_subagent_inspection",
            Self::ReleaseSession { .. } => "release_session",
            Self::PrepareSessionClose { .. } => "prepare_session_close",
            Self::PrepareSessionCloseAt { .. } => "prepare_session_close_at",
            Self::PrepareSessionCloseAtBy { .. } => "prepare_session_close_at_by",
            Self::CancelSessionClose { .. } => "cancel_session_close",
            Self::CommitSessionClose { .. } => "commit_session_close",
            Self::RespondToExtension { .. } => "respond_to_extension",
            Self::PrepareWorkspaceRelease { .. } => "prepare_workspace_release",
            Self::PrepareWorkspaceReleaseBy { .. } => "prepare_workspace_release_by",
            Self::ApproveWorkspaceRelease { .. } => "approve_workspace_release",
            Self::CancelWorkspaceRelease { .. } => "cancel_workspace_release",
            Self::CommitWorkspaceRelease { .. } => "commit_workspace_release",
        }
    }
}

impl TryFrom<WireCommand> for Command {
    type Error = WireBackendError;

    fn try_from(value: WireCommand) -> Result<Self, Self::Error> {
        Ok(match value {
            WireCommand::OpenSession { session } => Command::OpenSession {
                session: session.to_api()?,
            },
            WireCommand::CreateSession { workspace } => Command::CreateSession {
                workspace: workspace.to_api()?,
            },
            WireCommand::RenameSession {
                session,
                name,
                expected_service,
                expected_opening_incarnation,
            } => Command::RenameSession {
                session: session.to_api()?,
                name,
                expected_service: expected_service.to_api()?,
                expected_opening_incarnation,
            },
            WireCommand::SetSessionTitle { session, name } => Command::SetSessionTitle {
                session: session.to_api()?,
                name,
            },
            WireCommand::MarkRead { service, through } => Command::MarkRead {
                service: service.to_api()?,
                through: through.to_api()?,
            },
            WireCommand::ArchiveSession {
                session,
                archived_at,
            } => Command::ArchiveSession {
                session: session.to_api()?,
                archived_at,
            },
            WireCommand::RestoreSession { session } => Command::RestoreSession {
                session: session.to_api()?,
            },
            WireCommand::SaveFile {
                file,
                generation,
                text,
                line_ending,
                target,
            } => Command::SaveFile {
                file: file.to_api()?,
                generation,
                text: Arc::new(text),
                line_ending: line_ending.into(),
                target: target.to_api(),
            },
            WireCommand::RegisterProject {
                root,
                display_name,
                description,
            } => Command::RegisterProject {
                root: root.to_path_buf(),
                display_name,
                description,
            },
            WireCommand::UpdateProject { project } => {
                if ProjectId::from_persisted_path(project.id.as_path()).is_err() {
                    return Err(WireBackendError::invalid("project root is not canonical"));
                }
                Command::UpdateProject {
                    project: project.to_api()?,
                }
            }
            WireCommand::RenameProject {
                backend,
                project,
                expected_generation,
                expected_revision,
                name,
            } => Command::RenameProject {
                backend: backend.to_api()?,
                project: super::project_id(&project)?,
                expected_generation,
                expected_revision,
                name,
            },
            WireCommand::SetProjectAgent { project, agent } => Command::SetProjectAgent {
                project: super::project_id(&project)?,
                agent,
            },
            WireCommand::RemoveProject { project } => Command::RemoveProject {
                project: super::project_id(&project)?,
            },
            WireCommand::RegisterWorkspace { definition } => Command::RegisterWorkspace {
                definition: definition.to_api()?,
            },
            WireCommand::UpdateWorkspace { definition } => Command::UpdateWorkspace {
                definition: definition.to_api()?,
            },
            WireCommand::RenameWorkspace {
                workspace,
                expected_revision,
                name,
            } => Command::RenameWorkspace {
                workspace: workspace.to_api()?,
                expected_revision,
                name,
            },
            WireCommand::RemoveWorkspace { workspace } => Command::RemoveWorkspace {
                workspace: workspace.to_api()?,
            },
            WireCommand::FlushPersistence => Command::FlushPersistence,
            WireCommand::ClaimQueueRecovery { key } => Command::ClaimQueueRecovery {
                key: key.try_into()?,
            },
            WireCommand::AcknowledgeQueueRecovery { key, claim } => {
                Command::AcknowledgeQueueRecovery {
                    key: key.try_into()?,
                    claim: claim.to_api()?,
                }
            }
            WireCommand::OpenSessionAt {
                session,
                source,
                workspace_root,
            } => Command::OpenSessionAt {
                session: session.to_api()?,
                source: source.try_into()?,
                workspace_root: workspace_root.as_path().to_path_buf(),
            },
            WireCommand::OpenSessionInitialized {
                session,
                source,
                workspace_root,
                initial,
            } => Command::OpenSessionInitialized {
                session: session.to_api()?,
                source: source.try_into()?,
                workspace_root: workspace_root.as_path().to_path_buf(),
                initial: initial.into(),
            },
            WireCommand::CreateSessionInitialized { workspace, initial } => {
                Command::CreateSessionInitialized {
                    workspace: workspace.to_api()?,
                    initial: initial.into(),
                }
            }
            WireCommand::CreateSessionWithProjectAgent { workspace, agent } => {
                Command::CreateSessionWithProjectAgent {
                    workspace: workspace.to_api()?,
                    agent,
                }
            }
            WireCommand::EnsureSessionRuntime { session } => Command::EnsureSessionRuntime {
                session: session.to_api()?,
            },
            WireCommand::DiscoverSessionCommands { session } => Command::DiscoverSessionCommands {
                session: session.to_api()?,
            },
            WireCommand::Prompt {
                session,
                text,
                mode,
            } => Command::Prompt {
                session: session.to_api()?,
                text,
                mode: mode.into(),
            },
            WireCommand::PromptWithImages {
                session,
                text,
                images,
                mode,
                client_message_id,
            } => Command::PromptWithImages {
                session: session.to_api()?,
                text,
                images: images.into_iter().map(Into::into).collect(),
                mode: mode.into(),
                client_message_id,
            },
            WireCommand::Settings { session, intent } => Command::Settings {
                session: session.to_api()?,
                intent: intent.try_into()?,
            },
            WireCommand::CompactSession {
                lease,
                custom_instructions,
            } => Command::CompactSession {
                lease: lease.to_api()?,
                custom_instructions,
            },
            WireCommand::DecidePermission {
                lease,
                request,
                decision,
            } => Command::DecidePermission {
                lease: lease.to_api()?,
                request,
                decision: decision.into(),
            },
            WireCommand::ClearQueue { lease } => Command::ClearQueue {
                lease: lease.to_api()?,
            },
            WireCommand::ChangeQueueItem {
                lease,
                item,
                action,
            } => Command::ChangeQueueItem {
                lease: lease.to_api()?,
                item: item.try_into()?,
                action: action.into(),
            },
            WireCommand::StopWork { lease } => Command::StopWork {
                lease: lease.to_api()?,
            },
            WireCommand::InspectSubagentObservation { lease, request } => {
                Command::InspectSubagentObservation {
                    lease: lease.to_api()?,
                    request: request.clone().into(),
                }
            }
            WireCommand::RefreshSubagentObservation { lease } => {
                Command::RefreshSubagentObservation {
                    lease: lease.to_api()?,
                }
            }
            WireCommand::SteerSubagentObservation { lease, request } => {
                Command::SteerSubagentObservation {
                    lease: lease.to_api()?,
                    request: request.clone().into(),
                }
            }
            WireCommand::CancelSubagentInspection { lease, request_id } => {
                Command::CancelSubagentInspection {
                    lease: lease.to_api()?,
                    request_id,
                }
            }
            WireCommand::ReleaseSession { lease } => Command::ReleaseSession {
                lease: lease.to_api()?,
            },
            WireCommand::PrepareSessionClose { session } => Command::PrepareSessionClose {
                session: session.to_api()?,
            },
            WireCommand::PrepareSessionCloseAt {
                session,
                incarnation,
                lease,
            } => Command::PrepareSessionCloseAt {
                session: session.to_api()?,
                incarnation,
                lease: lease.map(|lease| lease.to_api()).transpose()?,
            },
            WireCommand::PrepareSessionCloseAtBy {
                session,
                incarnation,
                lease,
                deadline_after_ms,
            } => Command::PrepareSessionCloseAtBy {
                session: session.to_api()?,
                incarnation,
                lease: lease.map(|lease| lease.to_api()).transpose()?,
                admission_deadline: deadline(deadline_after_ms)?,
            },
            WireCommand::CancelSessionClose { token } => Command::CancelSessionClose {
                token: token.to_api()?,
            },
            WireCommand::CommitSessionClose { token } => Command::CommitSessionClose {
                token: token.to_api()?,
            },
            WireCommand::RespondToExtension {
                lease,
                request,
                version,
                answer,
            } => Command::RespondToExtension {
                lease: lease.to_api()?,
                request,
                version: ExtensionRequestVersion::new(
                    NonZeroU64::new(version)
                        .ok_or_else(|| WireBackendError::invalid("extension version is zero"))?,
                ),
                answer: answer.into(),
            },
            WireCommand::PrepareWorkspaceRelease { workspace } => {
                Command::PrepareWorkspaceRelease {
                    workspace: workspace.to_api()?,
                }
            }
            WireCommand::PrepareWorkspaceReleaseBy {
                workspace,
                deadline_after_ms,
            } => Command::PrepareWorkspaceReleaseBy {
                workspace: workspace.to_api()?,
                admission_deadline: deadline(deadline_after_ms)?,
            },
            WireCommand::ApproveWorkspaceRelease { token, leases } => {
                Command::ApproveWorkspaceRelease {
                    token: token.to_api()?,
                    leases: leases
                        .iter()
                        .map(|lease| lease.to_api())
                        .collect::<Result<_, _>>()?,
                }
            }
            WireCommand::CancelWorkspaceRelease { token } => Command::CancelWorkspaceRelease {
                token: token.to_api()?,
            },
            WireCommand::CommitWorkspaceRelease { token } => Command::CommitWorkspaceRelease {
                token: token.to_api()?,
            },
        })
    }
}

impl TryFrom<&Command> for WireCommand {
    type Error = WireBackendError;

    fn try_from(value: &Command) -> Result<Self, Self::Error> {
        Ok(match value {
            Command::OpenSession { session } => Self::OpenSession {
                session: WireSessionKey::from(session),
            },
            Command::CreateSession { workspace } => Self::CreateSession {
                workspace: WireWorkspaceKey::from(workspace),
            },
            Command::RenameSession {
                session,
                name,
                expected_service,
                expected_opening_incarnation,
            } => Self::RenameSession {
                session: WireSessionKey::from(session),
                name: name.clone(),
                expected_service: WireServiceId::from(expected_service),
                expected_opening_incarnation: *expected_opening_incarnation,
            },
            Command::SetSessionTitle { session, name } => Self::SetSessionTitle {
                session: WireSessionKey::from(session),
                name: name.clone(),
            },
            Command::MarkRead { service, through } => Self::MarkRead {
                service: WireServiceId::from(service),
                through: WireMessageKey::from(through),
            },
            Command::ArchiveSession {
                session,
                archived_at,
            } => Self::ArchiveSession {
                session: WireSessionKey::from(session),
                archived_at: *archived_at,
            },
            Command::RestoreSession { session } => Self::RestoreSession {
                session: WireSessionKey::from(session),
            },
            Command::SaveFile {
                file,
                generation,
                text,
                line_ending,
                target,
            } => Self::SaveFile {
                file: WireFileKey::from(file),
                generation: *generation,
                text: text.as_str().to_owned(),
                line_ending: (*line_ending).into(),
                target: WireSaveTarget::from(target),
            },
            Command::RegisterProject {
                root,
                display_name,
                description,
            } => Self::RegisterProject {
                root: WirePath::from_path(root)?,
                display_name: display_name.clone(),
                description: description.clone(),
            },
            Command::UpdateProject { project } => Self::UpdateProject {
                project: WireProjectMetadata::from(project),
            },
            Command::RenameProject {
                backend,
                project,
                expected_generation,
                expected_revision,
                name,
            } => Self::RenameProject {
                backend: WireBackendId {
                    value: backend.as_str().into(),
                },
                project: WirePath::new(project.as_str()).expect("project ids are non-empty UTF-8"),
                expected_generation: expected_generation.clone(),
                expected_revision: *expected_revision,
                name: name.clone(),
            },
            Command::SetProjectAgent { project, agent } => Self::SetProjectAgent {
                project: WirePath::new(project.as_str()).expect("project ids are non-empty UTF-8"),
                agent: agent.clone(),
            },
            Command::RemoveProject { project } => Self::RemoveProject {
                project: WirePath::new(project.as_str()).expect("project ids are non-empty UTF-8"),
            },
            Command::RegisterWorkspace { definition } => Self::RegisterWorkspace {
                definition: WireWorkspaceDefinition::from(definition),
            },
            Command::UpdateWorkspace { definition } => Self::UpdateWorkspace {
                definition: WireWorkspaceDefinition::from(definition),
            },
            Command::RenameWorkspace {
                workspace,
                expected_revision,
                name,
            } => Self::RenameWorkspace {
                workspace: WireWorkspaceKey::from(workspace),
                expected_revision: *expected_revision,
                name: name.clone(),
            },
            Command::RemoveWorkspace { workspace } => Self::RemoveWorkspace {
                workspace: WireWorkspaceKey::from(workspace),
            },
            Command::FlushPersistence => Self::FlushPersistence,
            Command::ClaimQueueRecovery { key } => Self::ClaimQueueRecovery {
                key: WireQueueRecoveryKey::try_from(key)?,
            },
            Command::AcknowledgeQueueRecovery { key, claim } => Self::AcknowledgeQueueRecovery {
                key: WireQueueRecoveryKey::try_from(key)?,
                claim: WireRequestId::from(claim),
            },
            Command::OpenSessionAt {
                session,
                source,
                workspace_root,
            } => Self::OpenSessionAt {
                session: WireSessionKey::from(session),
                source: source.try_into()?,
                workspace_root: WirePath::from_path(workspace_root)?,
            },
            Command::OpenSessionInitialized {
                session,
                source,
                workspace_root,
                initial,
            } => Self::OpenSessionInitialized {
                session: WireSessionKey::from(session),
                source: source.try_into()?,
                workspace_root: WirePath::from_path(workspace_root)?,
                initial: initial.into(),
            },
            Command::CreateSessionInitialized { workspace, initial } => {
                Self::CreateSessionInitialized {
                    workspace: WireWorkspaceKey::from(workspace),
                    initial: initial.into(),
                }
            }
            Command::CreateSessionWithProjectAgent { workspace, agent } => {
                Self::CreateSessionWithProjectAgent {
                    workspace: WireWorkspaceKey::from(workspace),
                    agent: agent.clone(),
                }
            }
            Command::EnsureSessionRuntime { session } => Self::EnsureSessionRuntime {
                session: WireSessionKey::from(session),
            },
            Command::DiscoverSessionCommands { session } => Self::DiscoverSessionCommands {
                session: WireSessionKey::from(session),
            },
            Command::Prompt {
                session,
                text,
                mode,
            } => Self::Prompt {
                session: WireSessionKey::from(session),
                text: text.clone(),
                mode: (*mode).into(),
            },
            Command::PromptWithImages {
                session,
                text,
                images,
                mode,
                client_message_id,
            } => Self::PromptWithImages {
                session: WireSessionKey::from(session),
                text: text.clone(),
                images: images.iter().map(Into::into).collect(),
                mode: (*mode).into(),
                client_message_id: client_message_id.clone(),
            },
            Command::Settings { session, intent } => Self::Settings {
                session: WireSessionKey::from(session),
                intent: intent.try_into()?,
            },
            Command::CompactSession {
                lease,
                custom_instructions,
            } => Self::CompactSession {
                lease: WireRuntimeLease::from(lease),
                custom_instructions: custom_instructions.clone(),
            },
            Command::DecidePermission {
                lease,
                request,
                decision,
            } => Self::DecidePermission {
                lease: WireRuntimeLease::from(lease),
                request: request.clone(),
                decision: decision.into(),
            },
            Command::ClearQueue { lease } => Self::ClearQueue {
                lease: WireRuntimeLease::from(lease),
            },
            Command::ChangeQueueItem {
                lease,
                item,
                action,
            } => Self::ChangeQueueItem {
                lease: WireRuntimeLease::from(lease),
                item: WireQueueItemId::try_from(item)?,
                action: action.clone().into(),
            },
            Command::StopWork { lease } => Self::StopWork {
                lease: WireRuntimeLease::from(lease),
            },
            Command::InspectSubagentObservation { lease, request } => {
                Self::InspectSubagentObservation {
                    lease: WireRuntimeLease::from(lease),
                    request: request.into(),
                }
            }
            Command::RefreshSubagentObservation { lease } => Self::RefreshSubagentObservation {
                lease: WireRuntimeLease::from(lease),
            },
            Command::SteerSubagentObservation { lease, request } => {
                Self::SteerSubagentObservation {
                    lease: WireRuntimeLease::from(lease),
                    request: request.into(),
                }
            }
            Command::CancelSubagentInspection { lease, request_id } => {
                Self::CancelSubagentInspection {
                    lease: WireRuntimeLease::from(lease),
                    request_id: request_id.clone(),
                }
            }
            Command::ReleaseSession { lease } => Self::ReleaseSession {
                lease: WireRuntimeLease::from(lease),
            },
            Command::PrepareSessionClose { session } => Self::PrepareSessionClose {
                session: WireSessionKey::from(session),
            },
            Command::PrepareSessionCloseAt {
                session,
                incarnation,
                lease,
            } => Self::PrepareSessionCloseAt {
                session: WireSessionKey::from(session),
                incarnation: *incarnation,
                lease: lease.as_ref().map(WireRuntimeLease::from),
            },
            Command::PrepareSessionCloseAtBy {
                session,
                incarnation,
                lease,
                admission_deadline,
            } => Self::PrepareSessionCloseAtBy {
                session: WireSessionKey::from(session),
                incarnation: *incarnation,
                lease: lease.as_ref().map(WireRuntimeLease::from),
                deadline_after_ms: deadline_after_ms(*admission_deadline),
            },
            Command::CancelSessionClose { token } => Self::CancelSessionClose {
                token: WirePreparationToken::from(token),
            },
            Command::CommitSessionClose { token } => Self::CommitSessionClose {
                token: WirePreparationToken::from(token),
            },
            Command::RespondToExtension {
                lease,
                request,
                version,
                answer,
            } => Self::RespondToExtension {
                lease: WireRuntimeLease::from(lease),
                request: request.clone(),
                version: version.get(),
                answer: answer.into(),
            },
            Command::PrepareWorkspaceRelease { workspace } => Self::PrepareWorkspaceRelease {
                workspace: WireWorkspaceKey::from(workspace),
            },
            Command::PrepareWorkspaceReleaseBy {
                workspace,
                admission_deadline,
            } => Self::PrepareWorkspaceReleaseBy {
                workspace: WireWorkspaceKey::from(workspace),
                deadline_after_ms: deadline_after_ms(*admission_deadline),
            },
            Command::ApproveWorkspaceRelease { token, leases } => Self::ApproveWorkspaceRelease {
                token: WirePreparationToken::from(token),
                leases: leases.iter().map(WireRuntimeLease::from).collect(),
            },
            Command::CancelWorkspaceRelease { token } => Self::CancelWorkspaceRelease {
                token: WirePreparationToken::from(token),
            },
            Command::CommitWorkspaceRelease { token } => Self::CommitWorkspaceRelease {
                token: WirePreparationToken::from(token),
            },
        })
    }
}

fn deadline(deadline_after_ms: u64) -> Result<Instant, WireBackendError> {
    if !(1..=60_000).contains(&deadline_after_ms) {
        return Err(WireBackendError::invalid(
            "deadline_after_ms is outside 1..=60000",
        ));
    }
    Ok(Instant::now() + Duration::from_millis(deadline_after_ms))
}

fn deadline_after_ms(deadline: Instant) -> u64 {
    let remaining = deadline.saturating_duration_since(Instant::now());
    u64::try_from(remaining.as_millis())
        .unwrap_or(60_000)
        .clamp(1, 60_000)
}

/// Command receipts that are meaningful to a client. `Delivered` answers a
/// command that is still running, so it is not a receipt here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireCommandResult {
    Applied {
        revision: u64,
    },
    ProjectRenamed {
        backend: WireBackendId,
        project: WirePath,
        generation: String,
        revision: u64,
        name: String,
    },
    WorkspaceRenamed {
        workspace: WireWorkspaceKey,
        name: String,
        naming: WireWorkspaceNaming,
        revision: u64,
    },
    SessionOpened {
        session: WireSessionKey,
    },
    SessionCreated {
        session: WireSessionKey,
    },
    FileSaved {
        file: WireFileKey,
        generation: u64,
        fingerprint: WireFileFingerprint,
    },
    ProjectRegistered {
        project: WireProjectMetadata,
    },
    WorkspaceRegistered {
        workspace: WireWorkspaceKey,
    },
    PersistenceFlushed {
        revision: u64,
    },
    StopAfterQueueReconciliation {
        request: WireRequestId,
        operation: WireRequestId,
        lease: WireRuntimeLease,
        observed: WireQueueRecoveryKey,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        abort: Option<Result<(), WireBackendError>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<WireBackendError>,
    },
    QueueRecoveryClaimed {
        request: WireRequestId,
        key: WireQueueRecoveryKey,
        claim: WireRequestId,
        payloads: Vec<WireQueuePayload>,
    },
    QueueRecoveryAcknowledged {
        request: WireRequestId,
        key: WireQueueRecoveryKey,
        claim: WireRequestId,
    },
    RuntimeAttached {
        lease: WireRuntimeLease,
    },
    SessionCommandsDiscovered {
        lease: WireRuntimeLease,
        commands: Vec<WireSessionCommand>,
    },
    Delivered(WireDeliveryReceipt),
    QueueControlled {
        receipt: WireQueueControlReceipt,
    },
    QueueItemChanged(WireQueueItemReceipt),
    ObservationInspectionDispatched {
        lease: WireRuntimeLease,
        request: WireObservationInspectRequest,
    },
    ChildSteeringDispatched {
        lease: WireRuntimeLease,
        request: WireObservationSteerRequest,
    },
    Released {
        lease: WireRuntimeLease,
    },
    Prepared(WireReleasePreparation),
    SessionClosePrepared {
        token: WirePreparationToken,
        session: WireSessionKey,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lease: Option<WireRuntimeLease>,
    },
}

impl WireCommandResult {
    pub fn to_api(&self) -> Result<CommandResult, WireBackendError> {
        Ok(match self {
            Self::Applied { revision } => CommandResult::Applied {
                revision: *revision,
            },
            Self::ProjectRenamed {
                backend,
                project,
                generation,
                revision,
                name,
            } => {
                if generation.is_empty()
                    || *revision == 0
                    || name.is_empty()
                    || name.trim() != name
                    || name.len() > 256
                    || name.chars().any(char::is_control)
                {
                    return Err(WireBackendError::invalid("invalid project rename receipt"));
                }
                CommandResult::ProjectRenamed {
                    backend: backend.to_api()?,
                    project: super::project_id(project)?,
                    generation: generation.clone(),
                    revision: *revision,
                    name: name.clone(),
                }
            }
            Self::WorkspaceRenamed {
                workspace,
                name,
                naming,
                revision,
            } => {
                if naming.provenance != WireWorkspaceNameProvenance::User
                    || !naming.auto_name_settled
                    || naming.revision == 0
                    || naming.revision > *revision
                    || name.is_empty()
                    || name.trim() != name
                    || name.len() > 256
                    || name.chars().any(char::is_control)
                {
                    return Err(WireBackendError::invalid(
                        "invalid workspace rename receipt",
                    ));
                }
                CommandResult::WorkspaceRenamed {
                    workspace: workspace.to_api()?,
                    name: name.clone(),
                    naming: naming.to_api()?,
                    revision: *revision,
                }
            }
            Self::SessionOpened { session } => CommandResult::SessionOpened(session.to_api()?),
            Self::SessionCreated { session } => CommandResult::SessionCreated(session.to_api()?),
            Self::FileSaved {
                file,
                generation,
                fingerprint,
            } => CommandResult::FileSaved {
                file: file.to_api()?,
                generation: *generation,
                fingerprint: fingerprint.into(),
            },
            Self::ProjectRegistered { project } => {
                CommandResult::ProjectRegistered(project.to_api()?)
            }
            Self::WorkspaceRegistered { workspace } => {
                CommandResult::WorkspaceRegistered(workspace.to_api()?)
            }
            Self::PersistenceFlushed { revision } => CommandResult::PersistenceFlushed {
                revision: *revision,
            },
            Self::StopAfterQueueReconciliation {
                request,
                operation,
                lease,
                observed,
                abort,
                error,
            } => CommandResult::StopAfterQueueReconciliation {
                request: request.to_api()?,
                operation: operation.to_api()?,
                lease: lease.to_api()?,
                observed: observed.clone().try_into()?,
                abort: abort
                    .clone()
                    .map(|result| result.map_err(|error| error.to_api())),
                error: error.as_ref().map(|error| error.to_api()),
            },
            Self::QueueRecoveryClaimed {
                request,
                key,
                claim,
                payloads,
            } => CommandResult::QueueRecoveryClaimed {
                request: request.to_api()?,
                key: key.clone().try_into()?,
                claim: claim.to_api()?,
                payloads: payloads.iter().cloned().map(Into::into).collect(),
            },
            Self::QueueRecoveryAcknowledged {
                request,
                key,
                claim,
            } => CommandResult::QueueRecoveryAcknowledged {
                request: request.to_api()?,
                key: key.clone().try_into()?,
                claim: claim.to_api()?,
            },
            Self::RuntimeAttached { lease } => CommandResult::RuntimeAttached {
                lease: lease.to_api()?,
            },
            Self::SessionCommandsDiscovered { lease, commands } => {
                CommandResult::SessionCommandsDiscovered {
                    lease: lease.to_api()?,
                    commands: commands.iter().map(WireSessionCommand::to_api).collect(),
                }
            }
            Self::Delivered(receipt) => CommandResult::Delivered(receipt.clone().try_into()?),
            Self::QueueControlled { receipt } => {
                CommandResult::QueueControlled(receipt.clone().try_into()?)
            }
            Self::QueueItemChanged(receipt) => {
                CommandResult::QueueItemChanged(receipt.clone().try_into()?)
            }
            Self::ObservationInspectionDispatched { lease, request } => {
                CommandResult::ObservationInspectionDispatched {
                    lease: lease.to_api()?,
                    request: request.clone().into(),
                }
            }
            Self::ChildSteeringDispatched { lease, request } => {
                CommandResult::ChildSteeringDispatched {
                    lease: lease.to_api()?,
                    request: request.clone().into(),
                }
            }
            Self::Released { lease } => CommandResult::Released {
                lease: lease.to_api()?,
            },
            Self::Prepared(preparation) => {
                CommandResult::Prepared(ReleasePreparation::try_from(preparation.clone())?)
            }
            Self::SessionClosePrepared {
                token,
                session,
                lease,
            } => CommandResult::SessionClosePrepared {
                token: token.to_api()?,
                session: session.to_api()?,
                lease: lease.as_ref().map(|lease| lease.to_api()).transpose()?,
            },
        })
    }
}

impl TryFrom<&CommandResult> for WireCommandResult {
    type Error = WireBackendError;

    fn try_from(value: &CommandResult) -> Result<Self, Self::Error> {
        Ok(match value {
            CommandResult::Applied { revision } => Self::Applied {
                revision: *revision,
            },
            CommandResult::ProjectRenamed {
                backend,
                project,
                generation,
                revision,
                name,
            } => Self::ProjectRenamed {
                backend: WireBackendId {
                    value: backend.as_str().into(),
                },
                project: WirePath::new(project.as_str()).expect("project ids are non-empty UTF-8"),
                generation: generation.clone(),
                revision: *revision,
                name: name.clone(),
            },
            CommandResult::WorkspaceRenamed {
                workspace,
                name,
                naming,
                revision,
            } => Self::WorkspaceRenamed {
                workspace: WireWorkspaceKey::from(workspace),
                name: name.clone(),
                naming: WireWorkspaceNaming::from(naming),
                revision: *revision,
            },
            CommandResult::SessionOpened(session) => Self::SessionOpened {
                session: WireSessionKey::from(session),
            },
            CommandResult::SessionCreated(session) => Self::SessionCreated {
                session: WireSessionKey::from(session),
            },
            CommandResult::FileSaved {
                file,
                generation,
                fingerprint,
            } => Self::FileSaved {
                file: WireFileKey::from(file),
                generation: *generation,
                fingerprint: WireFileFingerprint::from(fingerprint),
            },
            CommandResult::ProjectRegistered(project) => Self::ProjectRegistered {
                project: WireProjectMetadata::from(project),
            },
            CommandResult::WorkspaceRegistered(workspace) => Self::WorkspaceRegistered {
                workspace: WireWorkspaceKey::from(workspace),
            },
            CommandResult::PersistenceFlushed { revision } => Self::PersistenceFlushed {
                revision: *revision,
            },
            CommandResult::StopAfterQueueReconciliation {
                request,
                operation,
                lease,
                observed,
                abort,
                error,
            } => Self::StopAfterQueueReconciliation {
                request: WireRequestId::from(request),
                operation: WireRequestId::from(operation),
                lease: WireRuntimeLease::from(lease),
                observed: WireQueueRecoveryKey::try_from(observed)?,
                abort: abort
                    .as_ref()
                    .map(|result| result.as_ref().map(|_| ()).map_err(WireBackendError::from)),
                error: error.as_ref().map(WireBackendError::from),
            },
            CommandResult::QueueRecoveryClaimed {
                request,
                key,
                claim,
                payloads,
            } => Self::QueueRecoveryClaimed {
                request: WireRequestId::from(request),
                key: WireQueueRecoveryKey::try_from(key)?,
                claim: WireRequestId::from(claim),
                payloads: payloads.iter().map(Into::into).collect(),
            },
            CommandResult::QueueRecoveryAcknowledged {
                request,
                key,
                claim,
            } => Self::QueueRecoveryAcknowledged {
                request: WireRequestId::from(request),
                key: WireQueueRecoveryKey::try_from(key)?,
                claim: WireRequestId::from(claim),
            },
            CommandResult::RuntimeAttached { lease } => Self::RuntimeAttached {
                lease: WireRuntimeLease::from(lease),
            },
            CommandResult::SessionCommandsDiscovered { lease, commands } => {
                Self::SessionCommandsDiscovered {
                    lease: WireRuntimeLease::from(lease),
                    commands: commands.iter().map(WireSessionCommand::from).collect(),
                }
            }
            CommandResult::Delivered(receipt) => Self::Delivered(receipt.into()),
            CommandResult::QueueControlled(receipt) => Self::QueueControlled {
                receipt: receipt.try_into()?,
            },
            CommandResult::QueueItemChanged(receipt) => Self::QueueItemChanged(receipt.try_into()?),
            CommandResult::ObservationInspectionDispatched { lease, request } => {
                Self::ObservationInspectionDispatched {
                    lease: WireRuntimeLease::from(lease),
                    request: request.into(),
                }
            }
            CommandResult::ChildSteeringDispatched { lease, request } => {
                Self::ChildSteeringDispatched {
                    lease: WireRuntimeLease::from(lease),
                    request: request.into(),
                }
            }
            CommandResult::Released { lease } => Self::Released {
                lease: WireRuntimeLease::from(lease),
            },
            CommandResult::Prepared(preparation) => {
                Self::Prepared(WireReleasePreparation::try_from(preparation)?)
            }
            CommandResult::SessionClosePrepared {
                token,
                session,
                lease,
            } => Self::SessionClosePrepared {
                token: WirePreparationToken::from(token),
                session: WireSessionKey::from(session),
                lease: lease.as_ref().map(WireRuntimeLease::from),
            },
        })
    }
}
