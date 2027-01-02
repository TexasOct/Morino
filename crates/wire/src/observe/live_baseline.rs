//! Incremental `LiveBaseline` recovery for active `SessionDetail` streams.
//!
//! When a client reconnects (or recovers from a resync) while retaining a
//! normalized `SessionSnapshot` from the same opening and durable history
//! epoch, it attaches a compact `SessionResumeCursor` on `WireControl::Open`.
//! The daemon verifies continuity and responds with `WireLiveBaseline` —
//! omitting the already-held confirmed prefix and unaffected completed tool
//! records — or falls back cleanly to a full `WireDelivery::Baseline`.
use std::collections::HashSet;

use morino_api::{observe::SessionResumeCursor, snapshots::SessionSnapshot};
use morino_domain::{
    LiveRevision, TimelineItem,
    session::{activity::ActivityState, history::CanonicalEntryKind, message::ContentBlock},
};
use serde::{Deserialize, Serialize};

use crate::{error::WireBackendError, session::WireSessionSnapshot};

pub const FEATURE_LIVE_BASELINE: &str = "sync.live_baseline.v1";

/// Typed reason explaining why a `SessionDetail` open fell back from
/// `LiveBaseline` to a full `Baseline`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LiveBaselineFallbackReason {
    LegacySchema,
    CursorInvalid,
    IncarnationChanged,
    EpochMismatch,
    Rewind,
    AnchorMissing,
    WindowExceeded,
    ProvisionalBoundary,
    ActivityOverflow,
}

impl LiveBaselineFallbackReason {
    pub const fn as_label(self) -> &'static str {
        match self {
            Self::LegacySchema => "legacy_schema",
            Self::CursorInvalid => "cursor_invalid",
            Self::IncarnationChanged => "incarnation_changed",
            Self::EpochMismatch => "epoch_mismatch",
            Self::Rewind => "rewind",
            Self::AnchorMissing => "anchor_missing",
            Self::WindowExceeded => "window_exceeded",
            Self::ProvisionalBoundary => "provisional_boundary",
            Self::ActivityOverflow => "activity_overflow",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireSessionResumeCursor {
    pub opening_incarnation: Option<u64>,
    pub history_epoch: u64,
    pub history_through_seq: u64,
    pub live_revision: LiveRevision,
    pub generation: Option<u64>,
    pub last_confirmed_entry_id: String,
    pub confirmed_prefix_len: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_activity_ids: Vec<String>,
}

impl From<&SessionResumeCursor> for WireSessionResumeCursor {
    fn from(value: &SessionResumeCursor) -> Self {
        Self {
            opening_incarnation: value.opening_incarnation,
            history_epoch: value.history_epoch,
            history_through_seq: value.history_through_seq,
            live_revision: value.live_revision,
            generation: value.generation,
            last_confirmed_entry_id: value.last_confirmed_entry_id.clone(),
            confirmed_prefix_len: value.confirmed_prefix_len,
            active_activity_ids: value.active_activity_ids.clone(),
        }
    }
}

impl WireSessionResumeCursor {
    pub fn to_api(&self) -> Result<SessionResumeCursor, WireBackendError> {
        let cursor = SessionResumeCursor {
            opening_incarnation: self.opening_incarnation,
            history_epoch: self.history_epoch,
            history_through_seq: self.history_through_seq,
            live_revision: self.live_revision,
            generation: self.generation,
            last_confirmed_entry_id: self.last_confirmed_entry_id.clone(),
            confirmed_prefix_len: self.confirmed_prefix_len,
            active_activity_ids: self.active_activity_ids.clone(),
        };
        cursor
            .validate()
            .map_err(|error| WireBackendError::invalid(error.to_string()))?;
        Ok(cursor)
    }
}

/// Incremental baseline carrying authoritative live/control state plus only
/// timeline items strictly after `anchor_entry_id`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireLiveBaseline {
    pub anchor_entry_id: String,
    pub history_epoch: u64,
    pub retained_prefix_len: u64,
    /// Normalized observer snapshot whose `conversation.timeline` and
    /// `conversation.timeline_sequences` hold only the appended suffix strictly
    /// after `anchor_entry_id`, and whose `activities` / `tool_timings` omit
    /// unaffected historical records already retained by the client base.
    pub snapshot: WireSessionSnapshot,
}

fn is_live_activity(state: &ActivityState, awaiting_process_exit: bool) -> bool {
    awaiting_process_exit
        || matches!(
            state,
            ActivityState::Queued | ActivityState::Running | ActivityState::WaitingForInput
        )
}

fn confirmed_history_ids(snapshot: &SessionSnapshot) -> HashSet<&str> {
    snapshot
        .conversation
        .history_entries
        .iter()
        .filter(|entry| entry.canonical_kind == CanonicalEntryKind::Message)
        .filter_map(|entry| entry.id.as_deref().filter(|id| !id.is_empty()))
        .collect()
}

fn confirmed_source_entry_id<'a>(
    item: &'a TimelineItem,
    confirmed: &HashSet<&str>,
) -> Option<&'a str> {
    match item {
        TimelineItem::HistoryMessage(message) => message
            .source_entry_id
            .as_deref()
            .filter(|id| !id.is_empty() && confirmed.contains(id)),
        _ => None,
    }
}

fn collect_tool_ids<'a>(timeline: &'a [TimelineItem], into: &mut HashSet<&'a str>) {
    for item in timeline {
        if let TimelineItem::Message(message) | TimelineItem::HistoryMessage(message) = item {
            if let Some(id) = message.tool_call_id.as_deref() {
                into.insert(id);
            }
            for block in &message.blocks {
                if let ContentBlock::ToolCall { id, .. } = block {
                    into.insert(id.as_str());
                }
            }
        }
    }
}

fn find_unique_confirmed_anchor(
    snapshot: &SessionSnapshot,
    anchor_id: &str,
) -> Result<usize, LiveBaselineFallbackReason> {
    let conv = &snapshot.conversation;
    if conv.timeline.len() != conv.timeline_sequences.len() {
        return Err(LiveBaselineFallbackReason::CursorInvalid);
    }
    let confirmed = confirmed_history_ids(snapshot);
    let upper = conv.provisional_timeline_start().unwrap_or(conv.timeline.len());
    let mut found: Option<usize> = None;
    for (idx, item) in conv.timeline[..upper].iter().enumerate() {
        if confirmed_source_entry_id(item, &confirmed) == Some(anchor_id) {
            if found.is_some() {
                return Err(LiveBaselineFallbackReason::CursorInvalid);
            }
            found = Some(idx);
        }
    }
    found.ok_or(LiveBaselineFallbackReason::AnchorMissing)
}

/// Build a compact resume cursor from a normalized client `SessionSnapshot`.
/// Returns `None` if the snapshot lacks a durable epoch, confirmed anchor, or
/// exceeds the bounded active-activity list.
pub fn build_resume_cursor(snapshot: &SessionSnapshot) -> Option<SessionResumeCursor> {
    let conv = &snapshot.conversation;
    if conv.durable_view.epoch == 0
        || conv.durable_view.through_seq == 0
        || conv.timeline.len() != conv.timeline_sequences.len()
    {
        return None;
    }
    let confirmed = confirmed_history_ids(snapshot);
    let upper = conv.provisional_timeline_start().unwrap_or(conv.timeline.len());
    let (anchor_idx, anchor_id) = conv.timeline[..upper]
        .iter()
        .enumerate()
        .rev()
        .find_map(|(idx, item)| {
            let id = confirmed_source_entry_id(item, &confirmed)?;
            Some((idx, id))
        })?;
    // Reject ambiguous duplicate IDs in the confirmed prefix.
    let occurrences = conv.timeline[..upper]
        .iter()
        .filter(|item| confirmed_source_entry_id(item, &confirmed) == Some(anchor_id))
        .count();
    if occurrences != 1 {
        return None;
    }
    if conv.timeline[..=anchor_idx]
        .iter()
        .any(|item| matches!(item, TimelineItem::Message(_)))
    {
        return None;
    }
    let active_activity_ids: Vec<String> = conv
        .activities
        .iter()
        .filter(|(_, item)| is_live_activity(&item.state, item.awaiting_process_exit))
        .map(|(id, _)| id.clone())
        .collect();
    if active_activity_ids.len() > morino_api::observe::MAX_RESUME_ACTIVITY_IDS {
        return None;
    }
    let cursor = SessionResumeCursor {
        opening_incarnation: snapshot.opening.as_ref().map(|opening| opening.incarnation),
        history_epoch: conv.durable_view.epoch,
        history_through_seq: conv.durable_view.through_seq,
        live_revision: conv.live_revision,
        generation: snapshot.generation,
        last_confirmed_entry_id: anchor_id.to_owned(),
        confirmed_prefix_len: (anchor_idx + 1) as u64,
        active_activity_ids,
    };
    cursor.validate().ok()?;
    Some(cursor)
}

impl WireLiveBaseline {
    /// Compute an incremental `LiveBaseline` from an already-normalized observer
    /// window `view` relative to `resume`, or return the typed fallback reason.
    pub fn between(
        view: &SessionSnapshot,
        resume: &SessionResumeCursor,
        timeline_limit: usize,
    ) -> Result<Self, LiveBaselineFallbackReason> {
        if resume.active_activity_ids.len() > morino_api::observe::MAX_RESUME_ACTIVITY_IDS {
            return Err(LiveBaselineFallbackReason::ActivityOverflow);
        }
        if resume.validate().is_err() {
            return Err(LiveBaselineFallbackReason::CursorInvalid);
        }
        let view_incarnation = view.opening.as_ref().map(|opening| opening.incarnation);
        if view_incarnation != resume.opening_incarnation {
            return Err(LiveBaselineFallbackReason::IncarnationChanged);
        }
        let conv = &view.conversation;
        if conv.durable_view.epoch == 0 || conv.durable_view.epoch != resume.history_epoch {
            return Err(LiveBaselineFallbackReason::EpochMismatch);
        }
        if conv.durable_view.through_seq < resume.history_through_seq {
            return Err(LiveBaselineFallbackReason::Rewind);
        }
        if conv.timeline.len() != conv.timeline_sequences.len() {
            return Err(LiveBaselineFallbackReason::CursorInvalid);
        }
        let anchor_idx = match find_unique_confirmed_anchor(view, &resume.last_confirmed_entry_id) {
            Ok(idx) => idx,
            Err(LiveBaselineFallbackReason::AnchorMissing) => {
                let gap = conv
                    .durable_view
                    .through_seq
                    .saturating_sub(resume.history_through_seq);
                if gap > timeline_limit as u64 {
                    return Err(LiveBaselineFallbackReason::WindowExceeded);
                }
                return Err(LiveBaselineFallbackReason::AnchorMissing);
            }
            Err(reason) => return Err(reason),
        };
        if conv.timeline[..=anchor_idx]
            .iter()
            .any(|item| matches!(item, TimelineItem::Message(_)))
        {
            return Err(LiveBaselineFallbackReason::ProvisionalBoundary);
        }
        let retained_prefix_len = (anchor_idx + 1) as u64;
        if retained_prefix_len > resume.confirmed_prefix_len {
            return Err(LiveBaselineFallbackReason::WindowExceeded);
        }
        let appended_start = anchor_idx + 1;
        let appended_timeline = conv.timeline[appended_start..].to_vec();
        let appended_sequences = conv.timeline_sequences[appended_start..].to_vec();

        // Only send activities that are live, referenced by the appended suffix,
        // or were active when the client captured `resume` (so completions settle).
        let mut needed_activities = HashSet::new();
        collect_tool_ids(&conv.timeline[appended_start..], &mut needed_activities);
        for id in &resume.active_activity_ids {
            needed_activities.insert(id.as_str());
        }
        let mut delta_view = view.clone();
        delta_view.conversation.timeline = appended_timeline;
        delta_view.conversation.timeline_sequences = appended_sequences;
        delta_view.conversation.activities = conv
            .activities
            .iter()
            .filter(|(id, item)| {
                is_live_activity(&item.state, item.awaiting_process_exit)
                    || needed_activities.contains(id.as_str())
            })
            .map(|(id, item)| (id.clone(), item.clone()))
            .collect();
        delta_view.conversation.tool_timings = conv
            .tool_timings
            .iter()
            .filter(|(id, _)| delta_view.conversation.activities.contains_key(*id))
            .map(|(id, timing)| (id.clone(), timing.clone()))
            .collect();
        let snapshot = WireSessionSnapshot::from_observer_window(&delta_view)
            .map_err(|_| LiveBaselineFallbackReason::CursorInvalid)?;
        Ok(Self {
            anchor_entry_id: resume.last_confirmed_entry_id.clone(),
            history_epoch: resume.history_epoch,
            retained_prefix_len,
            snapshot,
        })
    }

    /// Reconstruct the full normalized observer `SessionSnapshot` by splicing
    /// the retained confirmed prefix from `base` with this incremental delta.
    pub fn apply(self, base: &SessionSnapshot) -> Result<SessionSnapshot, WireBackendError> {
        let mut next: SessionSnapshot = self.snapshot.try_into()?;
        if next.key != base.key {
            return Err(WireBackendError::invalid(
                "live baseline belongs to a different session",
            ));
        }
        if base.conversation.durable_view.epoch != self.history_epoch
            || next.conversation.durable_view.epoch != self.history_epoch
        {
            return Err(WireBackendError::invalid(
                "live baseline history epoch does not match base snapshot",
            ));
        }
        if next.conversation.timeline.len() != next.conversation.timeline_sequences.len() {
            return Err(WireBackendError::invalid(
                "live baseline appended timeline and sequences disagree",
            ));
        }
        let base_anchor_idx = find_unique_confirmed_anchor(base, &self.anchor_entry_id)
            .map_err(|reason| {
                WireBackendError::invalid(format!(
                    "live baseline anchor missing from client base: {}",
                    reason.as_label()
                ))
            })?;
        let keep = usize::try_from(self.retained_prefix_len).map_err(|_| {
            WireBackendError::invalid("live baseline retained prefix length overflows usize")
        })?;
        if keep == 0 || base_anchor_idx + 1 < keep {
            return Err(WireBackendError::invalid(
                "live baseline retained prefix exceeds client base",
            ));
        }
        let slice_start = (base_anchor_idx + 1) - keep;
        let base_confirmed = confirmed_history_ids(base);
        let retained_timeline = &base.conversation.timeline[slice_start..=base_anchor_idx];
        let retained_sequences =
            &base.conversation.timeline_sequences[slice_start..=base_anchor_idx];
        let retained_confirmed_ids: HashSet<&str> = retained_timeline
            .iter()
            .filter_map(|item| confirmed_source_entry_id(item, &base_confirmed))
            .collect();

        // Reject any duplicate confirmed entry id across the splice boundary.
        let next_confirmed = confirmed_history_ids(&next);
        for item in &next.conversation.timeline {
            if let Some(id) = confirmed_source_entry_id(item, &next_confirmed)
                && retained_confirmed_ids.contains(id)
            {
                return Err(WireBackendError::invalid(
                    "live baseline appends an already-retained confirmed entry",
                ));
            }
        }

        let mut merged_timeline =
            Vec::with_capacity(retained_timeline.len() + next.conversation.timeline.len());
        merged_timeline.extend_from_slice(retained_timeline);
        merged_timeline.extend(next.conversation.timeline);

        let mut merged_sequences =
            Vec::with_capacity(retained_sequences.len() + next.conversation.timeline_sequences.len());
        merged_sequences.extend_from_slice(retained_sequences);
        merged_sequences.extend(next.conversation.timeline_sequences);

        // Merge activities and tool timings, then prune to match `windowed()`.
        let mut merged_activities = base.conversation.activities.clone();
        for (id, item) in next.conversation.activities {
            merged_activities.insert(id, item);
        }
        let mut referenced_tools = HashSet::new();
        collect_tool_ids(&merged_timeline, &mut referenced_tools);
        merged_activities.retain(|id, item| {
            is_live_activity(&item.state, item.awaiting_process_exit)
                || referenced_tools.contains(id.as_str())
        });

        let mut merged_timings = base.conversation.tool_timings.clone();
        for (id, timing) in next.conversation.tool_timings {
            merged_timings.insert(id, timing);
        }
        merged_timings.retain(|id, _| merged_activities.contains_key(id));

        next.conversation.timeline = merged_timeline;
        next.conversation.timeline_sequences = merged_sequences;
        next.conversation.activities = merged_activities;
        next.conversation.tool_timings = merged_timings;
        Ok(next)
    }
}
