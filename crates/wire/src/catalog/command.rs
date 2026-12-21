//! Wire command variants, results, and API conversions.

use std::sync::Arc;

use octarium_api as api;
use octarium_domain::workspace::ProjectId;

use super::{WireProjectMetadata, WireSessionCommand, WireWorkspaceDefinition};
use crate::{
    error::WireBackendError,
    files::{WireFileFingerprint, WireLineEnding, WireSaveTarget},
    ids::{
        WireBackendId, WireFileKey, WirePath, WirePreparationToken, WireRequestId, WireServiceId,
        WireSessionKey, WireWorkspaceKey,
    },
    lifecycle::WireRuntimeLease,
    session::{
        WireDeliveryReceipt, WireExtensionAnswer, WireMessageKey, WirePermissionDecision,
        WirePromptMode, WireQueueItemAction, WireQueueItemId, WireQueueRecoveryKey,
        WireReleasePreparation,
    },
    workspace::naming::WireWorkspaceNaming,
};

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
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
        source: crate::session::WireSessionOpenSource,
        workspace_root: WirePath,
    },
    OpenSessionInitialized {
        session: WireSessionKey,
        source: crate::session::WireSessionOpenSource,
        workspace_root: WirePath,
        initial: crate::session::WireSessionInitialState,
    },
    CreateSessionInitialized {
        workspace: WireWorkspaceKey,
        initial: crate::session::WireSessionInitialState,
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
        images: Vec<crate::conversation::WirePromptImage>,
        mode: WirePromptMode,
    },
    Settings {
        session: WireSessionKey,
        intent: crate::session::WireSettingsIntent,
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
        request: crate::conversation::subagents::WireObservationInspectRequest,
    },
    RefreshSubagentObservation {
        lease: WireRuntimeLease,
    },
    SteerSubagentObservation {
        lease: WireRuntimeLease,
        request: crate::conversation::subagents::WireObservationSteerRequest,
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

impl TryFrom<WireCommand> for api::Command {
    type Error = WireBackendError;

    fn try_from(value: WireCommand) -> Result<Self, Self::Error> {
        Ok(match value {
            WireCommand::OpenSession { session } => api::Command::OpenSession {
                session: session.to_api()?,
            },
            WireCommand::CreateSession { workspace } => api::Command::CreateSession {
                workspace: workspace.to_api()?,
            },
            WireCommand::RenameSession {
                session,
                name,
                expected_service,
                expected_opening_incarnation,
            } => api::Command::RenameSession {
                session: session.to_api()?,
                name,
                expected_service: expected_service.to_api()?,
                expected_opening_incarnation,
            },
            WireCommand::SetSessionTitle { session, name } => api::Command::SetSessionTitle {
                session: session.to_api()?,
                name,
            },
            WireCommand::MarkRead { service, through } => api::Command::MarkRead {
                service: service.to_api()?,
                through: through.to_api()?,
            },
            WireCommand::ArchiveSession {
                session,
                archived_at,
            } => api::Command::ArchiveSession {
                session: session.to_api()?,
                archived_at,
            },
            WireCommand::RestoreSession { session } => api::Command::RestoreSession {
                session: session.to_api()?,
            },
            WireCommand::SaveFile {
                file,
                generation,
                text,
                line_ending,
                target,
            } => api::Command::SaveFile {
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
            } => api::Command::RegisterProject {
                root: root.to_path_buf(),
                display_name,
                description,
            },
            WireCommand::UpdateProject { project } => {
                if ProjectId::from_persisted_path(project.id.as_path()).is_err() {
                    return Err(WireBackendError::invalid("project root is not canonical"));
                }
                api::Command::UpdateProject {
                    project: project.to_api()?,
                }
            }
            WireCommand::RenameProject {
                backend,
                project,
                expected_generation,
                expected_revision,
                name,
            } => api::Command::RenameProject {
                backend: backend.to_api()?,
                project: super::project_id(&project)?,
                expected_generation,
                expected_revision,
                name,
            },
            WireCommand::SetProjectAgent { project, agent } => api::Command::SetProjectAgent {
                project: super::project_id(&project)?,
                agent,
            },
            WireCommand::RemoveProject { project } => api::Command::RemoveProject {
                project: super::project_id(&project)?,
            },
            WireCommand::RegisterWorkspace { definition } => api::Command::RegisterWorkspace {
                definition: definition.to_api()?,
            },
            WireCommand::UpdateWorkspace { definition } => api::Command::UpdateWorkspace {
                definition: definition.to_api()?,
            },
            WireCommand::RenameWorkspace {
                workspace,
                expected_revision,
                name,
            } => api::Command::RenameWorkspace {
                workspace: workspace.to_api()?,
                expected_revision,
                name,
            },
            WireCommand::RemoveWorkspace { workspace } => api::Command::RemoveWorkspace {
                workspace: workspace.to_api()?,
            },
            WireCommand::FlushPersistence => api::Command::FlushPersistence,
            WireCommand::ClaimQueueRecovery { key } => api::Command::ClaimQueueRecovery {
                key: key.try_into()?,
            },
            WireCommand::AcknowledgeQueueRecovery { key, claim } => {
                api::Command::AcknowledgeQueueRecovery {
                    key: key.try_into()?,
                    claim: claim.to_api()?,
                }
            }
            WireCommand::OpenSessionAt {
                session,
                source,
                workspace_root,
            } => api::Command::OpenSessionAt {
                session: session.to_api()?,
                source: source.try_into()?,
                workspace_root: workspace_root.as_path().to_path_buf(),
            },
            WireCommand::OpenSessionInitialized {
                session,
                source,
                workspace_root,
                initial,
            } => api::Command::OpenSessionInitialized {
                session: session.to_api()?,
                source: source.try_into()?,
                workspace_root: workspace_root.as_path().to_path_buf(),
                initial: initial.into(),
            },
            WireCommand::CreateSessionInitialized { workspace, initial } => {
                api::Command::CreateSessionInitialized {
                    workspace: workspace.to_api()?,
                    initial: initial.into(),
                }
            }
            WireCommand::CreateSessionWithProjectAgent { workspace, agent } => {
                api::Command::CreateSessionWithProjectAgent {
                    workspace: workspace.to_api()?,
                    agent,
                }
            }
            WireCommand::EnsureSessionRuntime { session } => api::Command::EnsureSessionRuntime {
                session: session.to_api()?,
            },
            WireCommand::DiscoverSessionCommands { session } => {
                api::Command::DiscoverSessionCommands {
                    session: session.to_api()?,
                }
            }
            WireCommand::Prompt {
                session,
                text,
                mode,
            } => api::Command::Prompt {
                session: session.to_api()?,
                text,
                mode: mode.into(),
            },
            WireCommand::PromptWithImages {
                session,
                text,
                images,
                mode,
            } => api::Command::PromptWithImages {
                session: session.to_api()?,
                text,
                images: images.into_iter().map(Into::into).collect(),
                mode: mode.into(),
            },
            WireCommand::Settings { session, intent } => api::Command::Settings {
                session: session.to_api()?,
                intent: intent.try_into()?,
            },
            WireCommand::CompactSession {
                lease,
                custom_instructions,
            } => api::Command::CompactSession {
                lease: lease.to_api()?,
                custom_instructions,
            },
            WireCommand::DecidePermission {
                lease,
                request,
                decision,
            } => api::Command::DecidePermission {
                lease: lease.to_api()?,
                request,
                decision: decision.into(),
            },
            WireCommand::ClearQueue { lease } => api::Command::ClearQueue {
                lease: lease.to_api()?,
            },
            WireCommand::ChangeQueueItem {
                lease,
                item,
                action,
            } => api::Command::ChangeQueueItem {
                lease: lease.to_api()?,
                item: item.try_into()?,
                action: action.into(),
            },
            WireCommand::StopWork { lease } => api::Command::StopWork {
                lease: lease.to_api()?,
            },
            WireCommand::InspectSubagentObservation { lease, request } => {
                api::Command::InspectSubagentObservation {
                    lease: lease.to_api()?,
                    request: request.clone().into(),
                }
            }
            WireCommand::RefreshSubagentObservation { lease } => {
                api::Command::RefreshSubagentObservation {
                    lease: lease.to_api()?,
                }
            }
            WireCommand::SteerSubagentObservation { lease, request } => {
                api::Command::SteerSubagentObservation {
                    lease: lease.to_api()?,
                    request: request.clone().into(),
                }
            }
            WireCommand::CancelSubagentInspection { lease, request_id } => {
                api::Command::CancelSubagentInspection {
                    lease: lease.to_api()?,
                    request_id,
                }
            }
            WireCommand::ReleaseSession { lease } => api::Command::ReleaseSession {
                lease: lease.to_api()?,
            },
            WireCommand::PrepareSessionClose { session } => api::Command::PrepareSessionClose {
                session: session.to_api()?,
            },
            WireCommand::PrepareSessionCloseAt {
                session,
                incarnation,
                lease,
            } => api::Command::PrepareSessionCloseAt {
                session: session.to_api()?,
                incarnation,
                lease: lease.map(|lease| lease.to_api()).transpose()?,
            },
            WireCommand::PrepareSessionCloseAtBy {
                session,
                incarnation,
                lease,
                deadline_after_ms,
            } => api::Command::PrepareSessionCloseAtBy {
                session: session.to_api()?,
                incarnation,
                lease: lease.map(|lease| lease.to_api()).transpose()?,
                admission_deadline: deadline(deadline_after_ms)?,
            },
            WireCommand::CancelSessionClose { token } => api::Command::CancelSessionClose {
                token: token.to_api()?,
            },
            WireCommand::CommitSessionClose { token } => api::Command::CommitSessionClose {
                token: token.to_api()?,
            },
            WireCommand::RespondToExtension {
                lease,
                request,
                version,
                answer,
            } => api::Command::RespondToExtension {
                lease: lease.to_api()?,
                request,
                version: api::identity::ExtensionRequestVersion::new(
                    std::num::NonZeroU64::new(version)
                        .ok_or_else(|| WireBackendError::invalid("extension version is zero"))?,
                ),
                answer: answer.into(),
            },
            WireCommand::PrepareWorkspaceRelease { workspace } => {
                api::Command::PrepareWorkspaceRelease {
                    workspace: workspace.to_api()?,
                }
            }
            WireCommand::PrepareWorkspaceReleaseBy {
                workspace,
                deadline_after_ms,
            } => api::Command::PrepareWorkspaceReleaseBy {
                workspace: workspace.to_api()?,
                admission_deadline: deadline(deadline_after_ms)?,
            },
            WireCommand::ApproveWorkspaceRelease { token, leases } => {
                api::Command::ApproveWorkspaceRelease {
                    token: token.to_api()?,
                    leases: leases
                        .iter()
                        .map(|lease| lease.to_api())
                        .collect::<Result<_, _>>()?,
                }
            }
            WireCommand::CancelWorkspaceRelease { token } => api::Command::CancelWorkspaceRelease {
                token: token.to_api()?,
            },
            WireCommand::CommitWorkspaceRelease { token } => api::Command::CommitWorkspaceRelease {
                token: token.to_api()?,
            },
        })
    }
}

impl TryFrom<&api::Command> for WireCommand {
    type Error = WireBackendError;

    fn try_from(value: &api::Command) -> Result<Self, Self::Error> {
        Ok(match value {
            api::Command::OpenSession { session } => Self::OpenSession {
                session: WireSessionKey::from(session),
            },
            api::Command::CreateSession { workspace } => Self::CreateSession {
                workspace: WireWorkspaceKey::from(workspace),
            },
            api::Command::RenameSession {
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
            api::Command::SetSessionTitle { session, name } => Self::SetSessionTitle {
                session: WireSessionKey::from(session),
                name: name.clone(),
            },
            api::Command::MarkRead { service, through } => Self::MarkRead {
                service: WireServiceId::from(service),
                through: WireMessageKey::from(through),
            },
            api::Command::ArchiveSession {
                session,
                archived_at,
            } => Self::ArchiveSession {
                session: WireSessionKey::from(session),
                archived_at: *archived_at,
            },
            api::Command::RestoreSession { session } => Self::RestoreSession {
                session: WireSessionKey::from(session),
            },
            api::Command::SaveFile {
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
            api::Command::RegisterProject {
                root,
                display_name,
                description,
            } => Self::RegisterProject {
                root: WirePath::from_path(root)?,
                display_name: display_name.clone(),
                description: description.clone(),
            },
            api::Command::UpdateProject { project } => Self::UpdateProject {
                project: WireProjectMetadata::from(project),
            },
            api::Command::RenameProject {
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
            api::Command::SetProjectAgent { project, agent } => Self::SetProjectAgent {
                project: WirePath::new(project.as_str()).expect("project ids are non-empty UTF-8"),
                agent: agent.clone(),
            },
            api::Command::RemoveProject { project } => Self::RemoveProject {
                project: WirePath::new(project.as_str()).expect("project ids are non-empty UTF-8"),
            },
            api::Command::RegisterWorkspace { definition } => Self::RegisterWorkspace {
                definition: WireWorkspaceDefinition::from(definition),
            },
            api::Command::UpdateWorkspace { definition } => Self::UpdateWorkspace {
                definition: WireWorkspaceDefinition::from(definition),
            },
            api::Command::RenameWorkspace {
                workspace,
                expected_revision,
                name,
            } => Self::RenameWorkspace {
                workspace: WireWorkspaceKey::from(workspace),
                expected_revision: *expected_revision,
                name: name.clone(),
            },
            api::Command::RemoveWorkspace { workspace } => Self::RemoveWorkspace {
                workspace: WireWorkspaceKey::from(workspace),
            },
            api::Command::FlushPersistence => Self::FlushPersistence,
            api::Command::ClaimQueueRecovery { key } => Self::ClaimQueueRecovery {
                key: WireQueueRecoveryKey::try_from(key)?,
            },
            api::Command::AcknowledgeQueueRecovery { key, claim } => {
                Self::AcknowledgeQueueRecovery {
                    key: WireQueueRecoveryKey::try_from(key)?,
                    claim: WireRequestId::from(claim),
                }
            }
            api::Command::OpenSessionAt {
                session,
                source,
                workspace_root,
            } => Self::OpenSessionAt {
                session: WireSessionKey::from(session),
                source: source.try_into()?,
                workspace_root: WirePath::from_path(workspace_root)?,
            },
            api::Command::OpenSessionInitialized {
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
            api::Command::CreateSessionInitialized { workspace, initial } => {
                Self::CreateSessionInitialized {
                    workspace: WireWorkspaceKey::from(workspace),
                    initial: initial.into(),
                }
            }
            api::Command::CreateSessionWithProjectAgent { workspace, agent } => {
                Self::CreateSessionWithProjectAgent {
                    workspace: WireWorkspaceKey::from(workspace),
                    agent: agent.clone(),
                }
            }
            api::Command::EnsureSessionRuntime { session } => Self::EnsureSessionRuntime {
                session: WireSessionKey::from(session),
            },
            api::Command::DiscoverSessionCommands { session } => Self::DiscoverSessionCommands {
                session: WireSessionKey::from(session),
            },
            api::Command::Prompt {
                session,
                text,
                mode,
            } => Self::Prompt {
                session: WireSessionKey::from(session),
                text: text.clone(),
                mode: (*mode).into(),
            },
            api::Command::PromptWithImages {
                session,
                text,
                images,
                mode,
            } => Self::PromptWithImages {
                session: WireSessionKey::from(session),
                text: text.clone(),
                images: images.iter().map(Into::into).collect(),
                mode: (*mode).into(),
            },
            api::Command::Settings { session, intent } => Self::Settings {
                session: WireSessionKey::from(session),
                intent: intent.try_into()?,
            },
            api::Command::CompactSession {
                lease,
                custom_instructions,
            } => Self::CompactSession {
                lease: WireRuntimeLease::from(lease),
                custom_instructions: custom_instructions.clone(),
            },
            api::Command::DecidePermission {
                lease,
                request,
                decision,
            } => Self::DecidePermission {
                lease: WireRuntimeLease::from(lease),
                request: request.clone(),
                decision: decision.into(),
            },
            api::Command::ClearQueue { lease } => Self::ClearQueue {
                lease: WireRuntimeLease::from(lease),
            },
            api::Command::ChangeQueueItem {
                lease,
                item,
                action,
            } => Self::ChangeQueueItem {
                lease: WireRuntimeLease::from(lease),
                item: WireQueueItemId::try_from(item)?,
                action: action.clone().into(),
            },
            api::Command::StopWork { lease } => Self::StopWork {
                lease: WireRuntimeLease::from(lease),
            },
            api::Command::InspectSubagentObservation { lease, request } => {
                Self::InspectSubagentObservation {
                    lease: WireRuntimeLease::from(lease),
                    request: request.into(),
                }
            }
            api::Command::RefreshSubagentObservation { lease } => {
                Self::RefreshSubagentObservation {
                    lease: WireRuntimeLease::from(lease),
                }
            }
            api::Command::SteerSubagentObservation { lease, request } => {
                Self::SteerSubagentObservation {
                    lease: WireRuntimeLease::from(lease),
                    request: request.into(),
                }
            }
            api::Command::CancelSubagentInspection { lease, request_id } => {
                Self::CancelSubagentInspection {
                    lease: WireRuntimeLease::from(lease),
                    request_id: request_id.clone(),
                }
            }
            api::Command::ReleaseSession { lease } => Self::ReleaseSession {
                lease: WireRuntimeLease::from(lease),
            },
            api::Command::PrepareSessionClose { session } => Self::PrepareSessionClose {
                session: WireSessionKey::from(session),
            },
            api::Command::PrepareSessionCloseAt {
                session,
                incarnation,
                lease,
            } => Self::PrepareSessionCloseAt {
                session: WireSessionKey::from(session),
                incarnation: *incarnation,
                lease: lease.as_ref().map(WireRuntimeLease::from),
            },
            api::Command::PrepareSessionCloseAtBy {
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
            api::Command::CancelSessionClose { token } => Self::CancelSessionClose {
                token: WirePreparationToken::from(token),
            },
            api::Command::CommitSessionClose { token } => Self::CommitSessionClose {
                token: WirePreparationToken::from(token),
            },
            api::Command::RespondToExtension {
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
            api::Command::PrepareWorkspaceRelease { workspace } => Self::PrepareWorkspaceRelease {
                workspace: WireWorkspaceKey::from(workspace),
            },
            api::Command::PrepareWorkspaceReleaseBy {
                workspace,
                admission_deadline,
            } => Self::PrepareWorkspaceReleaseBy {
                workspace: WireWorkspaceKey::from(workspace),
                deadline_after_ms: deadline_after_ms(*admission_deadline),
            },
            api::Command::ApproveWorkspaceRelease { token, leases } => {
                Self::ApproveWorkspaceRelease {
                    token: WirePreparationToken::from(token),
                    leases: leases.iter().map(WireRuntimeLease::from).collect(),
                }
            }
            api::Command::CancelWorkspaceRelease { token } => Self::CancelWorkspaceRelease {
                token: WirePreparationToken::from(token),
            },
            api::Command::CommitWorkspaceRelease { token } => Self::CommitWorkspaceRelease {
                token: WirePreparationToken::from(token),
            },
        })
    }
}

fn deadline(deadline_after_ms: u64) -> Result<std::time::Instant, WireBackendError> {
    if !(1..=60_000).contains(&deadline_after_ms) {
        return Err(WireBackendError::invalid(
            "deadline_after_ms is outside 1..=60000",
        ));
    }
    Ok(std::time::Instant::now() + std::time::Duration::from_millis(deadline_after_ms))
}

fn deadline_after_ms(deadline: std::time::Instant) -> u64 {
    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
    u64::try_from(remaining.as_millis())
        .unwrap_or(60_000)
        .clamp(1, 60_000)
}

/// Command receipts that are meaningful to a client. `Delivered` answers a
/// command that is still running, so it is not a receipt here.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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
        payloads: Vec<crate::session::WireQueuePayload>,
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
        receipt: crate::session::WireQueueControlReceipt,
    },
    QueueItemChanged(crate::session::WireQueueItemReceipt),
    ObservationInspectionDispatched {
        lease: WireRuntimeLease,
        request: crate::conversation::subagents::WireObservationInspectRequest,
    },
    ChildSteeringDispatched {
        lease: WireRuntimeLease,
        request: crate::conversation::subagents::WireObservationSteerRequest,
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
    pub fn to_api(&self) -> Result<api::CommandResult, WireBackendError> {
        Ok(match self {
            Self::Applied { revision } => api::CommandResult::Applied {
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
                api::CommandResult::ProjectRenamed {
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
                if naming.provenance != crate::workspace::naming::WireWorkspaceNameProvenance::User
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
                api::CommandResult::WorkspaceRenamed {
                    workspace: workspace.to_api()?,
                    name: name.clone(),
                    naming: naming.to_api()?,
                    revision: *revision,
                }
            }
            Self::SessionOpened { session } => api::CommandResult::SessionOpened(session.to_api()?),
            Self::SessionCreated { session } => {
                api::CommandResult::SessionCreated(session.to_api()?)
            }
            Self::FileSaved {
                file,
                generation,
                fingerprint,
            } => api::CommandResult::FileSaved {
                file: file.to_api()?,
                generation: *generation,
                fingerprint: fingerprint.into(),
            },
            Self::ProjectRegistered { project } => {
                api::CommandResult::ProjectRegistered(project.to_api()?)
            }
            Self::WorkspaceRegistered { workspace } => {
                api::CommandResult::WorkspaceRegistered(workspace.to_api()?)
            }
            Self::PersistenceFlushed { revision } => api::CommandResult::PersistenceFlushed {
                revision: *revision,
            },
            Self::StopAfterQueueReconciliation {
                request,
                operation,
                lease,
                observed,
                abort,
                error,
            } => api::CommandResult::StopAfterQueueReconciliation {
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
            } => api::CommandResult::QueueRecoveryClaimed {
                request: request.to_api()?,
                key: key.clone().try_into()?,
                claim: claim.to_api()?,
                payloads: payloads.iter().cloned().map(Into::into).collect(),
            },
            Self::QueueRecoveryAcknowledged {
                request,
                key,
                claim,
            } => api::CommandResult::QueueRecoveryAcknowledged {
                request: request.to_api()?,
                key: key.clone().try_into()?,
                claim: claim.to_api()?,
            },
            Self::RuntimeAttached { lease } => api::CommandResult::RuntimeAttached {
                lease: lease.to_api()?,
            },
            Self::SessionCommandsDiscovered { lease, commands } => {
                api::CommandResult::SessionCommandsDiscovered {
                    lease: lease.to_api()?,
                    commands: commands.iter().map(WireSessionCommand::to_api).collect(),
                }
            }
            Self::Delivered(receipt) => api::CommandResult::Delivered(receipt.clone().try_into()?),
            Self::QueueControlled { receipt } => {
                api::CommandResult::QueueControlled(receipt.clone().try_into()?)
            }
            Self::QueueItemChanged(receipt) => {
                api::CommandResult::QueueItemChanged(receipt.clone().try_into()?)
            }
            Self::ObservationInspectionDispatched { lease, request } => {
                api::CommandResult::ObservationInspectionDispatched {
                    lease: lease.to_api()?,
                    request: request.clone().into(),
                }
            }
            Self::ChildSteeringDispatched { lease, request } => {
                api::CommandResult::ChildSteeringDispatched {
                    lease: lease.to_api()?,
                    request: request.clone().into(),
                }
            }
            Self::Released { lease } => api::CommandResult::Released {
                lease: lease.to_api()?,
            },
            Self::Prepared(preparation) => api::CommandResult::Prepared(
                api::commands::ReleasePreparation::try_from(preparation.clone())?,
            ),
            Self::SessionClosePrepared {
                token,
                session,
                lease,
            } => api::CommandResult::SessionClosePrepared {
                token: token.to_api()?,
                session: session.to_api()?,
                lease: lease.as_ref().map(|lease| lease.to_api()).transpose()?,
            },
        })
    }
}

impl TryFrom<&api::CommandResult> for WireCommandResult {
    type Error = WireBackendError;

    fn try_from(value: &api::CommandResult) -> Result<Self, Self::Error> {
        Ok(match value {
            api::CommandResult::Applied { revision } => Self::Applied {
                revision: *revision,
            },
            api::CommandResult::ProjectRenamed {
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
            api::CommandResult::WorkspaceRenamed {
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
            api::CommandResult::SessionOpened(session) => Self::SessionOpened {
                session: WireSessionKey::from(session),
            },
            api::CommandResult::SessionCreated(session) => Self::SessionCreated {
                session: WireSessionKey::from(session),
            },
            api::CommandResult::FileSaved {
                file,
                generation,
                fingerprint,
            } => Self::FileSaved {
                file: WireFileKey::from(file),
                generation: *generation,
                fingerprint: WireFileFingerprint::from(fingerprint),
            },
            api::CommandResult::ProjectRegistered(project) => Self::ProjectRegistered {
                project: WireProjectMetadata::from(project),
            },
            api::CommandResult::WorkspaceRegistered(workspace) => Self::WorkspaceRegistered {
                workspace: WireWorkspaceKey::from(workspace),
            },
            api::CommandResult::PersistenceFlushed { revision } => Self::PersistenceFlushed {
                revision: *revision,
            },
            api::CommandResult::StopAfterQueueReconciliation {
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
            api::CommandResult::QueueRecoveryClaimed {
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
            api::CommandResult::QueueRecoveryAcknowledged {
                request,
                key,
                claim,
            } => Self::QueueRecoveryAcknowledged {
                request: WireRequestId::from(request),
                key: WireQueueRecoveryKey::try_from(key)?,
                claim: WireRequestId::from(claim),
            },
            api::CommandResult::RuntimeAttached { lease } => Self::RuntimeAttached {
                lease: WireRuntimeLease::from(lease),
            },
            api::CommandResult::SessionCommandsDiscovered { lease, commands } => {
                Self::SessionCommandsDiscovered {
                    lease: WireRuntimeLease::from(lease),
                    commands: commands.iter().map(WireSessionCommand::from).collect(),
                }
            }
            api::CommandResult::Delivered(receipt) => Self::Delivered(receipt.into()),
            api::CommandResult::QueueControlled(receipt) => Self::QueueControlled {
                receipt: receipt.try_into()?,
            },
            api::CommandResult::QueueItemChanged(receipt) => {
                Self::QueueItemChanged(receipt.try_into()?)
            }
            api::CommandResult::ObservationInspectionDispatched { lease, request } => {
                Self::ObservationInspectionDispatched {
                    lease: WireRuntimeLease::from(lease),
                    request: request.into(),
                }
            }
            api::CommandResult::ChildSteeringDispatched { lease, request } => {
                Self::ChildSteeringDispatched {
                    lease: WireRuntimeLease::from(lease),
                    request: request.into(),
                }
            }
            api::CommandResult::Released { lease } => Self::Released {
                lease: WireRuntimeLease::from(lease),
            },
            api::CommandResult::Prepared(preparation) => {
                Self::Prepared(WireReleasePreparation::try_from(preparation)?)
            }
            api::CommandResult::SessionClosePrepared {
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
