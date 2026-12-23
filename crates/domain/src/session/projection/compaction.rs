//! Context compaction has one transcript owner from start through saved replay.
use serde_json::Value;

use super::{
    super::{
        activity::{ActivityItem, ActivityKind, ActivityState},
        conversation::{CompactionItem, ConversationPhase, TimelineItem, TimelineSource},
        message::{MessageVisibility, NormalizedMessage},
    },
    ConversationState,
};
use crate::session::history::HistoryRaw;

fn summary_matches(left: &NormalizedMessage, right: &NormalizedMessage) -> bool {
    match (&left.source_entry_id, &right.source_entry_id) {
        (Some(a), Some(b)) => a == b,
        _ => {
            left.compaction_boundary.is_some()
                && left.compaction_boundary == right.compaction_boundary
                && left.blocks == right.blocks
        }
    }
}

impl ConversationState {
    fn compact_id(&mut self) -> u64 {
        self.next_compaction = self
            .next_compaction
            .checked_add(1)
            .expect("compaction identity exhausted");
        self.next_compaction
    }

    pub(super) fn start_compaction(&mut self) {
        if let Some(TimelineItem::Compaction(item)) = self.timeline.iter_mut().rev()
            .find(|item| matches!(item, TimelineItem::Compaction(item) if matches!(item.state, ActivityState::Running | ActivityState::Queued)))
        {
            item.state = ActivityState::Running;
            return;
        }
        let id = self.compact_id();
        self.timeline.push(TimelineItem::Compaction(CompactionItem {
            id,
            source_entry_id: None,
            state: ActivityState::Running,
            summary: None,
            error: None,
            source: TimelineSource::Live,
        }));
    }

    pub(super) fn finish_compaction(
        &mut self,
        summary: Option<NormalizedMessage>,
        state: ActivityState,
        error: Option<String>,
    ) -> bool {
        let matched = summary.as_ref().and_then(|summary| self.timeline.iter().rposition(|item| matches!(item,
            TimelineItem::Compaction(c) if c.summary.as_ref().is_some_and(|saved| summary_matches(saved, summary)))));
        if let Some(index) = matched
            && matches!(&self.timeline[index], TimelineItem::Compaction(c) if !matches!(c.state, ActivityState::Running | ActivityState::Queued))
        {
            return false;
        }
        let index = matched.or_else(|| self.timeline.iter().rposition(|item| matches!(item,
            TimelineItem::Compaction(c) if matches!(c.state, ActivityState::Running | ActivityState::Queued))));
        if index.is_none() && let Some(summary) = &summary
            && let Some(TimelineItem::Compaction(item)) = self.timeline.iter_mut().rev().find(|item| matches!(item,
                TimelineItem::Compaction(item) if item.state == ActivityState::Succeeded && item.summary.is_none()))
        {
            // A correlated RPC success can arrive before its final event. It
            // has already ended this operation; only attach the missing output.
            item.summary = Some(summary.clone());
            return false;
        }
        let Some(index) = index else {
            // Without a start or matching operation, an end can still carry a
            // real completed summary. Never create a fake running operation.
            if let Some(summary) = summary.filter(|_| state == ActivityState::Succeeded) {
                self.project_compaction_summary(summary, false);
            }
            return false;
        };
        let TimelineItem::Compaction(item) = &mut self.timeline[index] else {
            unreachable!()
        };
        item.state = state;
        item.error = error;
        if item.summary.is_none() {
            item.summary = summary;
        }
        true
    }

    pub(super) fn project_compaction_summary(
        &mut self,
        summary: NormalizedMessage,
        appended: bool,
    ) {
        if summary.visibility == MessageVisibility::Hidden {
            self.retain_hidden_history(HistoryRaw::compact(summary.raw.value().into_owned()));
            return;
        }
        let index = self.timeline.iter().rposition(|item| matches!(item,
            TimelineItem::Compaction(c) if c.summary.as_ref().is_some_and(|old| summary_matches(old, &summary))))
            .or_else(|| appended.then(|| self.timeline.iter().rposition(|item| matches!(item,
                TimelineItem::Compaction(c) if c.state == ActivityState::Running && c.summary.is_none()))).flatten());
        if let Some(index) = index {
            let TimelineItem::Compaction(previous) = &self.timeline[index] else {
                unreachable!()
            };
            let mut item = previous.clone();
            let running = item.state == ActivityState::Running;
            item.summary = Some(summary);
            item.source = if item
                .summary
                .as_ref()
                .and_then(|m| m.source_entry_id.as_ref())
                .is_some()
            {
                TimelineSource::History
            } else {
                TimelineSource::Live
            };
            // An append during an active operation is its saved output, but the
            // matching end still owns the outcome. Do not settle the parent.
            if !running && item.state == ActivityState::Succeeded {
                item.error = None;
            }
            // Keep ordered replay's tail contract. The exact-ID reconciliation
            // replaces this prior anchor in place rather than appending twice.
            self.timeline.push(TimelineItem::Compaction(item));
            return;
        }
        let id = self.compact_id();
        let source = if summary.source_entry_id.is_some() {
            TimelineSource::History
        } else {
            TimelineSource::Live
        };
        self.timeline.push(TimelineItem::Compaction(CompactionItem {
            id,
            source_entry_id: summary.source_entry_id.clone(),
            state: ActivityState::Succeeded,
            summary: Some(summary),
            error: None,
            source,
        }));
    }

    /// Native operation observations have an explicit producer identity. They
    /// update only that row, never the parent turn's execution state.
    pub(super) fn observe_compaction(
        &mut self,
        source_id: String,
        mut state: ActivityState,
        raw: Value,
    ) {
        if let Some(TimelineItem::Compaction(item)) = self.timeline.iter_mut().find(|item|
            matches!(item, TimelineItem::Compaction(item) if item.producer_id() == Some(source_id.as_str())))
        {
            // A delayed start cannot reopen a completed operation.
            if matches!(item.state, ActivityState::Running | ActivityState::Queued) {
                item.state = state;
            }
            state = item.state;
        } else {
            let id = self.compact_id();
            self.timeline.push(TimelineItem::Compaction(CompactionItem {
                id, source_entry_id: Some(source_id.clone()), state,
                summary: None, error: None, source: TimelineSource::Live,
            }));
        }
        self.activities.insert(
            format!("compaction:{source_id}"),
            ActivityItem::new(
                format!("compaction:{source_id}"),
                "Context compaction".into(),
                ActivityKind::Compaction,
                state,
                Some(raw),
            ),
        );
        // Replay and late observations must never restart a settled parent.
        if matches!(
            self.phase,
            ConversationPhase::Streaming | ConversationPhase::Compacting
        ) {
            let active = self.activities.values().any(|activity| {
                activity.kind == ActivityKind::Compaction
                    && activity.state == ActivityState::Running
            });
            self.phase = if active {
                ConversationPhase::Compacting
            } else {
                ConversationPhase::Streaming
            };
        }
    }

    pub(super) fn project_compaction_marker(&mut self, source_id: String, raw: Value) {
        let key = format!("compaction:{source_id}");
        let mut activity = ActivityItem::new(
            key.clone(),
            "Context compaction".into(),
            ActivityKind::Compaction,
            ActivityState::Succeeded,
            Some(raw),
        );
        activity.history_derived = true;
        self.activities.insert(key, activity);
        let existing = self.timeline.iter().find_map(|item| match item {
            TimelineItem::Compaction(item) if item.producer_id() == Some(source_id.as_str()) => {
                Some(item.clone())
            }
            _ => None,
        });
        let mut item = existing.unwrap_or_else(|| CompactionItem {
            id: self.compact_id(),
            source_entry_id: Some(source_id),
            state: ActivityState::Succeeded,
            summary: None,
            error: None,
            source: TimelineSource::History,
        });
        item.state = ActivityState::Succeeded;
        item.source = TimelineSource::History;
        // Ordered append/full replay reconciles this exact producer identity.
        self.timeline.push(TimelineItem::Compaction(item));
    }

    /// Correlated manual RPC result is a fallback when its final event was not
    /// observed. It never starts work and never changes the parent phase.
    pub fn confirm_compaction_response(
        &mut self,
        id: Option<u64>,
        summary: Option<NormalizedMessage>,
        success: bool,
        error: Option<String>,
    ) -> bool {
        let pending = self.timeline.iter().rposition(|item| matches!(item, TimelineItem::Compaction(c)
            if Some(c.id) == id && matches!(c.state, ActivityState::Running | ActivityState::Queued | ActivityState::Interrupted)));
        let Some(index) = pending else { return false };
        let TimelineItem::Compaction(item) = &mut self.timeline[index] else {
            unreachable!()
        };
        item.state = if success {
            ActivityState::Succeeded
        } else {
            ActivityState::Failed
        };
        if item.summary.is_none() {
            item.summary = summary;
        }
        item.error = error;
        if let Some(activity) = self.activities.get_mut("compaction") {
            activity.state = item.state;
        }
        true
    }

    /// A confirmed runtime terminal boundary cannot leave a running stream row.
    pub fn interrupt_compaction(&mut self) -> bool {
        let mut changed = false;
        for item in &mut self.timeline {
            if let TimelineItem::Compaction(item) = item
                && matches!(item.state, ActivityState::Running | ActivityState::Queued)
            {
                item.state = ActivityState::Interrupted;
                changed = true;
            }
        }
        if changed {
            for activity in self.activities.values_mut().filter(|activity| {
                activity.kind == ActivityKind::Compaction
                    && matches!(
                        activity.state,
                        ActivityState::Running | ActivityState::Queued
                    )
            }) {
                activity.state = ActivityState::Interrupted;
            }
        }
        changed
    }
}
