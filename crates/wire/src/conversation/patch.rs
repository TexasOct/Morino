//! Conversation-local replacements. Unchanged fields are absent; the timeline
//! may extend its delivered tail only with an exact entry identity and sequence.
//!
//! Full snapshots remain the bootstrap/resync contract. A patch is valid only
//! against its exact delivered cursor; it is never an alternate bootstrap.
use std::{collections::BTreeSet, time::Instant};

use octarium_domain::session::projection::ConversationSnapshot;
use serde::{Deserialize, Serialize};

use super::{
    WireActivityItem, WireConversationPhase, WireEntryMetadata, WireExtensionRequest,
    WireExtensionWidgetState, WireHookRetention, WireNormalizedMessage, WireObservedToolTiming,
    WireSessionEntry, WireSessionPlan, WireStreamingMessage, WireTimelineItem, WireUsageSnapshot,
    WireWorkCompletion,
    subagents::{WireRetainedObservation, WireSessionLiveness, WireSubagentSnapshot},
};
use crate::{
    clock::{WireElapsedMs, WireRemainingMs},
    error::WireBackendError,
};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "change", content = "value", rename_all = "snake_case")]
pub enum WireConversationFieldUpdate<T> {
    #[default]
    Unchanged,
    Set(T),
}
impl<T> WireConversationFieldUpdate<T> {
    fn is_unchanged(&self) -> bool {
        matches!(self, Self::Unchanged)
    }
}

/// Exact identity of the last delivered timeline entry. Only a non-empty
/// native source entry identity proves an append; local array positions,
/// producer IDs, hook IDs and marker IDs do not.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum WireTimelineEntryIdentity {
    /// Non-empty native source entry identity (`source_entry_id`).
    SourceEntry(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireTimelineAnchor {
    pub identity: WireTimelineEntryIdentity,
    pub sequence: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireTimelineAppendEntry {
    pub item: WireTimelineItem,
    pub sequence: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireTimelineAppend {
    pub after: WireTimelineAnchor,
    pub entries: Vec<WireTimelineAppendEntry>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireTimelineSnapshot {
    pub entries: Vec<WireTimelineItem>,
    pub sequences: Vec<Option<u64>>,
}

impl From<&ConversationSnapshot> for WireTimelineSnapshot {
    fn from(value: &ConversationSnapshot) -> Self {
        Self {
            entries: value.timeline.clone(),
            sequences: value.timeline_sequences.clone(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "change", content = "value", rename_all = "snake_case")]
pub enum WireTimelinePatch {
    #[default]
    Unchanged,
    Append(WireTimelineAppend),
    Replace(WireTimelineSnapshot),
}

impl WireTimelinePatch {
    fn is_unchanged(&self) -> bool {
        matches!(self, Self::Unchanged)
    }

    fn between(
        before: &ConversationSnapshot,
        after: &ConversationSnapshot,
    ) -> Result<Self, WireBackendError> {
        if before.timeline == after.timeline
            && before.timeline_sequences == after.timeline_sequences
        {
            return Ok(Self::Unchanged);
        }
        if let Some(append) = Self::append(before, after) {
            return Ok(Self::Append(append));
        }
        Ok(Self::Replace(WireTimelineSnapshot::from(after)))
    }

    /// Append only when the delivered timeline is an exact non-empty prefix of
    /// the next one, the delivered tail has an exact identity and sequence, and
    /// every appended record is independently identifiable and unique.
    fn append(
        before: &ConversationSnapshot,
        after: &ConversationSnapshot,
    ) -> Option<WireTimelineAppend> {
        if before.timeline.is_empty()
            || after.timeline.len() <= before.timeline.len()
            || before.timeline_sequences.len() != before.timeline.len()
            || after.timeline_sequences.len() != after.timeline.len()
        {
            return None;
        }
        let prefix = before.timeline.len();
        if after.timeline[..prefix] != before.timeline[..]
            || after.timeline_sequences[..prefix] != before.timeline_sequences[..]
        {
            return None;
        }

        let sequence = (*before.timeline_sequences.last()?)?;
        let identity = wire_timeline_identity(before.timeline.last()?)?;
        let entries = after.timeline[prefix..]
            .iter()
            .zip(&after.timeline_sequences[prefix..])
            .map(|(item, sequence)| WireTimelineAppendEntry {
                item: item.clone(),
                sequence: *sequence,
            })
            .collect::<Vec<_>>();
        let mut seen = baseline_identities(before).ok()?;
        seen.insert(identity.clone());
        validate_append_entries(&entries, sequence, &mut seen).ok()?;
        Some(WireTimelineAppend {
            after: WireTimelineAnchor { identity, sequence },
            entries,
        })
    }

    fn apply(self, value: &mut ConversationSnapshot) -> Result<(), WireBackendError> {
        match self {
            Self::Unchanged => Ok(()),
            Self::Replace(snapshot) => {
                value.timeline = snapshot.entries;
                value.timeline_sequences = snapshot.sequences;
                Ok(())
            }
            Self::Append(append) => append.apply(value),
        }
    }
}

impl WireTimelineAppend {
    /// Validate the complete anchor and append all records, or mutate nothing.
    fn apply(self, value: &mut ConversationSnapshot) -> Result<(), WireBackendError> {
        let base_sequence = value
            .timeline_sequences
            .last()
            .copied()
            .flatten()
            .ok_or_else(|| WireBackendError::invalid("timeline append has no baseline sequence"))?;
        if value.timeline_sequences.len() != value.timeline.len() {
            return Err(WireBackendError::invalid(
                "timeline append baseline has inconsistent sequences",
            ));
        }
        let base = value
            .timeline
            .last()
            .ok_or_else(|| WireBackendError::invalid("timeline append has no baseline entry"))?;
        let base_identity = wire_timeline_identity(base)
            .ok_or_else(|| WireBackendError::invalid("timeline append baseline has no identity"))?;
        if self.after.identity != base_identity || self.after.sequence != base_sequence {
            return Err(WireBackendError::invalid(
                "timeline append does not match the delivered baseline tail",
            ));
        }
        let mut seen = baseline_identities(value)?;
        seen.insert(base_identity);
        validate_append_entries(&self.entries, base_sequence, &mut seen)?;

        value
            .timeline
            .extend(self.entries.iter().map(|entry| entry.item.clone()));
        value
            .timeline_sequences
            .extend(self.entries.into_iter().map(|entry| entry.sequence));
        Ok(())
    }
}

/// Append entries need a non-empty native identity and a strictly increasing
/// sequence after the delivered tail. The caller supplies every identity
/// already present in the baseline, so validation is complete before mutation.
fn validate_append_entries(
    entries: &[WireTimelineAppendEntry],
    base_sequence: u64,
    seen: &mut BTreeSet<WireTimelineEntryIdentity>,
) -> Result<(), WireBackendError> {
    if entries.is_empty() {
        return Err(WireBackendError::invalid(
            "timeline append must add at least one entry",
        ));
    }
    let mut previous = base_sequence;
    for entry in entries {
        let sequence = entry
            .sequence
            .ok_or_else(|| WireBackendError::invalid("timeline append entry has no sequence"))?;
        if sequence <= previous {
            return Err(WireBackendError::invalid(
                "timeline append sequences are not strictly increasing",
            ));
        }
        previous = sequence;
        let identity = wire_timeline_identity(&entry.item).ok_or_else(|| {
            WireBackendError::invalid("timeline append entry has no native source identity")
        })?;
        if !seen.insert(identity) {
            return Err(WireBackendError::invalid(
                "timeline append entries are not unique",
            ));
        }
    }
    Ok(())
}

fn timeline_identities(
    value: &ConversationSnapshot,
) -> impl Iterator<Item = WireTimelineEntryIdentity> + '_ {
    value.timeline.iter().filter_map(wire_timeline_identity)
}

/// A baseline with duplicate native identities cannot be extended safely: an
/// append would make the exact tail ambiguous. Unknown/no-identity items stay
/// valid and are skipped, just as they cannot anchor an append.
fn baseline_identities(
    value: &ConversationSnapshot,
) -> Result<BTreeSet<WireTimelineEntryIdentity>, WireBackendError> {
    let mut seen = BTreeSet::new();
    for identity in timeline_identities(value) {
        if !seen.insert(identity) {
            return Err(WireBackendError::invalid(
                "timeline baseline has duplicate source identities",
            ));
        }
    }
    Ok(seen)
}

fn wire_timeline_identity(item: &WireTimelineItem) -> Option<WireTimelineEntryIdentity> {
    match item {
        WireTimelineItem::Message(message) | WireTimelineItem::HistoryMessage(message) => {
            source_entry_identity(&message.source_entry_id)
        }
        WireTimelineItem::Compaction(item) => source_entry_identity(&item.source_entry_id)
            .or_else(|| source_entry_identity(&item.summary.as_ref()?.source_entry_id)),
        WireTimelineItem::Unknown(item) => source_entry_identity(&item.source_entry_id),
        WireTimelineItem::Hook(_)
        | WireTimelineItem::Marker(_)
        | WireTimelineItem::WorkDuration(..)
        | WireTimelineItem::HookRetention(_)
        | WireTimelineItem::Notification { .. }
        | WireTimelineItem::Diagnostic { .. } => None,
    }
}

fn source_entry_identity(source_entry_id: &Option<String>) -> Option<WireTimelineEntryIdentity> {
    source_entry_id
        .as_ref()
        .filter(|identity| !identity.is_empty())
        .cloned()
        .map(WireTimelineEntryIdentity::SourceEntry)
}

macro_rules! conversation_field_ref {
    ($value:ident, $field:ident) => {
        &$value.$field
    };
    ($value:ident, $field:ident as $source:ident) => {
        &$value.$source
    };
}

macro_rules! conversation_field_mut {
    ($value:ident, $field:ident) => {
        &mut $value.$field
    };
    ($value:ident, $field:ident as $source:ident) => {
        &mut $value.$source
    };
}

macro_rules! conversation_fields {
    ($($field:ident $(as $source:ident)? : $wire:ty => |$encoded:ident| $encode:expr, |$decoded:ident| $decode:expr;)*) => {
        #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
        pub struct WireConversationFieldsUpdate {
            $(#[serde(
                default,
                skip_serializing_if = "WireConversationFieldUpdate::is_unchanged"
            )]
            pub $field: WireConversationFieldUpdate<$wire>,)*
        }
        impl WireConversationFieldsUpdate {
            fn is_unchanged(&self) -> bool {
                true $(&& self.$field.is_unchanged())*
            }
            fn between(
                before: &ConversationSnapshot,
                after: &ConversationSnapshot,
            ) -> Result<Self, WireBackendError> {
                Ok(Self { $($field: if conversation_field_ref!(before, $field $(as $source)?)
                    == conversation_field_ref!(after, $field $(as $source)?)
                {
                    WireConversationFieldUpdate::Unchanged
                } else {
                    let $encoded = conversation_field_ref!(after, $field $(as $source)?);
                    let converted: Result<$wire, WireBackendError> = $encode;
                    WireConversationFieldUpdate::Set(converted?)
                },)* })
            }
            fn apply(self, next: &mut ConversationSnapshot) -> Result<(), WireBackendError> {
                $(if let WireConversationFieldUpdate::Set($decoded) = self.$field {
                    let converted: Result<_, WireBackendError> = $decode;
                    *conversation_field_mut!(next, $field $(as $source)?) = converted?;
                })*
                Ok(())
            }
        }
    };
}

conversation_fields! {
    work_completion: Option<WireWorkCompletion>
        => |value| Ok(*value),
        |value| Ok(value);
    suspended_streams: Vec<WireStreamingMessage>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    hook_retention: Option<WireHookRetention>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    plan: Option<WireSessionPlan>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    work_elapsed_ms as work_started_at: Option<WireElapsedMs>
        => |value| Ok(value.map(|started_at| WireElapsedMs::elapsed_since(started_at, Instant::now()))),
        |value| value.map(|elapsed| elapsed.started_at(Instant::now())).transpose();
    streaming: Option<WireStreamingMessage>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    streaming_hidden: bool
        => |value| Ok(*value),
        |value| Ok(value);
    steering_queue: Vec<String>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    follow_up_queue: Vec<String>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    activities: std::collections::BTreeMap<String, WireActivityItem>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    tool_timings: std::collections::BTreeMap<String, WireObservedToolTiming>
        => |value| Ok(value.iter().map(|(key, timing)| (key.clone(), WireObservedToolTiming {
            tool_name: timing.tool_name.clone(),
            timing: (&timing.timing).into(),
        })).collect()),
        |value| value.into_iter().map(|(key, timing)| Ok((key, timing.to_domain(Instant::now())?)))
            .collect::<Result<_, WireBackendError>>();
    pending_extension_request: Option<WireExtensionRequest>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    extension_deadline_remaining_ms as pending_extension_deadline: Option<WireRemainingMs>
        => |value| Ok(value.map(|deadline| WireRemainingMs::until(deadline, Instant::now()))),
        |value| value.map(|remaining| remaining.deadline(Instant::now())).transpose();
    extension_statuses: std::collections::BTreeMap<String, String>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    extension_widgets: std::collections::BTreeMap<String, WireExtensionWidgetState>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    subagents: Option<WireSubagentSnapshot>
        => |value| Ok(value.as_ref().map(Into::into)),
        |value| Ok(value.map(Into::into));
    subagent_observation: WireRetainedObservation
        => |value| Ok((value).into()),
        |value| Ok((&value).into());
    subagent_protocol_error: Option<String>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    session_liveness: Option<WireSessionLiveness>
        => |value| Ok(value.as_ref().map(Into::into)),
        |value| Ok(value.as_ref().map(Into::into));
    subagent_status_uncertain: bool
        => |value| Ok(*value),
        |value| Ok(value);
    extension_title: Option<String>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    phase: WireConversationPhase
        => |value| Ok(value.clone()),
        |value| Ok(value);
    last_entry_id: Option<String>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    leaf_id: Option<String>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    current_provider: Option<String>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    current_model: Option<String>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    current_thinking_level: Option<String>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    context_tokens: Option<u64>
        => |value| Ok(*value),
        |value| Ok(value);
    usage: Option<WireUsageSnapshot>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    history_entries: Vec<WireEntryMetadata>
        => |value| Ok(value.iter().map(WireEntryMetadata::from).collect()),
        |value| Ok(value.into_iter().map(Into::into).collect());
    hidden_history_entries: Vec<octarium_domain::session::history::HistoryRaw>
        => |value| Ok(value.to_vec()),
        |value| Ok(value.into());
    hidden_live_messages: Vec<WireNormalizedMessage>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    pending_appended_entries: Vec<WireSessionEntry>
        => |value| Ok(value.iter().map(Into::into).collect()),
        |value| Ok(value.into_iter().map(Into::into).collect());
    pending_history_updates: Vec<WireSessionEntry>
        => |value| Ok(value.iter().map(Into::into).collect()),
        |value| Ok(value.into_iter().map(Into::into).collect());
    observation_watermark: u64
        => |value| Ok(*value),
        |value| Ok(value);
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WireConversationPatch {
    #[serde(default, skip_serializing_if = "WireTimelinePatch::is_unchanged")]
    pub timeline: WireTimelinePatch,
    #[serde(
        default,
        skip_serializing_if = "WireConversationFieldsUpdate::is_unchanged"
    )]
    pub fields: WireConversationFieldsUpdate,
}

impl WireConversationPatch {
    pub(crate) fn between(
        before: &ConversationSnapshot,
        after: &ConversationSnapshot,
    ) -> Result<Self, WireBackendError> {
        Ok(Self {
            timeline: WireTimelinePatch::between(before, after)?,
            fields: WireConversationFieldsUpdate::between(before, after)?,
        })
    }

    pub(crate) fn between_without_streaming(
        before: &ConversationSnapshot,
        after: &ConversationSnapshot,
    ) -> Result<Self, WireBackendError> {
        // Streaming blocks are shared. Do not serialize the full draft merely
        // to throw it away when an exact suffix is available.
        let mut comparable = after.clone();
        comparable.streaming = before.streaming.clone();
        Self::between(before, &comparable)
    }

    pub(crate) fn replaces_streaming(&self) -> bool {
        !self.fields.streaming.is_unchanged()
    }

    /// Validate and construct off to the side: a malformed patch leaves the
    /// caller's baseline untouched.
    pub(crate) fn apply(
        self,
        before: &ConversationSnapshot,
    ) -> Result<ConversationSnapshot, WireBackendError> {
        let mut next = before.clone();
        self.fields.apply(&mut next)?;
        self.timeline.apply(&mut next)?;
        Ok(next)
    }
}

#[cfg(test)]
mod tests;
