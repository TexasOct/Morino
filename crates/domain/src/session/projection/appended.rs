//! Committed entry observations share projection, but not history receipt authority.
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fmt::{Error, Write},
    sync::Arc,
};

use super::{
    super::reading::SlotId, ConversationPhase, ConversationState, HistoryEffect, MessageVisibility,
    NormalizedMessage, SessionEntry, SessionEntryKind, TimelineItem, TimelineSource,
};

/// Confirmed and provisional rows share exact source identities. Content-only
/// matching remains limited to the existing history-to-live reconciliation.
pub(super) fn same_projection(history: &TimelineItem, candidate: &TimelineItem) -> bool {
    let same_id = |left: Option<&str>, right: Option<&str>| left.is_some() && left == right;
    match (history, candidate) {
        (TimelineItem::HistoryMessage(left), TimelineItem::HistoryMessage(right)) => same_id(
            left.source_entry_id.as_deref(),
            right.source_entry_id.as_deref(),
        ),
        (TimelineItem::Compaction(left), TimelineItem::Compaction(right)) => {
            left.id == right.id || same_id(left.producer_id(), right.producer_id())
        }
        (TimelineItem::Unknown(left), TimelineItem::Unknown(right)) => same_id(
            left.source_entry_id.as_deref(),
            right.source_entry_id.as_deref(),
        ),
        (TimelineItem::Marker(left), TimelineItem::Marker(right))
            if left.source == TimelineSource::History
                && right.source == TimelineSource::History =>
        {
            left.id == right.id
        }
        _ => history.replaces_live_projection(candidate),
    }
}

/// Native IDs whose pending observation this response contradicts.
///
/// One receipt can carry both an exact row and a stale decoration of the same
/// native ID. Retaining the pending observation for the whole response stops
/// the exact row from retiring it before the ambiguity is visible.
pub(super) fn conflicting_pending_ids<'a>(
    pending: &'a [SessionEntry],
    incoming: &[SessionEntry],
) -> HashSet<&'a str> {
    if pending.is_empty() {
        return HashSet::new();
    }
    let pending_by_id = pending
        .iter()
        .filter_map(|entry| {
            let id = entry
                .meta
                .id
                .as_deref()
                .filter(|id| !id.trim().is_empty())?;
            Some((id, (id, entry)))
        })
        .collect::<HashMap<_, _>>();
    let mut conflicts = HashSet::new();
    for entry in incoming {
        let Some(id) = entry.meta.id.as_deref() else {
            continue;
        };
        let Some((pending_id, observed)) = pending_by_id.get(id).copied() else {
            continue;
        };
        if !confirms_pending(observed, entry) {
            conflicts.insert(pending_id);
        }
    }
    conflicts
}

/// Exact confirmation ignores only the outer envelope bytes and the derived
/// canonical class. A typed message carries its whole payload, including its
/// own raw value, so it needs no outer-envelope equality. Every other kind may
/// not carry the whole payload and keeps the existing exact comparison.
fn confirms_pending(pending: &SessionEntry, incoming: &SessionEntry) -> bool {
    let same_identity = pending.meta.id == incoming.meta.id
        && pending.meta.parent_id == incoming.meta.parent_id
        && pending.meta.timestamp == incoming.meta.timestamp;
    if !same_identity {
        return false;
    }
    match (&pending.kind, &incoming.kind) {
        (SessionEntryKind::Message(_), SessionEntryKind::Message(_)) => {
            pending.kind == incoming.kind
        }
        _ => pending.same_unclassified(incoming),
    }
}

pub(super) fn belongs_to_pending(item: &TimelineItem, pending: &[SessionEntry]) -> bool {
    pending.iter().any(|entry| {
        let Some(id) = entry.meta.id.as_ref() else {
            return false;
        };
        match item {
            TimelineItem::HistoryMessage(message) => message.source_entry_id.as_ref() == Some(id),
            TimelineItem::Unknown(item) => item.source_entry_id.as_ref() == Some(id),
            TimelineItem::Compaction(item) => item.producer_id() == Some(id.as_str()),
            TimelineItem::Marker(marker) if marker.source == TimelineSource::History => {
                match &entry.kind {
                    SessionEntryKind::ModelChange { .. } => marker.id == format!("{id}:model"),
                    SessionEntryKind::ThinkingLevelChange { .. } => {
                        marker.id == format!("{id}:thinking")
                    }
                    SessionEntryKind::Message(message)
                    | SessionEntryKind::CustomMessage(message)
                    | SessionEntryKind::Compaction(message)
                    | SessionEntryKind::BranchSummary(message) => {
                        message.detached_custom.as_ref().is_some_and(|snapshots| {
                            snapshots
                                .iter()
                                .any(|snapshot| marker.id == format!("{id}:{}", snapshot.key()))
                        })
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    })
}

impl ConversationState {
    /// The producer can omit ordinary entries from this event stream. Keep the
    /// observation without advancing the last confirmed append cursor or leaf.
    pub fn apply_appended_entry(&mut self, entry: SessionEntry) -> Vec<HistoryEffect> {
        if let Some(id) = entry.meta.id.as_deref().filter(|id| !id.trim().is_empty())
            && self.reading_layers.contains_entry_id(id)
        {
            self.apply_history_entry_update(entry);
            return Vec::new();
        }
        let previous_order = self.capture_timeline_order();
        let durations = self.take_work_boundaries();
        let start = self.timeline.len();
        let mut effects = Vec::new();
        self.project_appended_entry(entry, &mut effects, true);
        self.reconcile_history_tail(start, false);
        self.restore_work_boundaries(durations);
        self.restore_timeline_order(&previous_order);
        effects
    }

    /// Replace a visible committed message by exact retained source identity.
    /// This is not an append receipt: it never moves the confirmed cursor/leaf,
    /// creates a new row, or changes the message's role/invocation identity.
    pub fn apply_history_entry_update(&mut self, mut entry: SessionEntry) -> bool {
        let Some(id) = entry.meta.id.as_deref().filter(|id| !id.trim().is_empty()) else {
            return false;
        };
        let SessionEntryKind::Message(message) = &entry.kind else {
            return false;
        };
        if message.source_entry_id.as_deref() != Some(id)
            || message.visibility != MessageVisibility::Visible
            || message.detached_custom.is_some()
            || message.detached_tool.is_some()
            || !matches!(
                message.role,
                super::MessageRole::User
                    | super::MessageRole::Assistant
                    | super::MessageRole::ToolResult
            )
        {
            return false;
        }
        let Some(meta_index) = self
            .history_entries
            .iter()
            .position(|meta| meta.id.as_deref() == Some(id))
        else {
            // An adapter can publish a replacement before the correlated
            // bootstrap read installs its original row. Retain bounded evidence,
            // but do not create a row or advance any cursor on that authority.
            return self.retain_history_update(entry);
        };
        if self.history_entries[meta_index].parent_id != entry.meta.parent_id {
            return false;
        }
        let previous = self.timeline.iter().find_map(|item| match item {
            TimelineItem::HistoryMessage(previous)
                if previous.source_entry_id.as_deref() == Some(id) =>
            {
                Some(previous)
            }
            _ => None,
        });
        let Some(previous) = previous else {
            return false;
        };
        if message.source_entry_id.as_deref() != Some(id)
            || message.visibility != MessageVisibility::Visible
            || previous.visibility != message.visibility
            || previous.role != message.role
            || previous.producer_message_id != message.producer_message_id
            || previous.tool_call_id != message.tool_call_id
            || previous.tool_name != message.tool_name
            || message.detached_custom.is_some()
            || message.detached_tool.is_some()
            || !matches!(
                message.role,
                super::MessageRole::User
                    | super::MessageRole::Assistant
                    | super::MessageRole::ToolResult
            )
        {
            return false;
        }
        if self.history_entries[meta_index].same_source(&entry.meta) && previous == message {
            return false;
        }
        if !self.retain_history_update(entry.clone()) {
            return false;
        }
        let entry_id = id.to_owned();
        entry.meta.canonical_kind = entry.kind.canonical_kind();
        self.history_entries[meta_index] = entry.meta.clone();
        if let Some(pending) = self
            .pending_appended_entries
            .iter_mut()
            .find(|pending| pending.meta.id == entry.meta.id)
        {
            *pending = entry.clone();
        }
        let previous_order = self.capture_timeline_order();
        let durations = self.take_work_boundaries();
        let start = self.timeline.len();
        self.apply_history_entry(entry, &mut Vec::new(), false);
        self.reconcile_history_tail(start, false);
        self.restore_work_boundaries(durations);
        self.restore_timeline_order(&previous_order);
        if self
            .timeline
            .iter()
            .any(|item| matches!(item, TimelineItem::Message(_)))
            && let Some(updated_idx) = self.timeline.iter().position(|item| {
                matches!(item, TimelineItem::HistoryMessage(msg) if msg.source_entry_id.as_deref() == Some(entry_id.as_str()))
            })
        {
            let updated_item = self.timeline[updated_idx].clone();
            if let TimelineItem::HistoryMessage(updated_msg) = &updated_item {
                let updated_seq = updated_msg.observation_sequence;
                let producer = updated_msg
                    .producer_message_id
                    .as_deref()
                    .filter(|id| !id.trim().is_empty());
                self.retain_timeline(|candidate| match candidate {
                    TimelineItem::Message(live) => {
                        if updated_item.replaces_live_projection(candidate) {
                            return false;
                        }
                        let same_producer = producer.is_some()
                            && live.producer_message_id.as_deref() == producer
                            && live.role == updated_msg.role
                            && live.tool_call_id == updated_msg.tool_call_id
                            && live.tool_name == updated_msg.tool_name;
                        !(same_producer
                            && updated_seq.is_some()
                            && live.observation_sequence == updated_seq)
                    }
                    _ => true,
                });
            }
        }
        true
    }

    fn retain_history_update(&mut self, entry: SessionEntry) -> bool {
        const LIMIT: usize = 8 * 1024 * 1024;
        struct Bytes(usize);
        impl Write for Bytes {
            fn write_str(&mut self, value: &str) -> std::fmt::Result {
                self.0 = self.0.saturating_add(value.len());
                if self.0 > LIMIT { Err(Error) } else { Ok(()) }
            }
        }
        let existing = self
            .pending_history_updates
            .iter()
            .position(|pending| pending.meta.id == entry.meta.id);
        if existing.is_none() && self.pending_history_updates.len() >= 4096 {
            return false;
        }
        let mut bytes = Bytes(0);
        for pending in self
            .pending_history_updates
            .iter()
            .filter(|pending| pending.meta.id != entry.meta.id)
            .chain(std::iter::once(&entry))
        {
            if std::fmt::write(&mut bytes, format_args!("{pending:?}")).is_err() {
                return false;
            }
        }
        if let Some(index) = existing {
            if self.pending_history_updates[index].same_unclassified(&entry) {
                return false;
            }
            self.pending_history_updates[index] = entry;
        } else {
            self.pending_history_updates.push(entry);
        }
        true
    }

    pub(super) fn project_appended_entry(
        &mut self,
        entry: SessionEntry,
        effects: &mut Vec<HistoryEffect>,
        stamp_live_user: bool,
    ) {
        let Some(id) = entry.meta.id.as_ref().filter(|id| !id.trim().is_empty()) else {
            return;
        };
        if self.reading_layers.contains_entry_id(id) {
            return;
        }
        self.history_entries.push(entry.meta.clone());
        self.pending_appended_entries.push(entry.clone());
        self.reading_layers
            .live
            .upsert_slot(SlotId::new(format!("entry:{id}")), Some(id.clone()));
        let start = self.timeline.len();
        self.apply_history_entry(entry, effects, true);
        self.stamp_timeline_tail(start);
        // A visible user prompt appended after AgentEnd or during an active
        // observed turn belongs to the current live observation order; stamp
        // its sequence so it cannot become an unsequenced boundary ahead of
        // earlier live previews or tool rows.
        let live_observation_active = stamp_live_user
            && ((self.work_end_sequence.is_some() && start > 0)
                || self.streaming.is_some()
                || !self.suspended_streams.is_empty()
                || self.work_started_at.is_some()
                || self.next_observation_sequence > 0
                || matches!(
                    self.phase,
                    ConversationPhase::Streaming
                        | ConversationPhase::WaitingForInput
                        | ConversationPhase::Compacting
                        | ConversationPhase::Retrying
                ));
        if live_observation_active {
            for index in start..self.timeline.len() {
                if self.timeline_sequences[index].is_none()
                    && matches!(
                        &self.timeline[index],
                        TimelineItem::HistoryMessage(msg)
                            if msg.role == super::MessageRole::User
                                && msg.visibility == MessageVisibility::Visible
                    )
                {
                    self.timeline_sequences[index] = self.next_sequence();
                }
            }
        }
    }

    /// Remove provisional metadata, keeping timeline positions as reconciliation
    /// anchors. The response re-registers entries in authoritative append order.
    pub(super) fn take_appended_entries(&mut self) -> Vec<SessionEntry> {
        let pending = std::mem::take(&mut self.pending_appended_entries);
        if pending.is_empty() {
            return pending;
        }
        let ids = pending
            .iter()
            .filter_map(|entry| entry.meta.id.as_deref())
            .collect::<HashSet<_>>();
        let owned_ids: HashSet<String> = ids.iter().map(|id| (*id).to_owned()).collect();

        self.history_entries
            .retain(|meta| !meta.id.as_deref().is_some_and(|id| ids.contains(id)));
        self.reading_layers.live.settle_entry_ids(&owned_ids);
        for entry in &pending {
            if let Some(index) =
                self.hidden_history_entries
                    .iter()
                    .position(|raw| match &entry.kind {
                        SessionEntryKind::Message(message)
                        | SessionEntryKind::CustomMessage(message)
                        | SessionEntryKind::BranchSummary(message)
                        | SessionEntryKind::Compaction(message) => raw == &message.raw,
                        _ => raw == &entry.meta.raw,
                    })
            {
                Arc::make_mut(&mut self.hidden_history_entries).remove(index);
            }
        }
        pending
    }

    pub(super) fn reconcile_hidden_live_message(&mut self, history: &NormalizedMessage) {
        if history.visibility != MessageVisibility::Hidden {
            return;
        }
        let history = TimelineItem::HistoryMessage(history.clone());
        if let Some(index) = self
            .hidden_live_messages
            .iter()
            .position(|live| history.replaces_live_projection(&TimelineItem::Message(live.clone())))
        {
            self.hidden_live_messages.remove(index);
        }
    }

    pub(super) fn reconcile_history_tail(&mut self, start: usize, full: bool) {
        self.timeline_sequences.resize(self.timeline.len(), None);
        let sequences = self.timeline_sequences.drain(start..).collect::<Vec<_>>();
        let mut history_items = self
            .timeline
            .drain(start..)
            .zip(sequences)
            .collect::<VecDeque<_>>();
        let mut floor = 0;
        while let Some((mut history_item, mut sequence)) = history_items.pop_front() {
            // A response owns append order even when provisional observations
            // were delivered out of order. Move an earlier exact-ID anchor,
            // rather than leaving it behind and inserting a second row.
            if let Some(index) = self.timeline[..floor].iter().position(|candidate| {
                same_projection(&history_item, candidate) && candidate.is_history_derived()
            }) {
                Self::inherit_message_order(&mut history_item, &self.timeline[index]);
                sequence = self.timeline_sequences.remove(index).or(sequence);
                self.timeline.remove(index);
                floor -= 1;
                self.timeline.insert(floor, history_item);
                self.timeline_sequences.insert(floor, sequence);
                floor += 1;
                continue;
            }
            if let Some(index) =
                self.timeline
                    .iter()
                    .enumerate()
                    .skip(floor)
                    .find_map(|(index, candidate)| {
                        same_projection(&history_item, candidate).then_some(index)
                    })
            {
                // Replace in place: unrelated live rows between confirmed entries
                // must not be pushed past the whole history batch.
                Self::inherit_message_order(&mut history_item, &self.timeline[index]);
                self.timeline[index] = history_item;
                self.timeline_sequences[index] = self.timeline_sequences[index].or(sequence);
                floor = index + 1;
            } else {
                let insertion = self
                    .timeline
                    .iter()
                    .enumerate()
                    .skip(floor)
                    .find_map(|(index, candidate)| {
                        history_items
                            .iter()
                            .any(|(next, _)| same_projection(next, candidate))
                            .then_some(index)
                    })
                    .unwrap_or(if full { floor } else { self.timeline.len() });
                self.timeline.insert(insertion, history_item);
                self.timeline_sequences.insert(insertion, sequence);
                floor = insertion + 1;
            }
        }
    }
}
