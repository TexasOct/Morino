//! Session snapshot and lifecycle payloads.
//!
//! The transcript, conversation, history and settings snapshot are mirrored as
//! explicit owned DTOs; decoding validates each field instead of accepting an
//! opaque JSON envelope. Identity, leases, flags and lifecycle decisions stay
//! typed here.

use std::num::NonZeroU64;

use octarium_api::{
    commands::{
        DeliveryReceipt, ExtensionAnswer, InitialModel, ModelChoice, PreparedOpening, PromptMode,
        QueueControlKind, QueueControlReceipt, QueueControlRecovery, QueueItemAction,
        QueueItemDisposition, QueueItemReceipt, QueuePayload, QueueRecoveryKey,
        QueueRecoverySnapshot, QueuedText, ReleasePreparation, SessionInitialState,
        SessionOpenSource, SessionSettingsFence, SettingsChange, SettingsIntent, ThinkingChoice,
    },
    identity::{EditorTextVersion, ExtensionRequestVersion, QueueItemId, RuntimeLease},
    queries::SessionCommand,
    snapshots::{
        EditorTextObservation, InputCapabilities, OpeningSnapshot, QueueItemSnapshot,
        ReleaseProgress, SessionCommandInventory, SessionSnapshot,
    },
};
use octarium_domain::session::{
    catalog::{RuntimeState, SessionSummary},
    permission::{PermissionDecision, PermissionOption, PermissionOptionKind, PermissionRequest},
    queue::{QueuePauseReason, QueueState},
    settings::SessionOptionChange,
};
use serde::{Deserialize, Serialize};

use crate::{
    catalog::{WireRuntimeState, WireSessionCommand, WireSessionSummary},
    conversation::{TranscriptSnapshot, WireConversationSnapshot, WirePromptImage},
    error::WireBackendError,
    ids::{WirePath, WirePreparationToken, WireRequestId, WireSessionKey},
    lifecycle::{WireModelChoice, WireRuntimeLease, WireSettingsSnapshot, WireThinkingChoice},
    registry::WireCapturedRegistryAuthority,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireQueueItemId {
    pub lease: WireRuntimeLease,
    pub sequence: u64,
}

impl TryFrom<&QueueItemId> for WireQueueItemId {
    type Error = WireBackendError;

    fn try_from(value: &QueueItemId) -> Result<Self, Self::Error> {
        Ok(Self {
            lease: WireRuntimeLease::from(value.lease()),
            sequence: value.sequence().get(),
        })
    }
}

impl TryFrom<WireQueueItemId> for QueueItemId {
    type Error = WireBackendError;

    fn try_from(value: WireQueueItemId) -> Result<Self, Self::Error> {
        let sequence = NonZeroU64::new(value.sequence)
            .ok_or_else(|| WireBackendError::invalid("queue item sequence must be non-zero"))?;
        Ok(Self::new(value.lease.to_api()?, sequence))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WirePromptMode {
    Prompt,
    Steer,
    FollowUp,
}

impl From<PromptMode> for WirePromptMode {
    fn from(value: PromptMode) -> Self {
        match value {
            PromptMode::Prompt => Self::Prompt,
            PromptMode::Steer => Self::Steer,
            PromptMode::FollowUp => Self::FollowUp,
        }
    }
}

impl From<WirePromptMode> for PromptMode {
    fn from(value: WirePromptMode) -> Self {
        match value {
            WirePromptMode::Prompt => Self::Prompt,
            WirePromptMode::Steer => Self::Steer,
            WirePromptMode::FollowUp => Self::FollowUp,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WireQueueItemAction {
    Edit,
    ReplaceText { text: String },
    Delete,
    Priority,
    MoveUp,
    MoveDown,
    SendNow,
    Resume,
}

impl From<QueueItemAction> for WireQueueItemAction {
    fn from(value: QueueItemAction) -> Self {
        match value {
            QueueItemAction::Edit => Self::Edit,
            QueueItemAction::ReplaceText { text } => Self::ReplaceText { text },
            QueueItemAction::Delete => Self::Delete,
            QueueItemAction::Priority => Self::Priority,
            QueueItemAction::MoveUp => Self::MoveUp,
            QueueItemAction::MoveDown => Self::MoveDown,
            QueueItemAction::SendNow => Self::SendNow,
            QueueItemAction::Resume => Self::Resume,
        }
    }
}

impl From<WireQueueItemAction> for QueueItemAction {
    fn from(value: WireQueueItemAction) -> Self {
        match value {
            WireQueueItemAction::Edit => Self::Edit,
            WireQueueItemAction::ReplaceText { text } => Self::ReplaceText { text },
            WireQueueItemAction::Delete => Self::Delete,
            WireQueueItemAction::Priority => Self::Priority,
            WireQueueItemAction::MoveUp => Self::MoveUp,
            WireQueueItemAction::MoveDown => Self::MoveDown,
            WireQueueItemAction::SendNow => Self::SendNow,
            WireQueueItemAction::Resume => Self::Resume,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WirePermissionDecision {
    Select(WireSelection),
    Cancel,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WireSelection(pub String);

impl From<&PermissionDecision> for WirePermissionDecision {
    fn from(value: &PermissionDecision) -> Self {
        match value {
            PermissionDecision::Select(choice) => Self::Select(WireSelection(choice.clone())),
            PermissionDecision::Cancel => Self::Cancel,
        }
    }
}

impl From<WirePermissionDecision> for PermissionDecision {
    fn from(value: WirePermissionDecision) -> Self {
        match value {
            WirePermissionDecision::Select(WireSelection(choice)) => Self::Select(choice),
            WirePermissionDecision::Cancel => Self::Cancel,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WireExtensionAnswer {
    Text(String),
    Confirm(bool),
    Cancel,
}

impl From<&ExtensionAnswer> for WireExtensionAnswer {
    fn from(value: &ExtensionAnswer) -> Self {
        match value {
            ExtensionAnswer::Text(text) => Self::Text(text.clone()),
            ExtensionAnswer::Confirm(confirmed) => Self::Confirm(*confirmed),
            ExtensionAnswer::Cancel => Self::Cancel,
        }
    }
}

impl From<WireExtensionAnswer> for ExtensionAnswer {
    fn from(value: WireExtensionAnswer) -> Self {
        match value {
            WireExtensionAnswer::Text(text) => Self::Text(text),
            WireExtensionAnswer::Confirm(confirmed) => Self::Confirm(confirmed),
            WireExtensionAnswer::Cancel => Self::Cancel,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireQueueRecoveryKey {
    pub operation: WireRequestId,
    pub lease: WireRuntimeLease,
}

impl TryFrom<&QueueRecoveryKey> for WireQueueRecoveryKey {
    type Error = WireBackendError;

    fn try_from(value: &QueueRecoveryKey) -> Result<Self, Self::Error> {
        Ok(Self {
            operation: WireRequestId::from(&value.operation),
            lease: WireRuntimeLease::from(&value.lease),
        })
    }
}

impl TryFrom<WireQueueRecoveryKey> for QueueRecoveryKey {
    type Error = WireBackendError;

    fn try_from(value: WireQueueRecoveryKey) -> Result<Self, Self::Error> {
        Ok(Self {
            operation: value.operation.to_api()?,
            lease: value.lease.to_api()?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireDeliveryReceipt {
    pub lease: WireRuntimeLease,
    pub request: WireRequestId,
    pub prompt_version: Option<u64>,
}

impl From<&DeliveryReceipt> for WireDeliveryReceipt {
    fn from(value: &DeliveryReceipt) -> Self {
        Self {
            lease: WireRuntimeLease::from(&value.lease),
            request: WireRequestId::from(&value.request),
            prompt_version: value.prompt_version,
        }
    }
}

impl TryFrom<WireDeliveryReceipt> for DeliveryReceipt {
    type Error = WireBackendError;

    fn try_from(value: WireDeliveryReceipt) -> Result<Self, Self::Error> {
        Ok(Self {
            lease: value.lease.to_api()?,
            request: value.request.to_api()?,
            prompt_version: value.prompt_version,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireReleaseProgress {
    pub pending: Vec<WireRuntimeLease>,
    pub released: Vec<WireRuntimeLease>,
    pub failures: Vec<WireBackendError>,
}

impl TryFrom<&ReleaseProgress> for WireReleaseProgress {
    type Error = WireBackendError;

    fn try_from(value: &ReleaseProgress) -> Result<Self, Self::Error> {
        Ok(Self {
            pending: value.pending.iter().map(WireRuntimeLease::from).collect(),
            released: value.released.iter().map(WireRuntimeLease::from).collect(),
            failures: value.failures.iter().map(WireBackendError::from).collect(),
        })
    }
}

impl TryFrom<WireReleaseProgress> for ReleaseProgress {
    type Error = WireBackendError;

    fn try_from(value: WireReleaseProgress) -> Result<Self, Self::Error> {
        Ok(Self {
            pending: value
                .pending
                .into_iter()
                .map(|lease| lease.to_api())
                .collect::<Result<_, _>>()?,
            released: value
                .released
                .into_iter()
                .map(|lease| lease.to_api())
                .collect::<Result<_, _>>()?,
            failures: value
                .failures
                .into_iter()
                .map(|error| error.to_api())
                .collect(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireReleasePreparation {
    pub token: WirePreparationToken,
    pub leases: Vec<WireRuntimeLease>,
    pub openings: Vec<WirePreparedOpening>,
    pub registry: WireCapturedRegistryAuthority,
}

impl TryFrom<&ReleasePreparation> for WireReleasePreparation {
    type Error = WireBackendError;

    fn try_from(value: &ReleasePreparation) -> Result<Self, Self::Error> {
        Ok(Self {
            token: WirePreparationToken::from(&value.token),
            leases: value.leases.iter().map(WireRuntimeLease::from).collect(),
            openings: value
                .openings
                .iter()
                .map(WirePreparedOpening::from)
                .collect(),
            registry: (&value.registry).into(),
        })
    }
}

impl TryFrom<WireReleasePreparation> for ReleasePreparation {
    type Error = WireBackendError;

    fn try_from(value: WireReleasePreparation) -> Result<Self, Self::Error> {
        Ok(Self {
            token: value.token.to_api()?,
            leases: value
                .leases
                .into_iter()
                .map(|lease| lease.to_api())
                .collect::<Result<_, _>>()?,
            openings: value
                .openings
                .into_iter()
                .map(|opening| opening.to_api())
                .collect::<Result<_, _>>()?,
            registry: value.registry.to_api()?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireOpeningSnapshot {
    pub incarnation: u64,
    pub history_loading: bool,
    pub history_error: Option<WireBackendError>,
    pub source_revision: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireInputCapabilities {
    pub queue_steering: bool,
    pub queue_follow_up: bool,
    pub compaction: bool,
    pub command_targets: bool,
    pub queue_resume: bool,
    pub model_switch: bool,
    pub thinking_levels: bool,
}

impl From<&InputCapabilities> for WireInputCapabilities {
    fn from(value: &InputCapabilities) -> Self {
        Self {
            queue_steering: value.queue_steering,
            queue_follow_up: value.queue_follow_up,
            compaction: value.compaction,
            command_targets: value.command_targets,
            queue_resume: value.queue_resume,
            model_switch: value.model_switch,
            thinking_levels: value.thinking_levels,
        }
    }
}

impl From<WireInputCapabilities> for InputCapabilities {
    fn from(value: WireInputCapabilities) -> Self {
        InputCapabilities::new(
            value.queue_steering,
            value.queue_follow_up,
            value.compaction,
        )
        .with_command_targets(value.command_targets)
        .with_queue_resume(value.queue_resume)
        .with_settings(value.model_switch, value.thinking_levels)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireSessionCommandInventory {
    pub version: u64,
    pub commands: Vec<WireSessionCommand>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireEditorTextObservation {
    pub lease: WireRuntimeLease,
    pub version: u64,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireQueueItemSnapshot {
    pub item: WireQueueItemId,
    pub mode: WirePromptMode,
    pub text: String,
    pub image_count: u64,
    pub mutable: bool,
}

impl TryFrom<&QueueItemSnapshot> for WireQueueItemSnapshot {
    type Error = WireBackendError;

    fn try_from(value: &QueueItemSnapshot) -> Result<Self, Self::Error> {
        Ok(Self {
            item: WireQueueItemId::try_from(&value.item)?,
            mode: value.mode.into(),
            text: value.text.clone(),
            image_count: value.image_count as u64,
            mutable: value.mutable,
        })
    }
}

impl TryFrom<WireQueueItemSnapshot> for QueueItemSnapshot {
    type Error = WireBackendError;

    fn try_from(value: WireQueueItemSnapshot) -> Result<Self, Self::Error> {
        Ok(Self {
            item: value.item.try_into()?,
            mode: value.mode.into(),
            text: value.text,
            image_count: usize::try_from(value.image_count)
                .map_err(|_| WireBackendError::invalid("queue image count is too large"))?,
            mutable: value.mutable,
        })
    }
}

/// A permission request is a wire value, not a domain or UI object.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WirePermissionRequest {
    pub id: String,
    pub tool: String,
    pub title: String,
    pub options: Vec<WirePermissionOption>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WirePermissionOption {
    pub id: String,
    pub label: String,
    pub kind: WirePermissionOptionKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WirePermissionOptionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireQueuePauseReason {
    Cancelled,
    TurnFailed,
    SettingsChanged,
    InputRefused,
    Stopped,
}

/// Queue state is explicit; no domain enum or `Value` crosses the wire.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireQueueState {
    pub pause: Option<WireQueuePauseReason>,
}

impl From<&PermissionRequest> for WirePermissionRequest {
    fn from(value: &PermissionRequest) -> Self {
        Self {
            id: value.id.clone(),
            tool: value.tool.clone(),
            title: value.title.clone(),
            options: value
                .options
                .iter()
                .map(WirePermissionOption::from)
                .collect(),
        }
    }
}

impl From<&PermissionOption> for WirePermissionOption {
    fn from(value: &PermissionOption) -> Self {
        Self {
            id: value.id.clone(),
            label: value.label.clone(),
            kind: value.kind.into(),
        }
    }
}

impl From<PermissionOptionKind> for WirePermissionOptionKind {
    fn from(value: PermissionOptionKind) -> Self {
        match value {
            PermissionOptionKind::AllowOnce => Self::AllowOnce,
            PermissionOptionKind::AllowAlways => Self::AllowAlways,
            PermissionOptionKind::RejectOnce => Self::RejectOnce,
            PermissionOptionKind::RejectAlways => Self::RejectAlways,
        }
    }
}

impl From<WirePermissionOptionKind> for PermissionOptionKind {
    fn from(value: WirePermissionOptionKind) -> Self {
        match value {
            WirePermissionOptionKind::AllowOnce => Self::AllowOnce,
            WirePermissionOptionKind::AllowAlways => Self::AllowAlways,
            WirePermissionOptionKind::RejectOnce => Self::RejectOnce,
            WirePermissionOptionKind::RejectAlways => Self::RejectAlways,
        }
    }
}

impl TryFrom<WirePermissionRequest> for PermissionRequest {
    type Error = WireBackendError;
    fn try_from(value: WirePermissionRequest) -> Result<Self, Self::Error> {
        Ok(Self::new(
            value.id,
            value.tool,
            value.title,
            value
                .options
                .into_iter()
                .map(PermissionOption::try_from)
                .collect::<Result<_, _>>()?,
        ))
    }
}

impl TryFrom<WirePermissionOption> for PermissionOption {
    type Error = WireBackendError;
    fn try_from(value: WirePermissionOption) -> Result<Self, Self::Error> {
        Ok(Self::new(value.id, value.label, value.kind.into()))
    }
}

impl From<QueueState> for WireQueueState {
    fn from(value: QueueState) -> Self {
        Self {
            pause: value.pause.map(Into::into),
        }
    }
}

impl From<QueuePauseReason> for WireQueuePauseReason {
    fn from(value: QueuePauseReason) -> Self {
        match value {
            QueuePauseReason::Cancelled => Self::Cancelled,
            QueuePauseReason::TurnFailed => Self::TurnFailed,
            QueuePauseReason::SettingsChanged => Self::SettingsChanged,
            QueuePauseReason::InputRefused => Self::InputRefused,
            QueuePauseReason::Stopped => Self::Stopped,
        }
    }
}

impl From<WireQueuePauseReason> for QueuePauseReason {
    fn from(value: WireQueuePauseReason) -> Self {
        match value {
            WireQueuePauseReason::Cancelled => Self::Cancelled,
            WireQueuePauseReason::TurnFailed => Self::TurnFailed,
            WireQueuePauseReason::SettingsChanged => Self::SettingsChanged,
            WireQueuePauseReason::InputRefused => Self::InputRefused,
            WireQueuePauseReason::Stopped => Self::Stopped,
        }
    }
}

impl From<WireQueueState> for QueueState {
    fn from(value: WireQueueState) -> Self {
        Self::new(value.pause.map(Into::into))
    }
}

mod reading;
mod window;
pub use reading::{WireMessageKey, WireSessionReadState, WireUnreadCount};
pub use window::WireReadingWindow;

/// Observable session state at one revision, with explicit historical coverage.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireSessionSnapshot {
    pub key: WireSessionKey,
    pub summary: WireSessionSummary,
    pub opening: Option<WireOpeningSnapshot>,
    pub generation: Option<u64>,
    pub input_capabilities: Option<WireInputCapabilities>,
    pub permissions: Vec<WirePermissionRequest>,
    pub permission_timeout: Option<(u64, String)>,
    pub commands: Option<WireSessionCommandInventory>,
    pub transition_prepared: bool,
    pub extension_request_version: Option<u64>,
    pub editor_text: Option<WireEditorTextObservation>,
    pub revision: u64,
    pub transcript: TranscriptSnapshot,
    pub conversation: WireConversationSnapshot,
    pub reading_window: Option<WireReadingWindow>,
    pub read_state: WireSessionReadState,
    pub settings: WireSettingsSnapshot,
    pub runtime: WireRuntimeState,
    pub queue: Vec<WireQueueItemSnapshot>,
    pub queue_state: Option<WireQueueState>,
}

impl TryFrom<&SessionSnapshot> for WireSessionSnapshot {
    type Error = WireBackendError;

    fn try_from(value: &SessionSnapshot) -> Result<Self, Self::Error> {
        Self::with_reading(
            value,
            WireConversationSnapshot::try_from(&value.conversation)?,
            value.transcript.clone(),
            value.reading_window.map(Into::into),
            WireSessionSummary::from(&value.summary),
        )
    }
}

impl WireSessionSnapshot {
    fn with_reading(
        value: &SessionSnapshot,
        conversation: WireConversationSnapshot,
        transcript: TranscriptSnapshot,
        reading_window: Option<WireReadingWindow>,
        summary: WireSessionSummary,
    ) -> Result<Self, WireBackendError> {
        Ok(Self {
            key: WireSessionKey::from(&value.key),
            summary,
            opening: value.opening.as_ref().map(|opening| WireOpeningSnapshot {
                incarnation: opening.incarnation,
                history_loading: opening.history_loading,
                history_error: opening.history_error.as_ref().map(WireBackendError::from),
                source_revision: opening.source_revision,
            }),
            generation: value.generation,
            input_capabilities: value.input_capabilities.as_ref().map(Into::into),
            permissions: value
                .permissions
                .iter()
                .map(WirePermissionRequest::from)
                .collect(),
            permission_timeout: value.permission_timeout.clone(),
            commands: value
                .commands
                .as_ref()
                .map(|inventory| WireSessionCommandInventory {
                    version: inventory.version,
                    commands: inventory
                        .commands
                        .iter()
                        .map(WireSessionCommand::from)
                        .collect(),
                }),
            transition_prepared: value.transition_prepared,
            extension_request_version: value.extension_request_version.map(|version| version.get()),
            editor_text: value
                .editor_text
                .as_ref()
                .map(|editor| WireEditorTextObservation {
                    lease: WireRuntimeLease::from(&editor.lease),
                    version: editor.version.get(),
                    text: editor.text.clone(),
                }),
            revision: value.revision,
            transcript,
            conversation,
            reading_window,
            read_state: WireSessionReadState::from(&value.read_state),
            settings: WireSettingsSnapshot::from(&value.settings),
            runtime: WireRuntimeState::from(&value.runtime),
            queue: value
                .queue
                .iter()
                .map(WireQueueItemSnapshot::try_from)
                .collect::<Result<_, _>>()?,
            queue_state: value.queue_state.map(WireQueueState::from),
        })
    }
}

impl TryFrom<WireSessionSnapshot> for SessionSnapshot {
    type Error = WireBackendError;

    fn try_from(value: WireSessionSnapshot) -> Result<Self, Self::Error> {
        Ok(Self {
            key: value.key.to_api()?,
            summary: SessionSummary::from(&value.summary),
            opening: value
                .opening
                .map(|opening| {
                    Ok::<_, WireBackendError>(OpeningSnapshot {
                        incarnation: opening.incarnation,
                        history_loading: opening.history_loading,
                        history_error: opening.history_error.map(|error| error.to_api()),
                        source_revision: opening.source_revision,
                    })
                })
                .transpose()?,
            generation: value.generation,
            input_capabilities: value.input_capabilities.map(Into::into),
            permissions: value
                .permissions
                .into_iter()
                .map(PermissionRequest::try_from)
                .collect::<Result<_, _>>()?,
            permission_timeout: value.permission_timeout,
            commands: value.commands.map(|inventory| {
                SessionCommandInventory::new(
                    inventory.version,
                    inventory
                        .commands
                        .into_iter()
                        .map(SessionCommand::from)
                        .collect(),
                )
            }),
            transition_prepared: value.transition_prepared,
            extension_request_version: value
                .extension_request_version
                .map(|sequence| {
                    NonZeroU64::new(sequence)
                        .map(ExtensionRequestVersion::new)
                        .ok_or_else(|| {
                            WireBackendError::invalid("extension request version must be non-zero")
                        })
                })
                .transpose()?,
            editor_text: value
                .editor_text
                .map(|editor| {
                    Ok::<_, WireBackendError>(EditorTextObservation {
                        lease: editor.lease.to_api()?,
                        version: EditorTextVersion::new(
                            NonZeroU64::new(editor.version).ok_or_else(|| {
                                WireBackendError::invalid("editor version must be non-zero")
                            })?,
                        ),
                        text: editor.text,
                    })
                })
                .transpose()?,
            revision: value.revision,
            transcript: value.transcript,
            conversation: value.conversation.try_into()?,
            reading_window: value.reading_window.map(Into::into),
            read_state: value.read_state.try_into()?,
            settings: value.settings.to_api()?,
            runtime: RuntimeState::from(&value.runtime),
            queue: value
                .queue
                .into_iter()
                .map(QueueItemSnapshot::try_from)
                .collect::<Result<_, _>>()?,
            queue_state: value.queue_state.map(Into::into),
        })
    }
}

impl WireRuntimeLease {
    pub fn to_api(&self) -> Result<RuntimeLease, WireBackendError> {
        Ok(RuntimeLease {
            service: self.service.to_api()?,
            session: self.session.to_api()?,
            generation: self.generation,
        })
    }
}

// ---------------------------------------------------------------------------
// Opening payloads: what a client asks to open and the receipt it gets back.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum WireSessionOpenSource {
    Discovered(WireSessionSummary),
    Pathless,
    SavedFile(WirePath),
}

impl TryFrom<&SessionOpenSource> for WireSessionOpenSource {
    type Error = WireBackendError;

    fn try_from(value: &SessionOpenSource) -> Result<Self, Self::Error> {
        Ok(match value {
            SessionOpenSource::Discovered(summary) => Self::Discovered(summary.into()),
            SessionOpenSource::Pathless => Self::Pathless,
            SessionOpenSource::SavedFile(path) => Self::SavedFile(WirePath::from_path(path)?),
        })
    }
}

impl TryFrom<WireSessionOpenSource> for SessionOpenSource {
    type Error = WireBackendError;

    fn try_from(value: WireSessionOpenSource) -> Result<Self, Self::Error> {
        Ok(match value {
            WireSessionOpenSource::Discovered(summary) => Self::Discovered((&summary).into()),
            WireSessionOpenSource::Pathless => Self::Pathless,
            WireSessionOpenSource::SavedFile(path) => Self::SavedFile(path.to_path_buf()),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireInitialModel {
    pub identity: WireModelChoice,
    pub name: String,
    pub reasoning: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireSessionInitialState {
    pub agent: Option<String>,
    pub name: Option<String>,
    pub model: Option<WireInitialModel>,
    pub thinking: Option<WireThinkingChoice>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<WireSessionOptionChange>,
}

impl From<&SessionInitialState> for WireSessionInitialState {
    fn from(value: &SessionInitialState) -> Self {
        Self {
            agent: value.agent.clone(),
            name: value.name.clone(),
            model: value.model.as_ref().map(|model| WireInitialModel {
                identity: (&model.identity).into(),
                name: model.name.clone(),
                reasoning: model.reasoning,
            }),
            thinking: value.thinking.as_ref().map(Into::into),
            options: value.options.iter().map(Into::into).collect(),
        }
    }
}

impl From<WireSessionInitialState> for SessionInitialState {
    fn from(value: WireSessionInitialState) -> Self {
        Self {
            agent: value.agent,
            name: value.name,
            model: value.model.map(|model| InitialModel {
                identity: ModelChoice::new(model.identity.provider, model.identity.id),
                name: model.name,
                reasoning: model.reasoning,
            }),
            thinking: value.thinking.map(|thinking| ThinkingChoice(thinking.0)),
            options: value.options.into_iter().map(Into::into).collect(),
        }
    }
}

// ---------------------------------------------------------------------------
// Settings payloads: the fenced intent a client may send for one session.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireSessionOptionChange {
    pub id: String,
    pub value: String,
}

impl From<&SessionOptionChange> for WireSessionOptionChange {
    fn from(value: &SessionOptionChange) -> Self {
        Self {
            id: value.id.clone(),
            value: value.value.clone(),
        }
    }
}

impl From<WireSessionOptionChange> for SessionOptionChange {
    fn from(value: WireSessionOptionChange) -> Self {
        Self::new(value.id, value.value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireSessionSettingsFence {
    pub lease: WireRuntimeLease,
    pub revision: u64,
}

impl From<&SessionSettingsFence> for WireSessionSettingsFence {
    fn from(value: &SessionSettingsFence) -> Self {
        Self {
            lease: (&value.lease).into(),
            revision: value.revision,
        }
    }
}

impl WireSessionSettingsFence {
    pub fn to_api(&self) -> Result<SessionSettingsFence, WireBackendError> {
        Ok(SessionSettingsFence::new(
            self.lease.to_api()?,
            self.revision,
        ))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WireSettingsChange {
    Model(WireModelChoice),
    Thinking(WireThinkingChoice),
    Option(WireSessionOptionChange),
}

impl From<&SettingsChange> for WireSettingsChange {
    fn from(value: &SettingsChange) -> Self {
        match value {
            SettingsChange::Model(model) => Self::Model(model.into()),
            SettingsChange::Thinking(thinking) => Self::Thinking(thinking.into()),
            SettingsChange::Option(change) => Self::Option(change.into()),
        }
    }
}

impl From<WireSettingsChange> for SettingsChange {
    fn from(value: WireSettingsChange) -> Self {
        match value {
            WireSettingsChange::Model(model) => {
                Self::Model(ModelChoice::new(model.provider, model.id))
            }
            WireSettingsChange::Thinking(thinking) => Self::Thinking(ThinkingChoice(thinking.0)),
            WireSettingsChange::Option(change) => Self::Option(change.into()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WireSettingsIntent {
    SwitchDraftAgent {
        incarnation: u64,
        membership_epoch: u64,
        agent: String,
    },
    Refresh,
    Retry,
    Model(WireModelChoice),
    Thinking(WireThinkingChoice),
    Option(WireSessionOptionChange),
    Fenced {
        fence: WireSessionSettingsFence,
        change: WireSettingsChange,
    },
}

impl TryFrom<&SettingsIntent> for WireSettingsIntent {
    type Error = WireBackendError;

    fn try_from(value: &SettingsIntent) -> Result<Self, Self::Error> {
        Ok(match value {
            SettingsIntent::SwitchDraftAgent {
                incarnation,
                membership_epoch,
                agent,
            } => Self::SwitchDraftAgent {
                incarnation: *incarnation,
                membership_epoch: *membership_epoch,
                agent: agent.clone(),
            },
            SettingsIntent::Refresh => Self::Refresh,
            SettingsIntent::Retry => Self::Retry,
            SettingsIntent::Model(model) => Self::Model(model.into()),
            SettingsIntent::Thinking(thinking) => Self::Thinking(thinking.into()),
            SettingsIntent::Option(change) => Self::Option(change.into()),
            SettingsIntent::Fenced { fence, change } => Self::Fenced {
                fence: fence.into(),
                change: change.into(),
            },
        })
    }
}

impl TryFrom<WireSettingsIntent> for SettingsIntent {
    type Error = WireBackendError;

    fn try_from(value: WireSettingsIntent) -> Result<Self, Self::Error> {
        Ok(match value {
            WireSettingsIntent::SwitchDraftAgent {
                incarnation,
                membership_epoch,
                agent,
            } => Self::SwitchDraftAgent {
                incarnation,
                membership_epoch,
                agent,
            },
            WireSettingsIntent::Refresh => Self::Refresh,
            WireSettingsIntent::Retry => Self::Retry,
            WireSettingsIntent::Model(model) => {
                Self::Model(ModelChoice::new(model.provider, model.id))
            }
            WireSettingsIntent::Thinking(thinking) => Self::Thinking(ThinkingChoice(thinking.0)),
            WireSettingsIntent::Option(change) => Self::Option(change.into()),
            WireSettingsIntent::Fenced { fence, change } => Self::Fenced {
                fence: fence.to_api()?,
                change: change.into(),
            },
        })
    }
}

// ---------------------------------------------------------------------------
// Queue payloads: owned item contents and the receipts that account for them.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireQueueControlKind {
    ClearQueue,
    StopWork,
}

impl From<QueueControlKind> for WireQueueControlKind {
    fn from(value: QueueControlKind) -> Self {
        match value {
            QueueControlKind::ClearQueue => Self::ClearQueue,
            QueueControlKind::StopWork => Self::StopWork,
        }
    }
}

impl From<WireQueueControlKind> for QueueControlKind {
    fn from(value: WireQueueControlKind) -> Self {
        match value {
            WireQueueControlKind::ClearQueue => Self::ClearQueue,
            WireQueueControlKind::StopWork => Self::StopWork,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireQueueControlRecovery {
    ControlClear,
    QueueItem,
}

impl From<QueueControlRecovery> for WireQueueControlRecovery {
    fn from(value: QueueControlRecovery) -> Self {
        match value {
            QueueControlRecovery::ControlClear => Self::ControlClear,
            QueueControlRecovery::QueueItem => Self::QueueItem,
        }
    }
}

impl From<WireQueueControlRecovery> for QueueControlRecovery {
    fn from(value: WireQueueControlRecovery) -> Self {
        match value {
            WireQueueControlRecovery::ControlClear => Self::ControlClear,
            WireQueueControlRecovery::QueueItem => Self::QueueItem,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireQueueItemDisposition {
    Applied,
    Recovered,
    Stopped,
}

impl From<QueueItemDisposition> for WireQueueItemDisposition {
    fn from(value: QueueItemDisposition) -> Self {
        match value {
            QueueItemDisposition::Applied => Self::Applied,
            QueueItemDisposition::Recovered => Self::Recovered,
            QueueItemDisposition::Stopped => Self::Stopped,
        }
    }
}

impl From<WireQueueItemDisposition> for QueueItemDisposition {
    fn from(value: WireQueueItemDisposition) -> Self {
        match value {
            WireQueueItemDisposition::Applied => Self::Applied,
            WireQueueItemDisposition::Recovered => Self::Recovered,
            WireQueueItemDisposition::Stopped => Self::Stopped,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireQueuePayload {
    pub text: String,
    pub images: Vec<WirePromptImage>,
    pub mode: WirePromptMode,
}

impl From<&QueuePayload> for WireQueuePayload {
    fn from(value: &QueuePayload) -> Self {
        Self {
            text: value.text.clone(),
            images: value.images.iter().map(Into::into).collect(),
            mode: value.mode.into(),
        }
    }
}

impl From<WireQueuePayload> for QueuePayload {
    fn from(value: WireQueuePayload) -> Self {
        Self {
            text: value.text,
            images: value.images.into_iter().map(Into::into).collect(),
            mode: value.mode.into(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireQueuedText {
    pub steering: Vec<String>,
    pub follow_up: Vec<String>,
    pub steering_images: Vec<WirePromptImage>,
    pub follow_up_images: Vec<WirePromptImage>,
}

impl From<&QueuedText> for WireQueuedText {
    fn from(value: &QueuedText) -> Self {
        Self {
            steering: value.steering.clone(),
            follow_up: value.follow_up.clone(),
            steering_images: value.steering_images.iter().map(Into::into).collect(),
            follow_up_images: value.follow_up_images.iter().map(Into::into).collect(),
        }
    }
}

impl From<WireQueuedText> for QueuedText {
    fn from(value: WireQueuedText) -> Self {
        Self {
            steering: value.steering,
            follow_up: value.follow_up,
            steering_images: value.steering_images.into_iter().map(Into::into).collect(),
            follow_up_images: value.follow_up_images.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireQueueControlReceipt {
    pub kind: WireQueueControlKind,
    pub recovery: WireQueueControlRecovery,
    pub lease: WireRuntimeLease,
    pub request: WireRequestId,
    pub operation: WireRequestId,
    pub clear: Result<WireQueuedText, WireBackendError>,
    pub abort: Option<Result<(), WireBackendError>>,
}

impl TryFrom<&QueueControlReceipt> for WireQueueControlReceipt {
    type Error = WireBackendError;

    fn try_from(value: &QueueControlReceipt) -> Result<Self, Self::Error> {
        Ok(Self {
            kind: value.kind.into(),
            recovery: value.recovery.into(),
            lease: (&value.lease).into(),
            request: (&value.request).into(),
            operation: (&value.operation).into(),
            clear: match &value.clear {
                Ok(text) => Ok(text.into()),
                Err(error) => Err(error.into()),
            },
            abort: value.abort.as_ref().map(|result| match result {
                Ok(()) => Ok(()),
                Err(error) => Err(error.into()),
            }),
        })
    }
}

impl TryFrom<WireQueueControlReceipt> for QueueControlReceipt {
    type Error = WireBackendError;

    fn try_from(value: WireQueueControlReceipt) -> Result<Self, Self::Error> {
        Ok(Self {
            kind: value.kind.into(),
            recovery: value.recovery.into(),
            lease: value.lease.to_api()?,
            request: value.request.to_api()?,
            operation: value.operation.to_api()?,
            clear: match value.clear {
                Ok(text) => Ok(text.into()),
                Err(error) => Err(error.to_api()),
            },
            abort: value
                .abort
                .map(|result| result.map_err(|error| error.to_api())),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireQueueItemReceipt {
    pub request: WireRequestId,
    pub operation: WireRequestId,
    pub lease: WireRuntimeLease,
    pub item: WireQueueItemId,
    pub action: WireQueueItemAction,
    pub disposition: WireQueueItemDisposition,
    pub recovery: Vec<WireQueuePayload>,
    pub error: Option<WireBackendError>,
}

impl TryFrom<&QueueItemReceipt> for WireQueueItemReceipt {
    type Error = WireBackendError;

    fn try_from(value: &QueueItemReceipt) -> Result<Self, Self::Error> {
        Ok(Self {
            request: (&value.request).into(),
            operation: (&value.operation).into(),
            lease: (&value.lease).into(),
            item: WireQueueItemId::try_from(&value.item)?,
            action: value.action.clone().into(),
            disposition: value.disposition.into(),
            recovery: value.recovery.iter().map(Into::into).collect(),
            error: value.error.as_ref().map(Into::into),
        })
    }
}

impl TryFrom<WireQueueItemReceipt> for QueueItemReceipt {
    type Error = WireBackendError;

    fn try_from(value: WireQueueItemReceipt) -> Result<Self, Self::Error> {
        Ok(Self {
            request: value.request.to_api()?,
            operation: value.operation.to_api()?,
            lease: value.lease.to_api()?,
            item: value.item.try_into()?,
            action: value.action.clone().into(),
            disposition: value.disposition.into(),
            recovery: value.recovery.into_iter().map(Into::into).collect(),
            error: value.error.map(|error| error.to_api()),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireQueueRecoverySnapshot {
    pub key: WireQueueRecoveryKey,
    pub payloads: Vec<WireQueuePayload>,
}

impl TryFrom<&QueueRecoverySnapshot> for WireQueueRecoverySnapshot {
    type Error = WireBackendError;

    fn try_from(value: &QueueRecoverySnapshot) -> Result<Self, Self::Error> {
        Ok(Self {
            key: WireQueueRecoveryKey::try_from(&value.key)?,
            payloads: value.payloads.iter().map(Into::into).collect(),
        })
    }
}

impl TryFrom<WireQueueRecoverySnapshot> for QueueRecoverySnapshot {
    type Error = WireBackendError;

    fn try_from(value: WireQueueRecoverySnapshot) -> Result<Self, Self::Error> {
        Ok(Self {
            key: value.key.try_into()?,
            payloads: value.payloads.into_iter().map(Into::into).collect(),
        })
    }
}

// ---------------------------------------------------------------------------
// Opening receipt: the session and surrounding range an opening prepared.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WirePreparedOpening {
    pub session: WireSessionKey,
    pub lease: Option<WireRuntimeLease>,
    pub before: Option<u64>,
    pub after: Option<u64>,
}

impl From<&PreparedOpening> for WirePreparedOpening {
    fn from(value: &PreparedOpening) -> Self {
        Self {
            session: (&value.session).into(),
            lease: value.lease.as_ref().map(Into::into),
            before: value.before,
            after: value.after,
        }
    }
}

impl WirePreparedOpening {
    pub fn to_api(&self) -> Result<PreparedOpening, WireBackendError> {
        Ok(PreparedOpening {
            session: self.session.to_api()?,
            lease: self
                .lease
                .as_ref()
                .map(WireRuntimeLease::to_api)
                .transpose()?,
            before: self.before,
            after: self.after,
        })
    }
}

mod patch;

pub use patch::{
    WireFieldUpdate, WireOptionalSelectionUpdate, WireOptionalSessionSettingsUpdate,
    WireSelectionUpdate, WireSessionFieldsUpdate, WireSessionSettingsUpdate, WireSessionUpdate,
    WireSettingsControlsUpdate, WireSettingsFieldsUpdate, WireSettingsUpdate, WireStreamAppend,
    WireStreamAppendKind, WireStreamDelta,
};

#[cfg(test)]
mod tests;
