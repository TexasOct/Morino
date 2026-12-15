//! Centralized session operation admission policy over `ConnectionLifecycle`.
//!
//! Avoids duplicating lifecycle/ownership checks across prompt, settings, queue,
//! permission, history, close and release handlers.

use octarium_agent_protocol::{AgentRuntimeHost as RuntimeAdapter, SettingsDiscovery};
use octarium_api::{BackendError, ErrorCode, identity::SessionKey};

use crate::backend::LocalBackendWorker;
use crate::sessions::service::{CaptureAttemptError, ConnectionLifecycle};

/// Every session- or workspace-scoped operation classified by lifecycle admission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::backend) enum SessionOperationKind {
    EnsureSessionRuntime,
    Prompt,
    Steer,
    FollowUp,
    StopWork,
    ClearQueue,
    ChangeQueueItem,
    Settings,
    Model,
    Thinking,
    SessionOptions,
    PermissionDecision,
    ExtensionResponse,
    History,
    Compact,
    Rename,
    PrepareSessionClose,
    CommitSessionClose,
    PrepareWorkspaceRelease,
    CommitWorkspaceRelease,
    ReleaseSession,
}

impl SessionOperationKind {
    #[cfg(test)]
    pub(in crate::backend) const ALL: [Self; 21] = [
        Self::EnsureSessionRuntime,
        Self::Prompt,
        Self::Steer,
        Self::FollowUp,
        Self::StopWork,
        Self::ClearQueue,
        Self::ChangeQueueItem,
        Self::Settings,
        Self::Model,
        Self::Thinking,
        Self::SessionOptions,
        Self::PermissionDecision,
        Self::ExtensionResponse,
        Self::History,
        Self::Compact,
        Self::Rename,
        Self::PrepareSessionClose,
        Self::CommitSessionClose,
        Self::PrepareWorkspaceRelease,
        Self::CommitWorkspaceRelease,
        Self::ReleaseSession,
    ];

    pub(in crate::backend) fn for_command(command: &octarium_api::Command) -> Option<Self> {
        use octarium_api::{
            Command,
            commands::{PromptMode, SettingsChange, SettingsIntent},
        };
        Some(match command {
            Command::EnsureSessionRuntime { .. } => Self::EnsureSessionRuntime,
            Command::Prompt { mode, .. } | Command::PromptWithImages { mode, .. } => match mode {
                PromptMode::Prompt => Self::Prompt,
                PromptMode::Steer => Self::Steer,
                PromptMode::FollowUp => Self::FollowUp,
            },
            Command::StopWork { .. } => Self::StopWork,
            Command::ClearQueue { .. } => Self::ClearQueue,
            Command::ChangeQueueItem { .. } => Self::ChangeQueueItem,
            Command::Settings { intent, .. } => match intent {
                SettingsIntent::Model(_)
                | SettingsIntent::Fenced {
                    change: SettingsChange::Model(_),
                    ..
                } => Self::Model,
                SettingsIntent::Thinking(_)
                | SettingsIntent::Fenced {
                    change: SettingsChange::Thinking(_),
                    ..
                } => Self::Thinking,
                SettingsIntent::Option(_)
                | SettingsIntent::Fenced {
                    change: SettingsChange::Option(_),
                    ..
                } => Self::SessionOptions,
                SettingsIntent::Refresh
                | SettingsIntent::Retry
                | SettingsIntent::SwitchDraftAgent { .. } => Self::Settings,
            },
            Command::DecidePermission { .. } => Self::PermissionDecision,
            Command::RespondToExtension { .. } => Self::ExtensionResponse,
            Command::CompactSession { .. } => Self::Compact,
            Command::RenameSession { .. } => Self::Rename,
            Command::PrepareSessionClose { .. }
            | Command::PrepareSessionCloseAt { .. }
            | Command::PrepareSessionCloseAtBy { .. } => Self::PrepareSessionClose,
            Command::CommitSessionClose { .. } => Self::CommitSessionClose,
            Command::PrepareWorkspaceRelease { .. } | Command::PrepareWorkspaceReleaseBy { .. } => {
                Self::PrepareWorkspaceRelease
            }
            Command::CommitWorkspaceRelease { .. } => Self::CommitWorkspaceRelease,
            Command::ReleaseSession { .. } => Self::ReleaseSession,
            _ => return None,
        })
    }

    pub(in crate::backend) fn for_query(query: &octarium_api::Query) -> Option<Self> {
        use octarium_api::Query;
        match query {
            Query::SessionHistoryAround { .. }
            | Query::SessionHistoryPage { .. }
            | Query::PreviewSessionHistory { .. } => Some(Self::History),
            _ => None,
        }
    }
}

/// Centralized admission classification for an operation against current session lifecycle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::backend) enum AdmissionPolicyDecision {
    ExecuteNow,
    ExecuteOffline,
    AwaitStartOrRecovery,
    ReconcileDrain { generation: u64 },
    RequireExactGeneration { generation: u64 },
    Reject(BackendError),
}

impl<A: RuntimeAdapter + 'static> LocalBackendWorker<A> {
    pub(in crate::backend) fn classify_operation_admission(
        &self,
        key: &SessionKey,
        op: SessionOperationKind,
    ) -> AdmissionPolicyDecision {
        if let Err(error) = self.validate_session(key) {
            return AdmissionPolicyDecision::Reject(error);
        }
        if matches!(
            op,
            SessionOperationKind::CommitSessionClose | SessionOperationKind::CommitWorkspaceRelease
        ) {
            return AdmissionPolicyDecision::ExecuteNow;
        }
        if !self.state.sessions.contains(&key.session)
            || !self.state.services.runtime.is_open(&key.session)
        {
            return AdmissionPolicyDecision::Reject(BackendError::new(
                ErrorCode::NotOpen,
                "session is not open",
            ));
        }
        let prepared = self.prompt_prepared(key);
        let lifecycle = match self
            .state
            .services
            .runtime
            .connection_lifecycle(&key.session)
        {
            Ok(state) => state,
            Err(CaptureAttemptError::MutexWouldBlock) => {
                return AdmissionPolicyDecision::Reject(BackendError::new(
                    ErrorCode::Busy,
                    "runtime ownership is contended",
                ));
            }
            Err(CaptureAttemptError::Draining { generation, .. }) => {
                return AdmissionPolicyDecision::ReconcileDrain { generation };
            }
            Err(CaptureAttemptError::Refused(error)) => {
                return AdmissionPolicyDecision::Reject(error);
            }
        };

        if prepared
            && !matches!(
                op,
                SessionOperationKind::PrepareSessionClose
                    | SessionOperationKind::PrepareWorkspaceRelease
                    | SessionOperationKind::ReleaseSession
            )
        {
            return AdmissionPolicyDecision::Reject(BackendError::new(
                ErrorCode::Rejected,
                "session close or release is prepared",
            ));
        }

        match op {
            SessionOperationKind::CommitSessionClose
            | SessionOperationKind::CommitWorkspaceRelease => AdmissionPolicyDecision::ExecuteNow,
            SessionOperationKind::PrepareSessionClose
            | SessionOperationKind::PrepareWorkspaceRelease => match lifecycle {
                ConnectionLifecycle::Draining(generation) => {
                    AdmissionPolicyDecision::ReconcileDrain { generation }
                }
                ConnectionLifecycle::Connecting | ConnectionLifecycle::Recovering { .. } => {
                    AdmissionPolicyDecision::Reject(BackendError::new(
                        ErrorCode::Starting,
                        "session start owns preparation admission",
                    ))
                }
                _ => AdmissionPolicyDecision::ExecuteNow,
            },
            SessionOperationKind::Rename | SessionOperationKind::History => {
                AdmissionPolicyDecision::ExecuteOffline
            }
            SessionOperationKind::Settings => {
                let offline_discovery = self
                    .state
                    .services
                    .runtime
                    .session_profile(&key.session)
                    .is_none_or(|p| p.settings_discovery() == SettingsDiscovery::Offline);
                match lifecycle {
                    ConnectionLifecycle::Ready(_) => AdmissionPolicyDecision::ExecuteNow,
                    ConnectionLifecycle::Dormant | ConnectionLifecycle::Disconnected(_)
                        if offline_discovery =>
                    {
                        AdmissionPolicyDecision::ExecuteOffline
                    }
                    ConnectionLifecycle::Connecting | ConnectionLifecycle::Recovering { .. } => {
                        AdmissionPolicyDecision::AwaitStartOrRecovery
                    }
                    ConnectionLifecycle::Draining(generation) => {
                        AdmissionPolicyDecision::ReconcileDrain { generation }
                    }
                    _ => AdmissionPolicyDecision::AwaitStartOrRecovery,
                }
            }
            SessionOperationKind::EnsureSessionRuntime
            | SessionOperationKind::Prompt
            | SessionOperationKind::Steer
            | SessionOperationKind::FollowUp => match lifecycle {
                ConnectionLifecycle::Ready(_) => AdmissionPolicyDecision::ExecuteNow,
                ConnectionLifecycle::Draining(generation) => {
                    AdmissionPolicyDecision::ReconcileDrain { generation }
                }
                ConnectionLifecycle::Connecting
                | ConnectionLifecycle::Recovering { .. }
                | ConnectionLifecycle::Dormant
                | ConnectionLifecycle::Disconnected(_) => {
                    AdmissionPolicyDecision::AwaitStartOrRecovery
                }
                ConnectionLifecycle::Failed(reason) if reason.requires_user_action() => {
                    AdmissionPolicyDecision::Reject(BackendError::new(
                        ErrorCode::Denied,
                        format!("runtime unavailable: {}", reason.as_str()),
                    ))
                }
                ConnectionLifecycle::Failed(_) => AdmissionPolicyDecision::AwaitStartOrRecovery,
            },
            SessionOperationKind::StopWork
            | SessionOperationKind::ClearQueue
            | SessionOperationKind::ChangeQueueItem
            | SessionOperationKind::ReleaseSession => match lifecycle {
                ConnectionLifecycle::Ready(generation) => {
                    AdmissionPolicyDecision::RequireExactGeneration { generation }
                }
                ConnectionLifecycle::Draining(generation) => {
                    AdmissionPolicyDecision::ReconcileDrain { generation }
                }
                ConnectionLifecycle::Connecting | ConnectionLifecycle::Recovering { .. } => {
                    AdmissionPolicyDecision::Reject(BackendError::new(
                        ErrorCode::Starting,
                        "runtime has not attached an active generation",
                    ))
                }
                ConnectionLifecycle::Dormant
                | ConnectionLifecycle::Disconnected(_)
                | ConnectionLifecycle::Failed(_) => AdmissionPolicyDecision::Reject(
                    BackendError::new(ErrorCode::NotRunning, "no runtime generation is attached"),
                ),
            },
            SessionOperationKind::PermissionDecision
            | SessionOperationKind::ExtensionResponse
            | SessionOperationKind::Compact
            | SessionOperationKind::Model
            | SessionOperationKind::Thinking
            | SessionOperationKind::SessionOptions => {
                let offline_selector = matches!(
                    op,
                    SessionOperationKind::Model | SessionOperationKind::Thinking
                ) && self
                    .state
                    .services
                    .runtime
                    .session_profile(&key.session)
                    .is_none_or(|p| p.settings_discovery() == SettingsDiscovery::Offline);
                match lifecycle {
                    ConnectionLifecycle::Ready(generation) => {
                        AdmissionPolicyDecision::RequireExactGeneration { generation }
                    }
                    ConnectionLifecycle::Dormant | ConnectionLifecycle::Disconnected(_)
                        if offline_selector =>
                    {
                        AdmissionPolicyDecision::ExecuteOffline
                    }
                    ConnectionLifecycle::Connecting | ConnectionLifecycle::Recovering { .. } => {
                        AdmissionPolicyDecision::Reject(BackendError::new(
                            ErrorCode::Starting,
                            "runtime start is in progress",
                        ))
                    }
                    ConnectionLifecycle::Draining(_) => AdmissionPolicyDecision::Reject(
                        BackendError::new(ErrorCode::Stopping, "runtime is draining"),
                    ),
                    ConnectionLifecycle::Dormant
                    | ConnectionLifecycle::Disconnected(_)
                    | ConnectionLifecycle::Failed(_) => AdmissionPolicyDecision::Reject(
                        BackendError::new(ErrorCode::NotRunning, "runtime is not running"),
                    ),
                }
            }
        }
    }
}
