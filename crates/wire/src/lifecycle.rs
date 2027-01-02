//! Lifecycle operations: retained outcomes, cancellation, permission consumer
//! interest, project settings and bounded event subscriptions.
//!
//! These payloads are deliberately separate from the query/command catalog.
//! They describe control of a connection, not business work whose result is one
//! of the catalog enums.

use std::{num::NonZeroU64, path::Path, sync::Arc};

use morino_api::{
    BackendError, Cancellation, ErrorCode, QueryResult,
    commands::{ModelChoice, ThinkingChoice},
    identity::{EventCursor, RuntimeLease},
    requests::{RequestPhase, RetainedOutcome},
    snapshots::{
        BackendSnapshot, ModelOption, ProjectAgentSettings, SelectedModel, Selection,
        SessionSettingsAvailability, SessionSnapshot, SettingsProgress, SettingsSnapshot,
        SettingsStage,
    },
};
use morino_domain::{
    session::{
        prompt::{PromptContentBudget, PromptInputPolicy},
        settings::{SessionOption, SessionOptionChoice, SessionOptionKind},
    },
    workspace::ProjectId,
};
use serde::{Deserialize, Serialize};

use crate::{
    catalog::{WireAgentOption, WireCommandResult, WireQueryResult, WireRegistrySnapshot},
    error::WireBackendError,
    files::{WireDirectoryChange, WireDirectoryInterest, WireFileDirectoryUpdate},
    ids::{
        WirePath, WireResourceKey, WireServiceId, WireSessionKey, WireTerminalAgentSnapshot,
        WireWorkspaceKey,
    },
    observe::WireEvent,
    session::{WireQueueRecoverySnapshot, WireSessionSnapshot, WireSessionUpdate},
    surface::WireSurfaceSnapshot,
};
mod controls;
pub use controls::{
    WireSettingAction, WireSettingChoice, WireSettingConnection, WireSettingControl,
    WireSettingsControls,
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
pub const OPERATION_CLIENT_PRESENCE: &str = "client.presence";
pub const FEATURE_CLIENT_PRESENCE: &str = "sync.client_presence.v1";

/// Coarse connection-scoped activity hint sent to the daemon so backgrounded
/// connections can coalesce non-critical streaming deltas without affecting
/// active foreground peers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireClientPresence {
    #[default]
    Active,
    Background,
    Parked,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireClientPresenceRequest {
    pub schema: u32,
    pub presence: WireClientPresence,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireClientPresenceReply {
    pub presence: WireClientPresence,
    pub coalesce_window_ms: u64,
}

/// A control request carries the schema itself so a peer refuses an unknown
/// version before interpreting the payload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireRegistrySnapshotRequest {
    pub schema: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireProjectSettingsRequest {
    pub schema: u32,
    pub project: WirePath,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireProjectAgentSelectionRequest {
    pub schema: u32,
    pub project: WirePath,
    pub agent: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireProjectAgentSelected {
    pub project: WirePath,
    pub agent: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireRequestOutcomeRequest {
    pub schema: u32,
    /// Protocol request sequence. It is connection-scoped and never reused.
    pub sequence: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireRequestCancelRequest {
    pub schema: u32,
    pub sequence: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireCancellation {
    CancelledBeforeExecution,
    TooLate,
    OutcomeUncertain,
    AlreadyCompleted,
}

impl From<Cancellation> for WireCancellation {
    fn from(value: Cancellation) -> Self {
        match value {
            Cancellation::CancelledBeforeExecution => Self::CancelledBeforeExecution,
            Cancellation::TooLate => Self::TooLate,
            Cancellation::OutcomeUncertain => Self::OutcomeUncertain,
            Cancellation::AlreadyCompleted => Self::AlreadyCompleted,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireCancelReply {
    pub sequence: u64,
    pub cancellation: WireCancellation,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WirePermissionAcquireRequest {
    pub schema: u32,
    pub workspace: WireWorkspaceKey,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WirePermissionGrant {
    pub grant: u64,
    pub workspace: WireWorkspaceKey,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WirePermissionReleaseRequest {
    pub schema: u32,
    pub grant: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WirePermissionReleased {
    pub grant: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireRecoveryAcquireRequest {
    pub schema: u32,
    pub workspace: WireWorkspaceKey,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireRecoveryGrant {
    pub grant: u64,
    pub workspace: WireWorkspaceKey,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireRecoveryReleaseRequest {
    pub schema: u32,
    pub grant: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireRecoveryReleased {
    pub grant: u64,
}

/// The execution phase retained for an accepted but unfinished request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireOutcomeKind {
    Query,
    Command,
    Control,
}

/// What the daemon currently retains for one accepted request.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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
    pub fn to_api(&self) -> Result<RetainedOutcome, WireBackendError> {
        Ok(match self {
            Self::Pending { phase } => RetainedOutcome::Pending((*phase).into()),
            Self::Command { result } => RetainedOutcome::Command(match result {
                WireCommandOutcome::Completed { body } => Ok(Box::new(body.to_api()?)),
                WireCommandOutcome::Failed { error } => Err(error.to_api()),
            }),
            Self::Query { result } => RetainedOutcome::Query(match result {
                WireQueryOutcome::Completed { body } => {
                    Ok(Box::new(QueryResult::try_from(body.as_ref().clone())?))
                }
                WireQueryOutcome::Failed { error } => Err(error.to_api()),
            }),
            Self::Cancelled { work } => {
                let error = || {
                    BackendError::new(
                        ErrorCode::Cancelled,
                        "request was cancelled before an outcome was retained",
                    )
                };
                match work {
                    WireOutcomeKind::Query => RetainedOutcome::Query(Err(error())),
                    WireOutcomeKind::Command | WireOutcomeKind::Control => {
                        RetainedOutcome::Command(Err(error()))
                    }
                }
            }
            Self::Unknown { reason } => RetainedOutcome::Command(Err(BackendError::new(
                ErrorCode::UnknownOutcome,
                reason.clone(),
            ))),
            Self::TransientCompleted => RetainedOutcome::TransientCompleted,
            Self::Expired => RetainedOutcome::Expired,
        })
    }
}

impl TryFrom<&RetainedOutcome> for WireRetainedOutcome {
    type Error = WireBackendError;

    fn try_from(value: &RetainedOutcome) -> Result<Self, Self::Error> {
        Ok(match value {
            RetainedOutcome::Pending(phase) => Self::Pending {
                phase: (*phase).into(),
            },
            RetainedOutcome::Command(result) => Self::Command {
                result: match result {
                    Ok(body) => WireCommandOutcome::Completed {
                        body: Box::new(WireCommandResult::try_from(body.as_ref())?),
                    },
                    Err(error) => WireCommandOutcome::Failed {
                        error: WireBackendError::from(error),
                    },
                },
            },
            RetainedOutcome::Query(result) => Self::Query {
                result: match result {
                    Ok(body) => WireQueryOutcome::Completed {
                        body: Box::new(WireQueryResult::try_from(body.as_ref())?),
                    },
                    Err(error) => WireQueryOutcome::Failed {
                        error: WireBackendError::from(error),
                    },
                },
            },
            RetainedOutcome::TransientCompleted => Self::TransientCompleted,
            RetainedOutcome::Expired => Self::Expired,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireCommandOutcome {
    Completed { body: Box<WireCommandResult> },
    Failed { error: WireBackendError },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireQueryOutcome {
    Completed { body: Box<WireQueryResult> },
    Failed { error: WireBackendError },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireSubscriptionResource {
    Registry,
    TerminalAgents,
    QueueRecoveries,
    /// Every session change for this workspace.
    Workspace(WireWorkspaceKey),
    /// One session's changes only.
    Session(WireSessionKey),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireSubscriptionMode {
    #[default]
    Full,
    /// Workspace control facts only; reading requires an exact session detail stream.
    WorkspaceControl,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireSubscribeRequest {
    pub schema: u32,
    pub workspace: WireWorkspaceKey,
    /// Client-chosen identity for this subscription on this connection.
    pub subscription: u64,
    pub resources: Vec<WireSubscriptionResource>,
    #[serde(default)]
    pub mode: WireSubscriptionMode,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireSubscribeReply {
    pub subscription: u64,
    pub result: WireSubscribeResult,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireSubscribeResult {
    Snapshot {
        snapshot: Box<WireSubscriptionSnapshot>,
    },
    Failed {
        error: WireBackendError,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireSubscriptionSnapshot {
    pub subscription: u64,
    pub workspace: WireWorkspaceKey,
    pub service: WireServiceId,
    pub revision: u64,
    pub registry: WireRegistrySnapshot,
    pub terminal_agents: Vec<WireTerminalAgentSnapshot>,
    /// Serialized `QueueRecoverySnapshot` values: the exact payload and key
    /// the daemon holds, never a lossy count.
    pub queue_recoveries: Vec<WireQueueRecoverySnapshot>,
    /// Every session in the subscribed workspace at the snapshot revision.
    pub sessions: Vec<WireSessionSnapshot>,
}

impl WireSubscriptionSnapshot {
    /// Rebuild the backend snapshot a `snapshot_subscribe` consumer expects.
    pub fn to_api(&self) -> Result<BackendSnapshot, WireBackendError> {
        Ok(BackendSnapshot {
            terminal_agents: self
                .terminal_agents
                .iter()
                .map(|agent| Ok(Arc::new(agent.to_api()?)))
                .collect::<Result<Vec<_>, WireBackendError>>()?,
            queue_recoveries: self
                .queue_recoveries
                .iter()
                .map(|recovery| recovery.clone().try_into())
                .collect::<Result<Vec<_>, _>>()?,
            cursor: EventCursor {
                service: self.service.to_api()?,
                revision: self.revision,
            },
            registry: self.registry.to_api()?,
            sessions: self
                .sessions
                .iter()
                .map(|session| Ok(Arc::new(SessionSnapshot::try_from(session.clone())?)))
                .collect::<Result<Vec<_>, WireBackendError>>()?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireSubscriptionEvent {
    pub subscription: u64,
    pub revision: u64,
    pub event: WireSubscriptionEventBody,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireSubscriptionEventBody {
    MemberObservation {
        observation: Box<WireEvent>,
    },
    SessionDetailObservation {
        // Present on baseline/change only. The bootstrap cursor can be newer
        // than this exact session row's publication.
        publication: Option<NonZeroU64>,
        observation: Box<WireEvent>,
    },
    GitOverviewObservation {
        observation: Box<WireEvent>,
    },
    NotificationObservation {
        observation: Box<WireEvent>,
    },
    SurfaceSnapshot(WireSurfaceSnapshot),
    DeviceRoutesChanged {
        bundle: Box<crate::pairing::WireDeviceRouteBundle>,
    },
    HostUpdateChanged {
        update: Box<crate::host_update::WireHostUpdateSnapshot>,
    },
    HostAgentsChanged {
        agents: Box<crate::host_agents::WireHostAgentsSnapshot>,
    },
    FileDirectoryPatched {
        directory: WireDirectoryInterest,
        change: WireDirectoryChange,
    },
    FileDirectoryChanged {
        update: WireFileDirectoryUpdate,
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
        session: Box<WireSessionSnapshot>,
    },
    /// Changed fields against this subscription's last delivered event cursor.
    SessionUpdated {
        update: Box<WireSessionUpdate>,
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireResync {
    pub subscription: u64,
    pub revision: u64,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireUnsubscribeRequest {
    pub schema: u32,
    pub subscription: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireUnsubscribed {
    pub subscription: u64,
    pub removed: bool,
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
    WireClientPresenceRequest,
);

/// Project settings mirror. It is a read model only; session settings commands
/// are not part of this slice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireProjectAgentSettings {
    pub agents: Vec<WireAgentOption>,
    pub selected_agent: String,
    pub settings: WireSettingsSnapshot,
}

impl WireProjectAgentSettings {
    pub fn to_api(&self) -> Result<ProjectAgentSettings, WireBackendError> {
        Ok(ProjectAgentSettings::new(
            self.agents.iter().map(WireAgentOption::to_api).collect(),
            self.selected_agent.clone(),
            self.settings.to_api()?,
        ))
    }
}

impl From<&ProjectAgentSettings> for WireProjectAgentSettings {
    fn from(value: &ProjectAgentSettings) -> Self {
        Self {
            agents: value.agents.iter().map(WireAgentOption::from).collect(),
            selected_agent: value.selected_agent.clone(),
            settings: WireSettingsSnapshot::from(&value.settings),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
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

impl From<&SettingsSnapshot> for WireSettingsSnapshot {
    fn from(value: &SettingsSnapshot) -> Self {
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

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireSelection {
    pub model: Option<WireModelChoice>,
    pub selected_model: Option<WireSelectedModel>,
    pub thinking: Option<WireThinkingChoice>,
}

impl From<&Selection> for WireSelection {
    fn from(value: &Selection) -> Self {
        Self {
            model: value.model.as_ref().map(WireModelChoice::from),
            selected_model: value.selected_model.as_ref().map(WireSelectedModel::from),
            thinking: value.thinking.as_ref().map(WireThinkingChoice::from),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireModelChoice {
    pub provider: String,
    pub id: String,
}

impl From<&ModelChoice> for WireModelChoice {
    fn from(value: &ModelChoice) -> Self {
        Self {
            provider: value.provider.clone(),
            id: value.id.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireThinkingChoice(pub String);

impl From<&ThinkingChoice> for WireThinkingChoice {
    fn from(value: &ThinkingChoice) -> Self {
        Self(value.0.clone())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireSelectedModel {
    pub identity: WireModelChoice,
    pub name: String,
    pub reasoning: bool,
    pub context_window: Option<u64>,
}

impl From<&SelectedModel> for WireSelectedModel {
    fn from(value: &SelectedModel) -> Self {
        Self {
            identity: WireModelChoice::from(&value.identity),
            name: value.name.clone(),
            reasoning: value.reasoning,
            context_window: value.context_window,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireModelOption {
    pub identity: WireModelChoice,
    pub name: String,
    pub reasoning: bool,
    pub context_window: Option<u64>,
    pub levels: Vec<WireThinkingChoice>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_image_input: bool,
}

impl From<&ModelOption> for WireModelOption {
    fn from(value: &ModelOption) -> Self {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireSettingsStage {
    Loading,
    Setting,
    Synchronizing,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireSettingsProgress {
    pub stage: WireSettingsStage,
    pub state_done: bool,
    pub levels_done: bool,
    pub history_done: bool,
}

impl From<&SettingsProgress> for WireSettingsProgress {
    fn from(value: &SettingsProgress) -> Self {
        Self {
            stage: match value.stage {
                SettingsStage::Loading => WireSettingsStage::Loading,
                SettingsStage::Setting => WireSettingsStage::Setting,
                SettingsStage::Synchronizing => WireSettingsStage::Synchronizing,
            },
            state_done: value.state_done,
            levels_done: value.levels_done,
            history_done: value.history_done,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireRuntimeLease {
    pub service: WireServiceId,
    pub session: WireSessionKey,
    pub generation: u64,
}

impl From<&RuntimeLease> for WireRuntimeLease {
    fn from(value: &RuntimeLease) -> Self {
        Self {
            service: WireServiceId::from(&value.service),
            session: WireSessionKey::from(&value.session),
            generation: value.generation,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireSessionSettingsAvailability {
    pub revision: u64,
    pub model_available: bool,
    pub thinking_available: bool,
    pub input: Option<WirePromptInputPolicy>,
    pub options: Vec<WireSessionOption>,
    pub model_choices: Vec<WireSessionOptionChoice>,
    pub thinking_choices: Vec<WireSessionOptionChoice>,
}

impl From<&SessionSettingsAvailability> for WireSessionSettingsAvailability {
    fn from(value: &SessionSettingsAvailability) -> Self {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WirePromptInputPolicy {
    pub images: bool,
    pub budget: Option<WirePromptContentBudget>,
}

impl From<&PromptInputPolicy> for WirePromptInputPolicy {
    fn from(value: &PromptInputPolicy) -> Self {
        Self {
            images: value.images,
            budget: value.budget.as_ref().map(WirePromptContentBudget::from),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WirePromptContentBudget {
    pub max_bytes: u64,
    pub text_overhead: u64,
    pub image_overhead: u64,
}

impl From<&PromptContentBudget> for WirePromptContentBudget {
    fn from(value: &PromptContentBudget) -> Self {
        Self {
            max_bytes: value.max_bytes as u64,
            text_overhead: value.text_overhead as u64,
            image_overhead: value.image_overhead as u64,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireSessionOption {
    pub id: String,
    pub label: String,
    pub description: Option<String>,
    pub category: Option<String>,
    pub current: String,
    pub choices: Vec<WireSessionOptionChoice>,
    pub kind: WireSessionOptionKind,
}

impl From<&SessionOption> for WireSessionOption {
    fn from(value: &SessionOption) -> Self {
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
                SessionOptionKind::Select => WireSessionOptionKind::Select,
                SessionOptionKind::Boolean => WireSessionOptionKind::Boolean,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireSessionOptionKind {
    Select,
    Boolean,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireSessionOptionChoice {
    pub value: String,
    pub label: String,
    pub description: Option<String>,
    pub group: Option<String>,
}

impl From<&SessionOptionChoice> for WireSessionOptionChoice {
    fn from(value: &SessionOptionChoice) -> Self {
        Self {
            value: value.value.clone(),
            label: value.label.clone(),
            description: value.description.clone(),
            group: value.group.clone(),
        }
    }
}

impl WireSettingsSnapshot {
    pub fn to_api(&self) -> Result<SettingsSnapshot, WireBackendError> {
        Ok(SettingsSnapshot {
            controls: self.controls.to_api()?,
            agent: self.agent.clone(),
            project_agent: self.project_agent.clone(),
            project: self
                .project
                .as_ref()
                .map(|project| {
                    ProjectId::from_persisted_path(Path::new(project.as_str()))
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
                .map(|level| ThinkingChoice(level.0.clone()))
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
    fn to_api(&self) -> ModelChoice {
        ModelChoice::new(self.provider.clone(), self.id.clone())
    }
}

impl WireSelection {
    fn to_api(&self) -> Selection {
        Selection {
            model: self.model.as_ref().map(|model| ModelChoice {
                provider: model.provider.clone(),
                id: model.id.clone(),
            }),
            selected_model: self.selected_model.as_ref().map(WireSelectedModel::to_api),
            thinking: self
                .thinking
                .as_ref()
                .map(|thinking| ThinkingChoice(thinking.0.clone())),
        }
    }
}

impl WireSelectedModel {
    fn to_api(&self) -> SelectedModel {
        SelectedModel {
            identity: ModelChoice {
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
    fn to_api(&self) -> ModelOption {
        ModelOption {
            supports_image_input: self.supports_image_input,
            identity: ModelChoice {
                provider: self.identity.provider.clone(),
                id: self.identity.id.clone(),
            },
            name: self.name.clone(),
            reasoning: self.reasoning,
            context_window: self.context_window,
            levels: self
                .levels
                .iter()
                .map(|level| ThinkingChoice(level.0.clone()))
                .collect(),
        }
    }
}

impl WireSettingsProgress {
    fn to_api(&self) -> SettingsProgress {
        SettingsProgress {
            stage: match self.stage {
                WireSettingsStage::Loading => SettingsStage::Loading,
                WireSettingsStage::Setting => SettingsStage::Setting,
                WireSettingsStage::Synchronizing => SettingsStage::Synchronizing,
            },
            state_done: self.state_done,
            levels_done: self.levels_done,
            history_done: self.history_done,
        }
    }
}

impl WireSessionSettingsAvailability {
    fn to_api(&self) -> Result<SessionSettingsAvailability, WireBackendError> {
        let mut availability = SessionSettingsAvailability::new(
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
    fn to_api(self) -> PromptInputPolicy {
        PromptInputPolicy::new(
            self.images,
            self.budget.as_ref().map(|budget| budget.to_api()),
        )
    }
}

impl WirePromptContentBudget {
    fn to_api(self) -> PromptContentBudget {
        PromptContentBudget::new(
            self.max_bytes as usize,
            self.text_overhead as usize,
            self.image_overhead as usize,
        )
    }
}

impl WireSessionOption {
    fn to_api(&self) -> SessionOption {
        let mut option = SessionOption::new(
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
            WireSessionOptionKind::Select => SessionOptionKind::Select,
            WireSessionOptionKind::Boolean => SessionOptionKind::Boolean,
        };
        option
    }
}

impl WireSessionOptionChoice {
    fn to_api(&self) -> SessionOptionChoice {
        SessionOptionChoice::new(self.value.clone(), self.label.clone())
            .with_details(self.description.clone(), self.group.clone())
    }
}

/// Capability advertised when the daemon serves cross-connection
/// `client_intent_id` deduplication and `request.intent_outcome` lookup.
pub const FEATURE_CROSS_CONNECTION_INTENT: &str = "sync.client_intent_id.v1";
pub const OPERATION_REQUEST_INTENT_OUTCOME: &str = "request.intent_outcome";
pub const MAX_CLIENT_INTENT_ID_LEN: usize = 128;

/// Printable non-whitespace ASCII identifier, 1..=128 bytes.
pub fn is_valid_client_intent_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_CLIENT_INTENT_ID_LEN
        && id.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireIntentOperationKind {
    Command,
    Git,
    FileAccess,
}

/// Read-only cross-connection lookup for an earlier mutating request submitted
/// with `client_intent_id`. Never executes or replays the operation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireIntentOutcomeRequest {
    pub schema: u32,
    pub workspace: WireWorkspaceKey,
    pub kind: WireIntentOperationKind,
    pub client_intent_id: String,
}

impl WireIntentOutcomeRequest {
    pub fn check_schema(&self) -> Result<(), WireBackendError> {
        crate::check_schema(self.schema)
    }
}

/// Self-contained terminal or pending outcome returned by `request.intent_outcome`
/// without exposing cross-origin `RequestId` values.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum WireIntentOutcomeReply {
    Pending,
    Completed { body: serde_json::Value },
    Failed { error: WireBackendError },
    Cancelled,
    Unknown { reason: String },
    Expired,
}

#[cfg(test)]
mod tests;
