//! Lifecycle operations: retained outcomes, cancellation, permission consumer
//! interest, project settings and bounded event subscriptions.
//!
//! These payloads are deliberately separate from the query/command catalog.
//! They describe control of a connection, not business work whose result is one
//! of the catalog enums.

mod controls;
pub use controls::{
    WireSettingAction, WireSettingChoice, WireSettingConnection, WireSettingControl,
    WireSettingsControls,
};
use octarium_api as api;
use octarium_api::requests::RequestPhase;

use crate::{
    catalog::{WireAgentOption, WireCommandResult, WireQueryResult, WireRegistrySnapshot},
    error::WireBackendError,
    ids::{
        WirePath, WireResourceKey, WireServiceId, WireSessionKey, WireTerminalAgentSnapshot,
        WireWorkspaceKey,
    },
};

pub const OPERATION_REQUEST_OUTCOME: &str = "request.outcome";
pub const OPERATION_REQUEST_CANCEL: &str = "request.cancel";
pub const OPERATION_PERMISSION_ACQUIRE: &str = "permission.acquire";
pub const OPERATION_PERMISSION_RELEASE: &str = "permission.release";
pub const OPERATION_RECOVERY_ACQUIRE: &str = "recovery.acquire";
pub const OPERATION_RECOVERY_RELEASE: &str = "recovery.release";
pub const OPERATION_REGISTRY_SNAPSHOT: &str = "registry.snapshot";
pub const OPERATION_PROJECT_SETTINGS: &str = "project.settings";
pub const OPERATION_PROJECT_SELECT_AGENT: &str = "project.select_agent";
pub const OPERATION_SUBSCRIBE: &str = "backend.subscribe";
pub const OPERATION_UNSUBSCRIBE: &str = "backend.unsubscribe";

/// A control request carries the schema itself so a peer refuses an unknown
/// version before interpreting the payload.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireRegistrySnapshotRequest {
    #[serde(default = "current_schema")]
    pub schema: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireProjectSettingsRequest {
    #[serde(default = "current_schema")]
    pub schema: u32,
    pub project: WirePath,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireProjectAgentSelectionRequest {
    #[serde(default = "current_schema")]
    pub schema: u32,
    pub project: WirePath,
    pub agent: String,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireProjectAgentSelected {
    pub project: WirePath,
    pub agent: String,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireRequestOutcomeRequest {
    #[serde(default = "current_schema")]
    pub schema: u32,
    /// Protocol request sequence. It is connection-scoped and never reused.
    pub sequence: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireRequestCancelRequest {
    #[serde(default = "current_schema")]
    pub schema: u32,
    pub sequence: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireCancellation {
    CancelledBeforeExecution,
    TooLate,
    OutcomeUncertain,
    AlreadyCompleted,
}

impl From<api::Cancellation> for WireCancellation {
    fn from(value: api::Cancellation) -> Self {
        match value {
            api::Cancellation::CancelledBeforeExecution => Self::CancelledBeforeExecution,
            api::Cancellation::TooLate => Self::TooLate,
            api::Cancellation::OutcomeUncertain => Self::OutcomeUncertain,
            api::Cancellation::AlreadyCompleted => Self::AlreadyCompleted,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireCancelReply {
    pub sequence: u64,
    pub cancellation: WireCancellation,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WirePermissionAcquireRequest {
    #[serde(default = "current_schema")]
    pub schema: u32,
    pub workspace: WireWorkspaceKey,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WirePermissionGrant {
    pub grant: u64,
    pub workspace: WireWorkspaceKey,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WirePermissionReleaseRequest {
    #[serde(default = "current_schema")]
    pub schema: u32,
    pub grant: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WirePermissionReleased {
    pub grant: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireRecoveryAcquireRequest {
    #[serde(default = "current_schema")]
    pub schema: u32,
    pub workspace: WireWorkspaceKey,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireRecoveryGrant {
    pub grant: u64,
    pub workspace: WireWorkspaceKey,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireRecoveryReleaseRequest {
    #[serde(default = "current_schema")]
    pub schema: u32,
    pub grant: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireRecoveryReleased {
    pub grant: u64,
}

/// The execution phase retained for an accepted but unfinished request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireRequestPhase {
    Queued,
    Executing,
    DownstreamAccepted,
    Completed,
}

impl From<RequestPhase> for WireRequestPhase {
    fn from(value: RequestPhase) -> Self {
        match value {
            RequestPhase::Queued => Self::Queued,
            RequestPhase::Executing => Self::Executing,
            RequestPhase::DownstreamAccepted => Self::DownstreamAccepted,
            RequestPhase::Completed => Self::Completed,
        }
    }
}

impl From<WireRequestPhase> for RequestPhase {
    fn from(value: WireRequestPhase) -> Self {
        match value {
            WireRequestPhase::Queued => Self::Queued,
            WireRequestPhase::Executing => Self::Executing,
            WireRequestPhase::DownstreamAccepted => Self::DownstreamAccepted,
            WireRequestPhase::Completed => Self::Completed,
        }
    }
}

/// Which work class a cancelled request belonged to, so a query cancellation is
/// not reported as a command cancellation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireOutcomeKind {
    Query,
    Command,
    Control,
}

/// What the daemon currently retains for one accepted request.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireRetainedOutcome {
    Pending {
        phase: WireRequestPhase,
    },
    Command {
        result: WireCommandOutcome,
    },
    Query {
        result: WireQueryOutcome,
    },
    Cancelled {
        work: WireOutcomeKind,
    },
    Unknown {
        reason: String,
    },
    /// A transient capability was delivered only to its original caller.
    TransientCompleted,
    Expired,
}

impl WireRetainedOutcome {
    pub fn to_api(&self) -> Result<api::requests::RetainedOutcome, WireBackendError> {
        Ok(match self {
            Self::Pending { phase } => api::requests::RetainedOutcome::Pending((*phase).into()),
            Self::Command { result } => api::requests::RetainedOutcome::Command(match result {
                WireCommandOutcome::Completed { body } => Ok(Box::new(body.to_api()?)),
                WireCommandOutcome::Failed { error } => Err(error.to_api()),
            }),
            Self::Query { result } => api::requests::RetainedOutcome::Query(match result {
                WireQueryOutcome::Completed { body } => {
                    Ok(Box::new(api::QueryResult::try_from(body.as_ref().clone())?))
                }
                WireQueryOutcome::Failed { error } => Err(error.to_api()),
            }),
            Self::Cancelled { work } => {
                let error = || {
                    api::BackendError::new(
                        api::ErrorCode::Cancelled,
                        "request was cancelled before an outcome was retained",
                    )
                };
                match work {
                    WireOutcomeKind::Query => api::requests::RetainedOutcome::Query(Err(error())),
                    WireOutcomeKind::Command | WireOutcomeKind::Control => {
                        api::requests::RetainedOutcome::Command(Err(error()))
                    }
                }
            }
            Self::Unknown { reason } => api::requests::RetainedOutcome::Command(Err(
                api::BackendError::new(api::ErrorCode::UnknownOutcome, reason.clone()),
            )),
            Self::TransientCompleted => api::requests::RetainedOutcome::TransientCompleted,
            Self::Expired => api::requests::RetainedOutcome::Expired,
        })
    }
}

impl TryFrom<&api::requests::RetainedOutcome> for WireRetainedOutcome {
    type Error = WireBackendError;

    fn try_from(value: &api::requests::RetainedOutcome) -> Result<Self, Self::Error> {
        Ok(match value {
            api::requests::RetainedOutcome::Pending(phase) => Self::Pending {
                phase: (*phase).into(),
            },
            api::requests::RetainedOutcome::Command(result) => Self::Command {
                result: match result {
                    Ok(body) => WireCommandOutcome::Completed {
                        body: Box::new(WireCommandResult::try_from(body.as_ref())?),
                    },
                    Err(error) => WireCommandOutcome::Failed {
                        error: WireBackendError::from(error),
                    },
                },
            },
            api::requests::RetainedOutcome::Query(result) => Self::Query {
                result: match result {
                    Ok(body) => WireQueryOutcome::Completed {
                        body: Box::new(WireQueryResult::try_from(body.as_ref())?),
                    },
                    Err(error) => WireQueryOutcome::Failed {
                        error: WireBackendError::from(error),
                    },
                },
            },
            api::requests::RetainedOutcome::TransientCompleted => Self::TransientCompleted,
            api::requests::RetainedOutcome::Expired => Self::Expired,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireCommandOutcome {
    Completed { body: Box<WireCommandResult> },
    Failed { error: WireBackendError },
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireQueryOutcome {
    Completed { body: Box<WireQueryResult> },
    Failed { error: WireBackendError },
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireSubscriptionResource {
    Registry,
    TerminalAgents,
    QueueRecoveries,
    /// Every session change for this workspace.
    Workspace(WireWorkspaceKey),
    /// One session's changes only.
    Session(crate::ids::WireSessionKey),
}

/// Metadata is a distinct observation lane, never a partial canonical snapshot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireSubscriptionMode {
    #[default]
    Full,
    /// Workspace control facts only; reading requires an exact session detail stream.
    WorkspaceControl,
    Metadata,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireSubscribeRequest {
    #[serde(default = "current_schema")]
    pub schema: u32,
    pub workspace: WireWorkspaceKey,
    /// Client-chosen identity for this subscription on this connection.
    pub subscription: u64,
    pub resources: Vec<WireSubscriptionResource>,
    #[serde(default)]
    pub mode: WireSubscriptionMode,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WireSubscribeReply {
    pub subscription: u64,
    pub result: WireSubscribeResult,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireSubscribeResult {
    MetadataSnapshot {
        snapshot: Box<WireMetadataSubscriptionSnapshot>,
    },
    Snapshot {
        snapshot: Box<WireSubscriptionSnapshot>,
    },
    Failed {
        error: WireBackendError,
    },
}

/// Session metadata only. Missing body is unobserved, not an empty conversation.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireMetadataSubscriptionSnapshot {
    pub subscription: u64,
    pub workspace: WireWorkspaceKey,
    pub service: WireServiceId,
    pub revision: u64,
    pub sessions: Vec<crate::session::WireSessionMetadata>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WireSubscriptionSnapshot {
    pub subscription: u64,
    pub workspace: WireWorkspaceKey,
    pub service: WireServiceId,
    pub revision: u64,
    pub registry: WireRegistrySnapshot,
    pub terminal_agents: Vec<WireTerminalAgentSnapshot>,
    /// Serialized `QueueRecoverySnapshot` values: the exact payload and key
    /// the daemon holds, never a lossy count.
    pub queue_recoveries: Vec<crate::session::WireQueueRecoverySnapshot>,
    /// Every session in the subscribed workspace at the snapshot revision.
    pub sessions: Vec<crate::session::WireSessionSnapshot>,
}

impl WireSubscriptionSnapshot {
    /// Rebuild the backend snapshot a `snapshot_subscribe` consumer expects.
    pub fn to_api(&self) -> Result<api::snapshots::BackendSnapshot, WireBackendError> {
        Ok(api::snapshots::BackendSnapshot {
            terminal_agents: self
                .terminal_agents
                .iter()
                .map(|agent| Ok(std::sync::Arc::new(agent.to_api()?)))
                .collect::<Result<Vec<_>, WireBackendError>>()?,
            queue_recoveries: self
                .queue_recoveries
                .iter()
                .map(|recovery| recovery.clone().try_into())
                .collect::<Result<Vec<_>, _>>()?,
            cursor: api::identity::EventCursor {
                service: self.service.to_api()?,
                revision: self.revision,
            },
            registry: self.registry.to_api()?,
            sessions: self
                .sessions
                .iter()
                .map(|session| {
                    Ok(std::sync::Arc::new(
                        api::snapshots::SessionSnapshot::try_from(session.clone())?,
                    ))
                })
                .collect::<Result<Vec<_>, WireBackendError>>()?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WireSubscriptionEvent {
    pub subscription: u64,
    pub revision: u64,
    pub event: WireSubscriptionEventBody,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireSubscriptionEventBody {
    MemberObservation {
        observation: Box<crate::observe::WireEvent>,
    },
    SessionDetailObservation {
        // Present on baseline/change only. The bootstrap cursor can be newer
        // than this exact session row's publication.
        publication: Option<std::num::NonZeroU64>,
        observation: Box<crate::observe::WireEvent>,
    },
    GitOverviewObservation {
        observation: Box<crate::observe::WireEvent>,
    },
    FileDirectoryPatched {
        directory: crate::files::WireDirectoryInterest,
        change: crate::files::WireDirectoryChange,
    },
    FileDirectoryChanged {
        update: crate::files::WireFileDirectoryUpdate,
    },
    /// Observation facts only; grants no body coverage or operation authority.
    SessionMetadataChanged {
        session: Box<crate::session::WireSessionMetadata>,
    },
    RegistryChanged {
        registry: WireRegistrySnapshot,
    },
    TerminalAgentsChanged {
        agents: Vec<WireTerminalAgentSnapshot>,
    },
    QueueRecoveriesChanged,
    WorkspaceReleased {
        workspace: WireWorkspaceKey,
    },
    /// The complete session state at `WireSubscriptionEvent::revision`.
    SessionChanged {
        session: Box<crate::session::WireSessionSnapshot>,
    },
    /// Changed fields against this subscription's last delivered event cursor.
    SessionUpdated {
        update: Box<crate::session::WireSessionUpdate>,
    },
    SessionReleased {
        lease: WireRuntimeLease,
    },
    SessionRemoved {
        session: WireSessionKey,
    },
    Diagnostic {
        resource: WireResourceKey,
        error: WireBackendError,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireResync {
    pub subscription: u64,
    pub revision: u64,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireUnsubscribeRequest {
    #[serde(default = "current_schema")]
    pub schema: u32,
    pub subscription: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireUnsubscribed {
    pub subscription: u64,
    pub removed: bool,
}

fn current_schema() -> u32 {
    crate::WIRE_SCHEMA_VERSION
}

fn check_schema(schema: u32) -> Result<(), WireBackendError> {
    crate::check_schema(schema)
}

macro_rules! schema_checked {
    ($($ty:ty),* $(,)?) => {
        $(
            impl $ty {
                pub fn check_schema(&self) -> Result<(), WireBackendError> {
                    check_schema(self.schema)
                }
            }
        )*
    };
}

schema_checked!(
    WireRegistrySnapshotRequest,
    WireProjectSettingsRequest,
    WireProjectAgentSelectionRequest,
    WireRequestOutcomeRequest,
    WireRequestCancelRequest,
    WirePermissionAcquireRequest,
    WirePermissionReleaseRequest,
    WireRecoveryAcquireRequest,
    WireRecoveryReleaseRequest,
    WireSubscribeRequest,
    WireUnsubscribeRequest,
);

/// Project settings mirror. It is a read model only; session settings commands
/// are not part of this slice.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireProjectAgentSettings {
    pub agents: Vec<WireAgentOption>,
    pub selected_agent: String,
    pub settings: WireSettingsSnapshot,
}

impl WireProjectAgentSettings {
    pub fn to_api(&self) -> Result<api::snapshots::ProjectAgentSettings, WireBackendError> {
        Ok(api::snapshots::ProjectAgentSettings::new(
            self.agents.iter().map(WireAgentOption::to_api).collect(),
            self.selected_agent.clone(),
            self.settings.to_api()?,
        ))
    }
}

impl From<&api::snapshots::ProjectAgentSettings> for WireProjectAgentSettings {
    fn from(value: &api::snapshots::ProjectAgentSettings) -> Self {
        Self {
            agents: value.agents.iter().map(WireAgentOption::from).collect(),
            selected_agent: value.selected_agent.clone(),
            settings: WireSettingsSnapshot::from(&value.settings),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireSettingsSnapshot {
    pub controls: WireSettingsControls,
    pub agent: Option<String>,
    pub project_agent: Option<String>,
    pub project: Option<WirePath>,
    pub agents: Vec<WireAgentOption>,
    pub local: Option<WireSelection>,
    pub recorded: Option<WireSelection>,
    pub recorded_model: Option<WireModelChoice>,
    pub confirmed: Option<WireSelection>,
    pub confirmed_lease: Option<WireRuntimeLease>,
    pub context: u64,
    pub session_settings_required: bool,
    pub session_settings: Option<WireSessionSettingsAvailability>,
    pub models: Vec<WireModelOption>,
    pub levels_model: Option<WireModelChoice>,
    pub levels: Vec<WireThinkingChoice>,
    pub operation: Option<WireSettingsProgress>,
    pub local_explicit: bool,
    pub catalog_loading: bool,
    pub catalog_loaded: bool,
    pub catalog_error: Option<String>,
    pub pending: bool,
    pub failure: Option<WireBackendError>,
}

impl From<&api::snapshots::SettingsSnapshot> for WireSettingsSnapshot {
    fn from(value: &api::snapshots::SettingsSnapshot) -> Self {
        Self {
            controls: (&value.controls)
                .try_into()
                .expect("validated backend settings controls"),
            agent: value.agent.clone(),
            project_agent: value.project_agent.clone(),
            project: value
                .project
                .as_ref()
                .and_then(|project| WirePath::new(project.as_str()).ok()),
            agents: value.agents.iter().map(WireAgentOption::from).collect(),
            local: value.local.as_ref().map(WireSelection::from),
            recorded: value.recorded.as_ref().map(WireSelection::from),
            recorded_model: value.recorded_model.as_ref().map(WireModelChoice::from),
            confirmed: value.confirmed.as_ref().map(WireSelection::from),
            confirmed_lease: value.confirmed_lease.as_ref().map(WireRuntimeLease::from),
            context: value.context,
            session_settings_required: value.session_settings_required,
            session_settings: value
                .session_settings
                .as_ref()
                .map(WireSessionSettingsAvailability::from),
            models: value.models.iter().map(WireModelOption::from).collect(),
            levels_model: value.levels_model.as_ref().map(WireModelChoice::from),
            levels: value.levels.iter().map(WireThinkingChoice::from).collect(),
            operation: value.operation.as_ref().map(WireSettingsProgress::from),
            local_explicit: value.local_explicit,
            catalog_loading: value.catalog_loading,
            catalog_loaded: value.catalog_loaded,
            catalog_error: value.catalog_error.clone(),
            pending: value.pending,
            failure: value.failure.as_ref().map(WireBackendError::from),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireSelection {
    pub model: Option<WireModelChoice>,
    pub selected_model: Option<WireSelectedModel>,
    pub thinking: Option<WireThinkingChoice>,
}

impl From<&api::snapshots::Selection> for WireSelection {
    fn from(value: &api::snapshots::Selection) -> Self {
        Self {
            model: value.model.as_ref().map(WireModelChoice::from),
            selected_model: value.selected_model.as_ref().map(WireSelectedModel::from),
            thinking: value.thinking.as_ref().map(WireThinkingChoice::from),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireModelChoice {
    pub provider: String,
    pub id: String,
}

impl From<&api::commands::ModelChoice> for WireModelChoice {
    fn from(value: &api::commands::ModelChoice) -> Self {
        Self {
            provider: value.provider.clone(),
            id: value.id.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireThinkingChoice(pub String);

impl From<&api::commands::ThinkingChoice> for WireThinkingChoice {
    fn from(value: &api::commands::ThinkingChoice) -> Self {
        Self(value.0.clone())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireSelectedModel {
    pub identity: WireModelChoice,
    pub name: String,
    pub reasoning: bool,
    pub context_window: Option<u64>,
}

impl From<&api::snapshots::SelectedModel> for WireSelectedModel {
    fn from(value: &api::snapshots::SelectedModel) -> Self {
        Self {
            identity: WireModelChoice::from(&value.identity),
            name: value.name.clone(),
            reasoning: value.reasoning,
            context_window: value.context_window,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireModelOption {
    pub identity: WireModelChoice,
    pub name: String,
    pub reasoning: bool,
    pub context_window: Option<u64>,
    pub levels: Vec<WireThinkingChoice>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_image_input: bool,
}

impl From<&api::snapshots::ModelOption> for WireModelOption {
    fn from(value: &api::snapshots::ModelOption) -> Self {
        Self {
            identity: WireModelChoice::from(&value.identity),
            name: value.name.clone(),
            reasoning: value.reasoning,
            context_window: value.context_window,
            levels: value.levels.iter().map(WireThinkingChoice::from).collect(),
            supports_image_input: value.supports_image_input,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireSettingsStage {
    Loading,
    Setting,
    Synchronizing,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireSettingsProgress {
    pub stage: WireSettingsStage,
    pub state_done: bool,
    pub levels_done: bool,
    pub history_done: bool,
}

impl From<&api::snapshots::SettingsProgress> for WireSettingsProgress {
    fn from(value: &api::snapshots::SettingsProgress) -> Self {
        Self {
            stage: match value.stage {
                api::snapshots::SettingsStage::Loading => WireSettingsStage::Loading,
                api::snapshots::SettingsStage::Setting => WireSettingsStage::Setting,
                api::snapshots::SettingsStage::Synchronizing => WireSettingsStage::Synchronizing,
            },
            state_done: value.state_done,
            levels_done: value.levels_done,
            history_done: value.history_done,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireRuntimeLease {
    pub service: WireServiceId,
    pub session: WireSessionKey,
    pub generation: u64,
}

impl From<&api::identity::RuntimeLease> for WireRuntimeLease {
    fn from(value: &api::identity::RuntimeLease) -> Self {
        Self {
            service: WireServiceId::from(&value.service),
            session: WireSessionKey::from(&value.session),
            generation: value.generation,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireSessionSettingsAvailability {
    pub revision: u64,
    pub model_available: bool,
    pub thinking_available: bool,
    pub input: Option<WirePromptInputPolicy>,
    pub options: Vec<WireSessionOption>,
    pub model_choices: Vec<WireSessionOptionChoice>,
    pub thinking_choices: Vec<WireSessionOptionChoice>,
}

impl From<&api::snapshots::SessionSettingsAvailability> for WireSessionSettingsAvailability {
    fn from(value: &api::snapshots::SessionSettingsAvailability) -> Self {
        Self {
            revision: value.revision,
            model_available: value.model_available,
            thinking_available: value.thinking_available,
            input: value.input.as_ref().map(WirePromptInputPolicy::from),
            options: value.options.iter().map(WireSessionOption::from).collect(),
            model_choices: value
                .model_choices
                .iter()
                .map(WireSessionOptionChoice::from)
                .collect(),
            thinking_choices: value
                .thinking_choices
                .iter()
                .map(WireSessionOptionChoice::from)
                .collect(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WirePromptInputPolicy {
    pub images: bool,
    pub budget: Option<WirePromptContentBudget>,
}

impl From<&octarium_domain::session::prompt::PromptInputPolicy> for WirePromptInputPolicy {
    fn from(value: &octarium_domain::session::prompt::PromptInputPolicy) -> Self {
        Self {
            images: value.images,
            budget: value.budget.as_ref().map(WirePromptContentBudget::from),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WirePromptContentBudget {
    pub max_bytes: u64,
    pub text_overhead: u64,
    pub image_overhead: u64,
}

impl From<&octarium_domain::session::prompt::PromptContentBudget> for WirePromptContentBudget {
    fn from(value: &octarium_domain::session::prompt::PromptContentBudget) -> Self {
        Self {
            max_bytes: value.max_bytes as u64,
            text_overhead: value.text_overhead as u64,
            image_overhead: value.image_overhead as u64,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireSessionOption {
    pub id: String,
    pub label: String,
    pub description: Option<String>,
    pub category: Option<String>,
    pub current: String,
    pub choices: Vec<WireSessionOptionChoice>,
    pub kind: WireSessionOptionKind,
}

impl From<&octarium_domain::session::settings::SessionOption> for WireSessionOption {
    fn from(value: &octarium_domain::session::settings::SessionOption) -> Self {
        Self {
            id: value.id.clone(),
            label: value.label.clone(),
            description: value.description.clone(),
            category: value.category.clone(),
            current: value.current.clone(),
            choices: value
                .choices
                .iter()
                .map(WireSessionOptionChoice::from)
                .collect(),
            kind: match value.kind {
                octarium_domain::session::settings::SessionOptionKind::Select => {
                    WireSessionOptionKind::Select
                }
                octarium_domain::session::settings::SessionOptionKind::Boolean => {
                    WireSessionOptionKind::Boolean
                }
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireSessionOptionKind {
    Select,
    Boolean,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireSessionOptionChoice {
    pub value: String,
    pub label: String,
    pub description: Option<String>,
    pub group: Option<String>,
}

impl From<&octarium_domain::session::settings::SessionOptionChoice> for WireSessionOptionChoice {
    fn from(value: &octarium_domain::session::settings::SessionOptionChoice) -> Self {
        Self {
            value: value.value.clone(),
            label: value.label.clone(),
            description: value.description.clone(),
            group: value.group.clone(),
        }
    }
}

impl WireSettingsSnapshot {
    pub fn to_api(&self) -> Result<api::snapshots::SettingsSnapshot, WireBackendError> {
        Ok(api::snapshots::SettingsSnapshot {
            controls: self.controls.to_api()?,
            agent: self.agent.clone(),
            project_agent: self.project_agent.clone(),
            project: self
                .project
                .as_ref()
                .map(|project| {
                    octarium_domain::workspace::ProjectId::from_persisted_path(
                        std::path::Path::new(project.as_str()),
                    )
                    .map_err(|error| WireBackendError::invalid(format!("project: {error}")))
                })
                .transpose()?,
            agents: self.agents.iter().map(WireAgentOption::to_api).collect(),
            local: self.local.as_ref().map(WireSelection::to_api),
            recorded: self.recorded.as_ref().map(WireSelection::to_api),
            recorded_model: self.recorded_model.as_ref().map(|model| model.to_api()),
            confirmed: self.confirmed.as_ref().map(WireSelection::to_api),
            confirmed_lease: self
                .confirmed_lease
                .as_ref()
                .map(|lease| lease.to_api())
                .transpose()?,
            context: self.context,
            session_settings_required: self.session_settings_required,
            session_settings: self
                .session_settings
                .as_ref()
                .map(WireSessionSettingsAvailability::to_api)
                .transpose()?,
            models: self.models.iter().map(WireModelOption::to_api).collect(),
            levels_model: self.levels_model.as_ref().map(|model| model.to_api()),
            levels: self
                .levels
                .iter()
                .map(|level| api::commands::ThinkingChoice(level.0.clone()))
                .collect(),
            operation: self.operation.as_ref().map(WireSettingsProgress::to_api),
            local_explicit: self.local_explicit,
            catalog_loading: self.catalog_loading,
            catalog_loaded: self.catalog_loaded,
            catalog_error: self.catalog_error.clone(),
            pending: self.pending,
            failure: self.failure.as_ref().map(|error| error.to_api()),
        })
    }
}

impl WireModelChoice {
    fn to_api(&self) -> api::commands::ModelChoice {
        api::commands::ModelChoice::new(self.provider.clone(), self.id.clone())
    }
}

impl WireSelection {
    fn to_api(&self) -> api::snapshots::Selection {
        api::snapshots::Selection {
            model: self.model.as_ref().map(|model| api::commands::ModelChoice {
                provider: model.provider.clone(),
                id: model.id.clone(),
            }),
            selected_model: self.selected_model.as_ref().map(WireSelectedModel::to_api),
            thinking: self
                .thinking
                .as_ref()
                .map(|thinking| api::commands::ThinkingChoice(thinking.0.clone())),
        }
    }
}

impl WireSelectedModel {
    fn to_api(&self) -> api::snapshots::SelectedModel {
        api::snapshots::SelectedModel {
            identity: api::commands::ModelChoice {
                provider: self.identity.provider.clone(),
                id: self.identity.id.clone(),
            },
            name: self.name.clone(),
            reasoning: self.reasoning,
            context_window: self.context_window,
        }
    }
}

impl WireModelOption {
    fn to_api(&self) -> api::snapshots::ModelOption {
        api::snapshots::ModelOption {
            supports_image_input: self.supports_image_input,
            identity: api::commands::ModelChoice {
                provider: self.identity.provider.clone(),
                id: self.identity.id.clone(),
            },
            name: self.name.clone(),
            reasoning: self.reasoning,
            context_window: self.context_window,
            levels: self
                .levels
                .iter()
                .map(|level| api::commands::ThinkingChoice(level.0.clone()))
                .collect(),
        }
    }
}

impl WireSettingsProgress {
    fn to_api(&self) -> api::snapshots::SettingsProgress {
        api::snapshots::SettingsProgress {
            stage: match self.stage {
                WireSettingsStage::Loading => api::snapshots::SettingsStage::Loading,
                WireSettingsStage::Setting => api::snapshots::SettingsStage::Setting,
                WireSettingsStage::Synchronizing => api::snapshots::SettingsStage::Synchronizing,
            },
            state_done: self.state_done,
            levels_done: self.levels_done,
            history_done: self.history_done,
        }
    }
}

impl WireSessionSettingsAvailability {
    fn to_api(&self) -> Result<api::snapshots::SessionSettingsAvailability, WireBackendError> {
        let mut availability = api::snapshots::SessionSettingsAvailability::new(
            self.revision,
            self.model_available,
            self.thinking_available,
        )
        .with_choices(
            self.model_choices
                .iter()
                .map(WireSessionOptionChoice::to_api)
                .collect(),
            self.thinking_choices
                .iter()
                .map(WireSessionOptionChoice::to_api)
                .collect(),
        );
        availability.input = self.input.as_ref().map(|policy| policy.to_api());
        availability.options = self.options.iter().map(WireSessionOption::to_api).collect();
        Ok(availability)
    }
}

impl WirePromptInputPolicy {
    fn to_api(self) -> octarium_domain::session::prompt::PromptInputPolicy {
        octarium_domain::session::prompt::PromptInputPolicy::new(
            self.images,
            self.budget.as_ref().map(|budget| budget.to_api()),
        )
    }
}

impl WirePromptContentBudget {
    fn to_api(self) -> octarium_domain::session::prompt::PromptContentBudget {
        octarium_domain::session::prompt::PromptContentBudget::new(
            self.max_bytes as usize,
            self.text_overhead as usize,
            self.image_overhead as usize,
        )
    }
}

impl WireSessionOption {
    fn to_api(&self) -> octarium_domain::session::settings::SessionOption {
        let mut option = octarium_domain::session::settings::SessionOption::new(
            self.id.clone(),
            self.label.clone(),
            self.current.clone(),
            self.choices
                .iter()
                .map(WireSessionOptionChoice::to_api)
                .collect(),
        );
        option.description = self.description.clone();
        option.category = self.category.clone();
        option.kind = match self.kind {
            WireSessionOptionKind::Select => {
                octarium_domain::session::settings::SessionOptionKind::Select
            }
            WireSessionOptionKind::Boolean => {
                octarium_domain::session::settings::SessionOptionKind::Boolean
            }
        };
        option
    }
}

impl WireSessionOptionChoice {
    fn to_api(&self) -> octarium_domain::session::settings::SessionOptionChoice {
        octarium_domain::session::settings::SessionOptionChoice::new(
            self.value.clone(),
            self.label.clone(),
        )
        .with_details(self.description.clone(), self.group.clone())
    }
}

#[cfg(test)]
mod tests;
