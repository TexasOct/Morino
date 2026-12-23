//! Read-only source observations, not tool calls or execution authority.
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::projection::ConversationState;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HookState {
    Running,
    Completed,
    Failed,
    Blocked,
    Stopped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HookEntryKind {
    Warning,
    Stop,
    Feedback,
    Context,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookEntry {
    pub kind: HookEntryKind,
    pub text: String,
}

/// Identity is a collision-safe opaque tuple supplied by the adapter. No
/// consumer may extract a tool identity from its spelling.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HookObservation {
    pub id: String,
    pub event_name: String,
    pub state: HookState,
    pub entries: Vec<HookEntry>,
    pub status_message: Option<String>,
    #[serde(rename = "duration_ms", with = "crate::clock::optional_elapsed_ms")]
    pub duration: Option<Duration>,
    /// Saved running observations are not proof of current execution.
    pub live: bool,
    pub raw: Value,
}

/// A complete bounded retained set from one source. Counts describe omitted
/// observations, not distinct runs or missing execution outcomes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookRetention {
    pub source_id: String,
    pub revision: u64,
    pub retained_ids: Vec<String>,
    pub omitted_observations: u64,
    pub live: bool,
}

impl ConversationState {
    pub(super) fn retain_hooks(&mut self, retained: HookRetention) -> bool {
        if self.hook_retention.as_ref().is_some_and(|old| {
            old.source_id != retained.source_id
                || old.revision > retained.revision
                || (old.revision == retained.revision && old.live && !retained.live)
        }) {
            return false;
        }
        self.retain_timeline(|item| !matches!(item,
            super::conversation::TimelineItem::Hook(hook) if !retained.retained_ids.contains(&hook.id)));
        let notice = self.timeline.iter().position(|item| matches!(item,
            super::conversation::TimelineItem::HookRetention(old) if old.source_id == retained.source_id));
        match (notice, retained.omitted_observations > 0) {
            (Some(index), true) => {
                self.timeline[index] =
                    super::conversation::TimelineItem::HookRetention(retained.clone())
            }
            (Some(index), false) => {
                self.timeline.remove(index);
                self.timeline_sequences.remove(index);
            }
            (None, true) => {
                let sequence = if retained.live {
                    self.next_sequence()
                } else {
                    None
                };
                self.timeline_sequences.resize(self.timeline.len(), None);
                self.timeline_sequences.push(sequence);
                self.timeline
                    .push(super::conversation::TimelineItem::HookRetention(
                        retained.clone(),
                    ));
            }
            (None, false) => {}
        }
        self.hook_retention = Some(retained);
        true
    }

    pub(super) fn observe_hook(&mut self, hook: HookObservation) {
        // A complete retained set also fences later legacy history batches
        // which carry no freshness metadata. They cannot resurrect pruned runs.
        if self
            .hook_retention
            .as_ref()
            .is_some_and(|retained| !retained.retained_ids.contains(&hook.id))
        {
            return;
        }
        if let Some(super::conversation::TimelineItem::Hook(previous)) = self.timeline.iter_mut()
            .find(|item| matches!(item, super::conversation::TimelineItem::Hook(old) if old.id == hook.id))
        {
            // History cannot replace a newer live fact. A delayed start cannot
            // reopen a completed observation. This is reconciliation, not a
            // native outcome inference.
            if (!previous.live || hook.live)
                && (previous.state == HookState::Running || hook.state != HookState::Running)
            {
                *previous = hook;
            }
        } else {
            let sequence = if hook.live { self.next_sequence() } else { None };
            self.timeline_sequences.resize(self.timeline.len(), None);
            self.timeline_sequences.push(sequence);
            self.timeline.push(super::conversation::TimelineItem::Hook(hook));
        }
    }
}
