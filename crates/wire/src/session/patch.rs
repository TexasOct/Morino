//! Subscription-local replacements. Unchanged fields are absent, including history.
//!
//! Full snapshots remain the bootstrap/resync contract. A patch is valid only
//! against its exact delivered cursor; it is never an alternate bootstrap.
use octarium_api::snapshots::SessionSnapshot;
use serde::{Deserialize, Serialize};

use crate::{
    catalog::{WireAgentOption, WireRuntimeState, WireSessionCommand, WireSessionSummary},
    conversation::{WireConversationPatch, WireTranscriptSnapshot},
    error::WireBackendError,
    ids::{WirePath, WireSessionKey},
    lifecycle::{
        WireModelChoice, WireModelOption, WirePromptInputPolicy, WireRuntimeLease,
        WireSelectedModel, WireSelection, WireSessionOption, WireSessionOptionChoice,
        WireSessionSettingsAvailability, WireSettingConnection, WireSettingControl,
        WireSettingsControls, WireSettingsProgress, WireSettingsSnapshot, WireThinkingChoice,
    },
    session::{
        WireEditorTextObservation, WireInputCapabilities, WireOpeningSnapshot,
        WirePermissionRequest, WireQueueItemSnapshot, WireQueueState, WireSessionCommandInventory,
        WireSessionReadState, WireSettingsIntent,
    },
};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "change", content = "value", rename_all = "snake_case")]
pub enum WireFieldUpdate<T> {
    #[default]
    Unchanged,
    Set(T),
}
impl<T> WireFieldUpdate<T> {
    fn is_unchanged(&self) -> bool {
        matches!(self, Self::Unchanged)
    }
    fn apply(self, value: &mut T) {
        if let Self::Set(next) = self {
            *value = next;
        }
    }
}
fn changed<T: PartialEq + Clone>(before: &T, after: &T) -> WireFieldUpdate<T> {
    if before == after {
        WireFieldUpdate::Unchanged
    } else {
        WireFieldUpdate::Set(after.clone())
    }
}

macro_rules! fields {
    ($name:ident, $source:ty, {$($field:ident: $ty:ty),* $(,)?}) => {
        #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
        pub struct $name {
            $(#[serde(default, skip_serializing_if = "WireFieldUpdate::is_unchanged")]
            pub $field: WireFieldUpdate<$ty>,)*
        }
        impl $name {
            fn between(before: &$source, after: &$source) -> Self {
                Self { $($field: changed(&before.$field, &after.$field),)* }
            }
            fn apply(self, value: &mut $source) {
                $(self.$field.apply(&mut value.$field);)*
            }
        }
    };
}

fields!(WireSelectionUpdate, WireSelection, {
    model: Option<WireModelChoice>,
    selected_model: Option<WireSelectedModel>,
    thinking: Option<WireThinkingChoice>,
});

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "change", content = "value", rename_all = "snake_case")]
pub enum WireOptionalSelectionUpdate {
    Replace(Option<WireSelection>),
    Fields(WireSelectionUpdate),
}
impl WireOptionalSelectionUpdate {
    fn between(before: &Option<WireSelection>, after: &Option<WireSelection>) -> Option<Self> {
        if before == after {
            None
        } else {
            Some(match (before, after) {
                (Some(before), Some(after)) => {
                    Self::Fields(WireSelectionUpdate::between(before, after))
                }
                _ => Self::Replace(after.clone()),
            })
        }
    }
    fn apply(self, value: &mut Option<WireSelection>) -> Result<(), WireBackendError> {
        match self {
            Self::Replace(next) => *value = next,
            Self::Fields(update) => update.apply(
                value
                    .as_mut()
                    .ok_or_else(|| WireBackendError::invalid("selection update has no baseline"))?,
            ),
        }
        Ok(())
    }
}

fields!(WireSettingsControlsUpdate, WireSettingsControls, {
    agent: Option<WireSettingControl>,
    model: Option<WireSettingControl>,
    thinking: Option<WireSettingControl>,
    options: Option<WireSettingControl>,
    connect: Option<WireSettingConnection>,
    refresh: Option<WireSettingsIntent>,
    retry: Option<WireSettingConnection>,
});
fields!(WireSessionSettingsUpdate, WireSessionSettingsAvailability, {
    revision: u64,
    model_available: bool,
    thinking_available: bool,
    input: Option<WirePromptInputPolicy>,
    options: Vec<WireSessionOption>,
    model_choices: Vec<WireSessionOptionChoice>,
    thinking_choices: Vec<WireSessionOptionChoice>,
});
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "change", content = "value", rename_all = "snake_case")]
pub enum WireOptionalSessionSettingsUpdate {
    Replace(Option<WireSessionSettingsAvailability>),
    Fields(WireSessionSettingsUpdate),
}
impl WireOptionalSessionSettingsUpdate {
    fn between(
        before: &Option<WireSessionSettingsAvailability>,
        after: &Option<WireSessionSettingsAvailability>,
    ) -> Option<Self> {
        if before == after {
            return None;
        }
        Some(match (before, after) {
            (Some(before), Some(after)) => {
                Self::Fields(WireSessionSettingsUpdate::between(before, after))
            }
            _ => Self::Replace(after.clone()),
        })
    }
    fn apply(
        self,
        value: &mut Option<WireSessionSettingsAvailability>,
    ) -> Result<(), WireBackendError> {
        match self {
            Self::Replace(next) => *value = next,
            Self::Fields(update) => update.apply(value.as_mut().ok_or_else(|| {
                WireBackendError::invalid("session settings update has no baseline")
            })?),
        }
        Ok(())
    }
}
fields!(WireSettingsFieldsUpdate, WireSettingsSnapshot, {
    agent: Option<String>,
    project_agent: Option<String>,
    project: Option<WirePath>,
    agents: Vec<WireAgentOption>,
    recorded_model: Option<WireModelChoice>,
    confirmed_lease: Option<WireRuntimeLease>,
    context: u64,
    session_settings_required: bool,
    models: Vec<WireModelOption>,
    levels_model: Option<WireModelChoice>,
    levels: Vec<WireThinkingChoice>,
    operation: Option<WireSettingsProgress>,
    local_explicit: bool,
    catalog_loading: bool,
    catalog_loaded: bool,
    catalog_error: Option<String>,
    pending: bool,
    failure: Option<WireBackendError>,
});

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireSettingsUpdate {
    pub controls: WireSettingsControlsUpdate,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local: Option<WireOptionalSelectionUpdate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recorded: Option<WireOptionalSelectionUpdate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirmed: Option<WireOptionalSelectionUpdate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_settings: Option<WireOptionalSessionSettingsUpdate>,
    pub fields: WireSettingsFieldsUpdate,
}

impl WireSettingsUpdate {
    fn between(before: &WireSettingsSnapshot, after: &WireSettingsSnapshot) -> Self {
        Self {
            controls: WireSettingsControlsUpdate::between(&before.controls, &after.controls),
            local: WireOptionalSelectionUpdate::between(&before.local, &after.local),
            recorded: WireOptionalSelectionUpdate::between(&before.recorded, &after.recorded),
            confirmed: WireOptionalSelectionUpdate::between(&before.confirmed, &after.confirmed),
            session_settings: WireOptionalSessionSettingsUpdate::between(
                &before.session_settings,
                &after.session_settings,
            ),
            fields: WireSettingsFieldsUpdate::between(before, after),
        }
    }
    fn apply(self, value: &mut WireSettingsSnapshot) -> Result<(), WireBackendError> {
        self.controls.apply(&mut value.controls);
        if let Some(update) = self.local {
            update.apply(&mut value.local)?;
        }
        if let Some(update) = self.recorded {
            update.apply(&mut value.recorded)?;
        }
        if let Some(update) = self.confirmed {
            update.apply(&mut value.confirmed)?;
        }
        if let Some(update) = self.session_settings {
            update.apply(&mut value.session_settings)?;
        }
        self.fields.apply(value);
        Ok(())
    }
}

// Convert/validate only changed fields. An unrelated facet is neither converted
// nor reconstructed while applying a patch; it retains its existing API value.
macro_rules! session_fields {
    ($($field:ident: $wire:ty => |$encoded:ident| $encode:expr, |$decoded:ident| $decode:expr;)*) => {
        #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
        pub struct WireSessionFieldsUpdate {
            $(#[serde(default, skip_serializing_if = "WireFieldUpdate::is_unchanged")]
            pub $field: WireFieldUpdate<$wire>,)*
        }
        impl WireSessionFieldsUpdate {
            fn between(before: &SessionSnapshot, after: &SessionSnapshot) -> Result<Self, WireBackendError> {
                Ok(Self { $($field: if before.$field == after.$field {
                    WireFieldUpdate::Unchanged
                } else {
                    let $encoded = &after.$field;
                    let converted: Result<$wire, WireBackendError> = $encode;
                    WireFieldUpdate::Set(converted?)
                },)* })
            }
            fn apply(self, next: &mut SessionSnapshot) -> Result<(), WireBackendError> {
                $(if let WireFieldUpdate::Set($decoded) = self.$field {
                    let converted: Result<_, WireBackendError> = $decode;
                    next.$field = converted?;
                })*
                Ok(())
            }
        }
    };
}

session_fields! {
    summary: WireSessionSummary => |value| Ok(WireSessionSummary::from(value)),
        |value| Ok(octarium_domain::session::catalog::SessionSummary::from(&value));
    opening: Option<WireOpeningSnapshot> => |value| Ok(value.as_ref().map(|opening| WireOpeningSnapshot {
        incarnation: opening.incarnation, history_loading: opening.history_loading,
        history_error: opening.history_error.as_ref().map(WireBackendError::from), source_revision: opening.source_revision,
    })), |value| Ok(value.map(|opening| octarium_api::snapshots::OpeningSnapshot {
        incarnation: opening.incarnation, history_loading: opening.history_loading,
        history_error: opening.history_error.map(|error| error.to_api()), source_revision: opening.source_revision,
    }));
    generation: Option<u64> => |value| Ok(*value), |value| Ok(value);
    input_capabilities: Option<WireInputCapabilities> => |value| Ok(value.as_ref().map(Into::into)), |value| Ok(value.map(Into::into));
    permissions: Vec<WirePermissionRequest> => |value| Ok(value.iter().map(WirePermissionRequest::from).collect()),
        |value| value.into_iter().map(octarium_domain::session::permission::PermissionRequest::try_from).collect();
    permission_timeout: Option<(u64, String)> => |value| Ok(value.clone()), |value| Ok(value);
    commands: Option<WireSessionCommandInventory> => |value| Ok(value.as_ref().map(|inventory| WireSessionCommandInventory {
        version: inventory.version, commands: inventory.commands.iter().map(WireSessionCommand::from).collect(),
    })), |value| Ok(value.map(|inventory| octarium_api::snapshots::SessionCommandInventory::new(
        inventory.version, inventory.commands.into_iter().map(octarium_api::queries::SessionCommand::from).collect(),
    )));
    transition_prepared: bool => |value| Ok(*value), |value| Ok(value);
    extension_request_version: Option<u64> => |value| Ok(value.map(|version| version.get())),
        |value| value.map(|sequence| std::num::NonZeroU64::new(sequence).map(octarium_api::identity::ExtensionRequestVersion::new)
            .ok_or_else(|| WireBackendError::invalid("extension request version must be non-zero"))).transpose();
    editor_text: Option<WireEditorTextObservation> => |value| Ok(value.as_ref().map(|editor| WireEditorTextObservation {
        lease: WireRuntimeLease::from(&editor.lease), version: editor.version.get(), text: editor.text.clone(),
    })), |value| value.map(|editor| Ok(octarium_api::snapshots::EditorTextObservation {
        lease: editor.lease.to_api()?, version: octarium_api::identity::EditorTextVersion::new(std::num::NonZeroU64::new(editor.version)
            .ok_or_else(|| WireBackendError::invalid("editor version must be non-zero"))?), text: editor.text,
    })).transpose();
    reading_window: Option<super::WireReadingWindow> => |value| Ok(value.map(Into::into)), |value| Ok(value.map(Into::into));
    read_state: WireSessionReadState => |value| Ok(WireSessionReadState::from(value)),
        |value| value.try_into();
    revision: u64 => |value| Ok(*value), |value| Ok(value);
    runtime: WireRuntimeState => |value| Ok(WireRuntimeState::from(value)), |value| Ok(octarium_domain::RuntimeState::from(&value));
    queue: Vec<WireQueueItemSnapshot> => |value| value.iter().map(WireQueueItemSnapshot::try_from).collect(),
        |value| value.into_iter().map(octarium_api::snapshots::QueueItemSnapshot::try_from).collect();
    queue_state: Option<WireQueueState> => |value| Ok(value.map(WireQueueState::from)), |value| Ok(value.map(Into::into));
}

mod stream_delta;
pub use stream_delta::{WireStreamAppend, WireStreamAppendKind, WireStreamDelta};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireSessionUpdate {
    pub key: WireSessionKey,
    pub base_revision: u64,
    pub fields: WireSessionFieldsUpdate,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settings: Option<WireSettingsUpdate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcript: Option<WireTranscriptSnapshot>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation: Option<WireConversationPatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_delta: Option<WireStreamDelta>,
}

impl WireSessionUpdate {
    pub fn between_with_stream_delta(
        before: &SessionSnapshot,
        after: &SessionSnapshot,
        base_revision: u64,
        delivered_revision: Option<u64>,
    ) -> Result<Self, WireBackendError> {
        if before.key != after.key {
            return Err(WireBackendError::invalid("session update changes identity"));
        }
        let stream_delta = delivered_revision
            .filter(|&revision| revision > base_revision)
            .and_then(|revision| WireStreamDelta::between(before, after, revision));
        let conversation = if before.conversation != after.conversation {
            Some(match &stream_delta {
                Some(_) => WireConversationPatch::between_without_streaming(
                    &before.conversation,
                    &after.conversation,
                )?,
                None => WireConversationPatch::between(&before.conversation, &after.conversation)?,
            })
        } else {
            None
        };
        Ok(Self {
            key: WireSessionKey::from(&after.key),
            base_revision,
            fields: WireSessionFieldsUpdate::between(before, after)?,
            settings: (before.settings != after.settings).then(|| {
                WireSettingsUpdate::between(
                    &WireSettingsSnapshot::from(&before.settings),
                    &WireSettingsSnapshot::from(&after.settings),
                )
            }),
            transcript: (before.transcript != after.transcript).then(|| after.transcript.clone()),
            conversation,
            stream_delta,
        })
    }
    /// Check both ends of the delivered revision interval before applying any fields.
    pub fn matches_delivery(&self, base: u64, revision: u64) -> bool {
        self.base_revision == base
            && revision > base
            && self
                .stream_delta
                .as_ref()
                .is_none_or(|delta| delta.revision == revision)
    }

    /// Validate and construct off to the side: a malformed patch cannot partially
    /// mutate the published cache or advance its cursor.
    pub fn apply(self, before: &SessionSnapshot) -> Result<SessionSnapshot, WireBackendError> {
        if self.key != WireSessionKey::from(&before.key) {
            return Err(WireBackendError::invalid(
                "session update has no matching baseline",
            ));
        }
        let mut next = before.clone();
        self.fields.apply(&mut next)?;
        if let Some(update) = self.settings {
            let mut settings = WireSettingsSnapshot::from(&before.settings);
            update.apply(&mut settings)?;
            next.settings = settings.to_api()?;
        }
        next.transcript = self.transcript.unwrap_or_else(|| before.transcript.clone());
        if self.stream_delta.is_some()
            && self
                .conversation
                .as_ref()
                .is_some_and(WireConversationPatch::replaces_streaming)
        {
            return Err(WireBackendError::invalid(
                "stream append conflicts with streaming replacement",
            ));
        }
        next.conversation = match self.conversation {
            Some(conversation) => conversation.apply(&before.conversation)?,
            None => before.conversation.clone(),
        };
        if let Some(delta) = self.stream_delta {
            delta.apply(before, &mut next)?;
        }
        Ok(next)
    }
}

#[cfg(test)]
mod tests;
