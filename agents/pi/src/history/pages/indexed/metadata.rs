//! Opening facts derived during the index scan. Selection markers are folded
//! only on the active ancestry; the title and name follow physical order.
use octarium_domain::session::{
    catalog::{explicit_name, first_user_display_title},
    history::CanonicalEntryKind,
};
use serde_json::Value;

use super::{PageError, PrefixRecord};
use crate::{
    history::saved::{RecordedSelection, SelectionChange, SelectionState},
    protocol::normalize_message,
};

// Bound the temporary selection strings as well as the record scan. An
// unsupported index is not a reason to truncate a valid compatibility read.
const FACT_BYTES: usize = 8 * 1024 * 1024;
const TEXT_BYTES: usize = 16 * 1024;
// Titles and explicit names are published verbatim by the compatibility read,
// so they get a larger, still bounded allowance than selection strings.
const TITLE_BYTES: usize = 64 * 1024;

pub(super) struct OpeningFacts {
    pub first_message: Option<String>,
    pub name_update: Option<Option<String>>,
    /// False when a selection or title string exceeded its budget. The index
    /// stays usable for bookmark pages; a dormant window must refuse because it
    /// cannot reproduce the complete opening facts.
    pub complete: bool,
    selection_bytes: usize,
}

impl Default for OpeningFacts {
    fn default() -> Self {
        Self {
            first_message: None,
            name_update: None,
            complete: true,
            selection_bytes: 0,
        }
    }
}

pub(super) struct SelectionFact {
    has_message: bool,
    change: Option<Change>,
}

enum Change {
    ModelMarker(Box<str>, Box<str>),
    AssistantModel(Box<str>, Box<str>),
    Thinking(Box<str>),
}

impl OpeningFacts {
    pub fn observe(&mut self, mut raw: Value) -> Result<SelectionFact, PageError> {
        let kind = raw["type"].as_str();
        let fact = self.selection_fact(&raw)?;
        match kind {
            Some("session_info") => match raw.get("name") {
                None | Some(Value::Null) => self.name_update = Some(None),
                Some(Value::String(name)) => {
                    self.name_update = Some(self.title(explicit_name(Some(name))));
                }
                _ => {} // Malformed name payloads are custom state, not a rename.
            },
            Some("message") if self.first_message.is_none() && raw["message"]["role"] == "user" => {
                let message = normalize_message(raw["message"].take());
                self.first_message = self.title(first_user_display_title(&message));
            }
            _ => {}
        }
        Ok(fact)
    }

    fn selection_fact(&mut self, raw: &Value) -> Result<SelectionFact, PageError> {
        let kind = raw["type"].as_str();
        let has_message = matches!(
            kind,
            Some("message" | "custom_message" | "branch_summary" | "compaction")
        );
        let change = match kind {
            Some("model_change") => raw["provider"]
                .as_str()
                .zip(raw["modelId"].as_str())
                .map(|(p, id)| SelectionChange::ModelMarker(p, id)),
            Some("thinking_level_change") => {
                raw["thinkingLevel"].as_str().map(SelectionChange::Thinking)
            }
            Some("message") => {
                let message = &raw["message"];
                if message["role"] == "assistant" && message["api"] != "pi-virtual" {
                    message["provider"]
                        .as_str()
                        .zip(message["model"].as_str())
                        .map(|(p, id)| SelectionChange::AssistantModel(p, id))
                } else {
                    None
                }
            }
            _ => None,
        };
        let change = match change {
            Some(SelectionChange::ModelMarker(provider, id)) => {
                self.spend(provider.len() + id.len())?;
                Some(Change::ModelMarker(provider.into(), id.into()))
            }
            Some(SelectionChange::AssistantModel(provider, id)) => {
                self.spend(provider.len() + id.len())?;
                Some(Change::AssistantModel(provider.into(), id.into()))
            }
            Some(SelectionChange::Thinking(level)) => {
                self.spend(level.len())?;
                Some(Change::Thinking(level.into()))
            }
            None => None,
        };
        Ok(SelectionFact {
            has_message,
            change,
        })
    }

    fn spend(&mut self, bytes: usize) -> Result<(), PageError> {
        if bytes > TEXT_BYTES || bytes > FACT_BYTES - self.selection_bytes {
            self.complete = false;
            return Ok(());
        }
        self.selection_bytes += bytes;
        Ok(())
    }

    /// An oversized fact cannot be reproduced by a window, but it must not
    /// discard an otherwise valid index used by bookmark pages.
    fn title(&mut self, text: Option<String>) -> Option<String> {
        if text.as_ref().is_some_and(|text| text.len() > TITLE_BYTES) {
            self.complete = false;
            return None;
        }
        text
    }
}

/// Only omit records whose reducer projection is a known row count (0 or 1),
/// optional prompt context occupancy, or tracked opening metadata. Records
/// with detached task/subagent activity state or unknown shapes still trigger
/// compatibility replay when omitted.
pub(super) fn prefix_record(raw: &Value) -> PrefixRecord {
    fn optional_str(value: Option<&Value>) -> Option<&str> {
        value.and_then(Value::as_str)
    }
    let hidden_display = |obj: &Value| obj.get("display").and_then(Value::as_bool) == Some(false);
    match raw.get("type").and_then(Value::as_str) {
        Some("custom" | "label" | "usage" | "session_info") => {
            PrefixRecord::Hidden { tokens: None }
        }
        // The caller installs the active-branch recorded selection afterwards,
        // just like full saved opening. These markers only add one old row.
        Some("model_change" | "thinking_level_change") => PrefixRecord::Row { tokens: None },
        Some("context_edit") if super::canonical_kind(raw) == CanonicalEntryKind::Other => {
            PrefixRecord::Hidden { tokens: None }
        }
        Some("compaction") => {
            if hidden_display(raw) {
                PrefixRecord::Hidden { tokens: None }
            } else {
                PrefixRecord::Row { tokens: None }
            }
        }
        Some("custom_message" | "branch_summary") => {
            if crate::activity::adapt_custom_message(
                optional_str(raw.get("customType")),
                raw.get("details"),
            )
            .is_some()
            {
                return PrefixRecord::NeedsReplay;
            }
            let tokens = crate::protocol::context_tokens_from_usage(raw);
            if hidden_display(raw) {
                PrefixRecord::Hidden { tokens }
            } else {
                PrefixRecord::Row { tokens }
            }
        }
        Some("message") => {
            let Some(message) = raw.get("message").filter(|value| value.is_object()) else {
                return PrefixRecord::Row { tokens: None };
            };
            let custom_type = optional_str(message.get("customType"));
            if crate::activity::adapt_custom_message(custom_type, message.get("details")).is_some()
            {
                return PrefixRecord::NeedsReplay;
            }
            let role = optional_str(message.get("role"));
            let is_error = message.get("isError").and_then(Value::as_bool) == Some(true);
            if role == Some("toolResult")
                && !is_error
                && crate::activity::adapt_tool_result(
                    message,
                    optional_str(message.get("toolCallId")),
                )
                .is_some()
            {
                return PrefixRecord::NeedsReplay;
            }
            let tokens = crate::protocol::context_tokens_from_usage(message);
            let visible = role != Some("system") && !hidden_display(message);
            if visible {
                PrefixRecord::Row { tokens }
            } else {
                PrefixRecord::Hidden { tokens }
            }
        }
        _ => PrefixRecord::NeedsReplay,
    }
}

pub(super) fn selection<'a>(facts: impl Iterator<Item = &'a SelectionFact>) -> RecordedSelection {
    let mut state = SelectionState::default();
    for fact in facts {
        let change = match &fact.change {
            Some(Change::ModelMarker(p, id)) => Some(SelectionChange::ModelMarker(p, id)),
            Some(Change::AssistantModel(p, id)) => Some(SelectionChange::AssistantModel(p, id)),
            Some(Change::Thinking(level)) => Some(SelectionChange::Thinking(level)),
            None => None,
        };
        state.observe(fact.has_message, change);
    }
    state.selection
}
