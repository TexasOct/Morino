//! Formal trace oracle for behaviors delivered to the user interface.
//!
//! Checks the contracts the UI actually relies on across arbitrary live-event,
//! history-receipt, and settings-update interleavings:
//! * timeline rows keep sequence alignment with no duplicate `source_entry_id`
//!   or duplicate live/history body pairs;
//! * visible message chronology never inverts earlier turns behind later ones;
//! * advertised option choices are unique and always include `current`;
//! * mid-turn streaming updates never collapse advertised thinking levels
//!   without an explicit model switch; and
//! * outcomes of UI-issued `SetThinking` / `SetOption` match the advertised set.
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

use morino_domain::session::{
    conversation::{HistoryApplyMode, TimelineItem},
    event::SessionEvent,
    history::HistoryBatch,
    message::{HistoryReconciliation, MessageRole, MessageVisibility, NormalizedMessage},
    projection::ConversationState,
    settings::SessionOption,
};

use super::engine::InvariantViolation;
use crate::{ModelCatalog, SessionIntent, SessionSelection, SessionSettingsFacts};

/// Trace oracle validating UI-delivered timeline convergence and settings honesty.
#[derive(Default)]
pub struct UiDeliveryOracle {
    conversation: ConversationState,
    last_revision: Option<u64>,
    last_settings: Option<SessionSettingsFacts>,
    step: usize,
}

impl UiDeliveryOracle {
    /// Creates an empty oracle with a fresh [`ConversationState`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Borrows the underlying projected conversation state.
    pub fn conversation(&self) -> &ConversationState {
        &self.conversation
    }

    fn violation(&self, invariant: &'static str, detail: impl Into<String>) -> InvariantViolation {
        InvariantViolation {
            step: self.step,
            invariant,
            detail: detail.into(),
        }
    }

    fn check_option(
        &self,
        option: &SessionOption,
        unique_inv: &'static str,
        current_inv: &'static str,
    ) -> Result<(), InvariantViolation> {
        let mut seen = HashSet::new();
        for choice in &option.choices {
            if !seen.insert(choice.value.as_str()) {
                return Err(self.violation(
                    unique_inv,
                    format!(
                        "option {:?} advertised duplicate choice {:?}",
                        option.id, choice.value
                    ),
                ));
            }
        }
        if !option
            .choices
            .iter()
            .any(|choice| choice.value == option.current)
        {
            return Err(self.violation(
                current_inv,
                format!(
                    "option {:?} current value {:?} is not in advertised choices",
                    option.id, option.current
                ),
            ));
        }
        Ok(())
    }

    /// Validates an offline [`ModelCatalog`] delivered to the composer UI.
    pub fn record_catalog(&mut self, catalog: &ModelCatalog) -> Result<(), InvariantViolation> {
        self.step += 1;
        for option in &catalog.session_options {
            self.check_option(
                option,
                "catalog_option_choices_unique",
                "catalog_option_current_advertised",
            )?;
        }
        Ok(())
    }

    /// Validates a [`SessionSelection`] delivered to the UI during normal or
    /// streaming updates (no explicit model switch).
    pub fn record_selection(
        &mut self,
        selection: &SessionSelection,
    ) -> Result<(), InvariantViolation> {
        self.record_selection_inner(selection, false)
    }

    /// Validates a [`SessionSelection`] resulting from an explicit model switch,
    /// allowing `thinking_levels` to change for the newly selected model.
    pub fn record_model_switch(
        &mut self,
        selection: &SessionSelection,
    ) -> Result<(), InvariantViolation> {
        self.record_selection_inner(selection, true)
    }

    fn record_selection_inner(
        &mut self,
        selection: &SessionSelection,
        explicit_model_switch: bool,
    ) -> Result<(), InvariantViolation> {
        self.step += 1;
        let Some(settings) = &selection.settings else {
            return Ok(());
        };
        if let Some(previous_revision) = self.last_revision
            && settings.revision < previous_revision
        {
            return Err(self.violation(
                "settings_revision_monotonicity",
                format!(
                    "settings revision regressed from {previous_revision} to {}",
                    settings.revision
                ),
            ));
        }
        for option in &settings.options {
            self.check_option(
                option,
                "selection_option_choices_unique",
                "selection_option_current_advertised",
            )?;
        }
        if !explicit_model_switch
            && let Some(previous) = &self.last_settings
            && previous.thinking_available
            && !previous.thinking_levels.is_empty()
            && (!settings.thinking_available || settings.thinking_levels.is_empty())
        {
            return Err(self.violation(
                "streaming_thinking_stability",
                format!(
                    "thinking levels collapsed without explicit model switch (prev={:?}, next={:?}, thinking_available={})",
                    previous.thinking_levels, settings.thinking_levels, settings.thinking_available
                ),
            ));
        }
        self.last_revision = Some(settings.revision);
        self.last_settings = Some(settings.clone());
        Ok(())
    }

    /// Verifies that UI-issued `SetThinking` / `SetOption` outcomes match the
    /// latest advertised [`SessionSettingsFacts`].
    pub fn record_setting_intent_outcome(
        &mut self,
        intent: &SessionIntent,
        succeeded: bool,
    ) -> Result<(), InvariantViolation> {
        self.step += 1;
        let Some(settings) = &self.last_settings else {
            return Ok(());
        };
        match intent {
            SessionIntent::SetThinking { level } => {
                let advertised = settings.thinking_levels.contains(level);
                if advertised != succeeded {
                    return Err(self.violation(
                        "ui_advertised_thinking_honesty",
                        format!(
                            "SetThinking({level:?}) succeeded={succeeded} contradicted advertised={advertised} (levels={:?})",
                            settings.thinking_levels
                        ),
                    ));
                }
            }
            SessionIntent::SetOption(change) => {
                let advertised = settings
                    .options
                    .iter()
                    .find(|option| option.id == change.id)
                    .is_some_and(|option| option.accepts(&change.value));
                if advertised != succeeded {
                    return Err(self.violation(
                        "ui_advertised_option_honesty",
                        format!(
                            "SetOption({:?}={:?}) succeeded={succeeded} contradicted advertised={advertised}",
                            change.id, change.value
                        ),
                    ));
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Applies one live [`SessionEvent`] and asserts timeline UI invariants.
    pub fn record_session_event(&mut self, event: &SessionEvent) -> Result<(), InvariantViolation> {
        self.step += 1;
        self.conversation.apply(event.clone());
        self.check_timeline()
    }

    /// Applies one [`HistoryBatch`] and asserts timeline UI invariants.
    pub fn record_history_batch(
        &mut self,
        batch: HistoryBatch,
        mode: HistoryApplyMode,
    ) -> Result<(), InvariantViolation> {
        self.step += 1;
        self.conversation.apply_history_batch(batch, mode);
        self.check_timeline()
    }

    /// Inserts a local work-duration boundary and asserts timeline UI invariants.
    pub fn record_work_duration(&mut self, duration: Duration) -> Result<(), InvariantViolation> {
        self.step += 1;
        self.conversation
            .timeline
            .push(TimelineItem::WorkDuration(duration));
        let sequence = self
            .conversation
            .timeline_sequences
            .last()
            .copied()
            .flatten()
            .map(|value| value.saturating_add(1))
            .or(Some(1));
        self.conversation.timeline_sequences.push(sequence);
        self.check_timeline()
    }

    fn check_timeline(&self) -> Result<(), InvariantViolation> {
        if self.conversation.timeline.len() != self.conversation.timeline_sequences.len() {
            return Err(self.violation(
                "timeline_sequence_alignment",
                format!(
                    "timeline len {} != timeline_sequences len {}",
                    self.conversation.timeline.len(),
                    self.conversation.timeline_sequences.len()
                ),
            ));
        }
        let mut seen_ids: HashSet<&str> = HashSet::new();
        let mut live_rows: Vec<&NormalizedMessage> = Vec::new();
        let mut history_rows: Vec<&NormalizedMessage> = Vec::new();
        for item in &self.conversation.timeline {
            let message = match item {
                TimelineItem::Message(message) => {
                    live_rows.push(message);
                    message
                }
                TimelineItem::HistoryMessage(message) => {
                    history_rows.push(message);
                    message
                }
                _ => continue,
            };
            if message.visibility == MessageVisibility::Hidden {
                return Err(self.violation(
                    "no_hidden_message_in_timeline",
                    format!(
                        "hidden message {:?} leaked into rendered timeline",
                        message.source_entry_id
                    ),
                ));
            }
            if message.role == MessageRole::User {
                let raw = message.raw.value();
                let plain = message.plain_text();
                let trimmed = plain.trim();
                let synthetic_flag = raw["interruptedByCancel"].as_bool() == Some(true)
                    || raw["isMeta"].as_bool() == Some(true)
                    || raw["isVisibleInTranscriptOnly"].as_bool() == Some(true)
                    || raw["rowSource"].as_str() == Some("harness");
                let synthetic_text = matches!(
                    trimmed,
                    "[Request interrupted by user]" | "[Request interrupted by user for tool use]"
                );
                if message.blocks.is_empty() || synthetic_flag || synthetic_text {
                    return Err(self.violation(
                        "no_redundant_synthetic_user_bubble",
                        format!(
                            "redundant synthetic user bubble {:?} rendered (empty={}, flag={synthetic_flag}, text={synthetic_text})",
                            message.source_entry_id,
                            message.blocks.is_empty()
                        ),
                    ));
                }
            }
            if let Some(id) = message
                .source_entry_id
                .as_deref()
                .filter(|id| !id.trim().is_empty())
                && !seen_ids.insert(id)
            {
                return Err(self.violation(
                    "no_duplicate_source_entry_id",
                    format!("duplicate source_entry_id {id:?} in rendered timeline"),
                ));
            }
        }
        for live in &live_rows {
            for history in &history_rows {
                let same_source = history
                    .source_entry_id
                    .as_deref()
                    .filter(|id| !id.trim().is_empty())
                    .is_some_and(|id| live.source_entry_id.as_deref() == Some(id));
                let same_semantic = history.history_reconciliation
                    == HistoryReconciliation::NormalizedContent
                    && history.role == live.role
                    && history.visibility == live.visibility
                    && history.blocks == live.blocks
                    && history.tool_call_id == live.tool_call_id
                    && history.annotation == live.annotation;
                if same_source || same_semantic {
                    return Err(self.violation(
                        "no_duplicate_live_and_history_body",
                        format!(
                            "live row {:?} duplicated history row {:?} (same_source={same_source}, same_semantic={same_semantic})",
                            live.source_entry_id, history.source_entry_id
                        ),
                    ));
                }
            }
        }
        Ok(())
    }

    /// Verifies that visible messages matching `canonical_order` appear at most
    /// once and strictly in non-decreasing canonical chronological order.
    pub fn assert_chronological_subsequence(
        &self,
        canonical_order: &[&str],
    ) -> Result<(), InvariantViolation> {
        let positions: HashMap<&str, usize> = canonical_order
            .iter()
            .enumerate()
            .map(|(idx, text)| (*text, idx))
            .collect();
        let mut seen: HashSet<usize> = HashSet::new();
        let mut last_rank: Option<usize> = None;
        for item in &self.conversation.timeline {
            let message = match item {
                TimelineItem::Message(message) | TimelineItem::HistoryMessage(message)
                    if message.visibility == MessageVisibility::Visible =>
                {
                    message
                }
                _ => continue,
            };
            let text = message.plain_text();
            let Some(&rank) = positions.get(text.as_str()) else {
                continue;
            };
            if !seen.insert(rank) {
                return Err(self.violation(
                    "turn_chronology_monotonicity",
                    format!("canonical message {text:?} rendered more than once"),
                ));
            }
            if let Some(prev) = last_rank
                && rank < prev
            {
                return Err(self.violation(
                    "turn_chronology_monotonicity",
                    format!(
                        "canonical message {text:?} (rank {rank}) rendered after later message (rank {prev})"
                    ),
                ));
            }
            last_rank = Some(rank);
        }
        Ok(())
    }
}
