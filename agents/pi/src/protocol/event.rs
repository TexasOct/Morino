mod schema;
pub use schema::{EventWire, KnownEventWire};
use serde_json::Value;

use crate::{
    domain::session::{
        conversation::DiagnosticOrigin,
        event::SessionEvent,
        message::{
            ExtensionNotificationLevel, ExtensionRequest, MessageDelta, MessageRole,
            NormalizedMessage,
        },
    },
    pi::activity::{adapt_custom_message, adapt_tool_result},
};

#[derive(Clone, Debug, PartialEq)]
pub enum PiEvent {
    SessionInfoChanged {
        name: Option<String>,
    },
    ThinkingLevelChanged {
        level: super::ThinkingLevel,
    },
    AgentStart,
    AgentEnd {
        will_retry: bool,
    },
    AgentSettled,
    TurnStart,
    TurnEnd {
        raw: Value,
    },
    MessageStart {
        message: NormalizedMessage,
    },
    MessageUpdate {
        delta: MessageDelta,
    },
    MessageEnd {
        message: NormalizedMessage,
    },
    /// A persisted entry observation, not a message completion or history receipt.
    EntryAppended {
        entry: crate::domain::session::history::SessionEntry,
    },
    ToolStart {
        tool_call_id: String,
        tool_name: String,
        args: Value,
    },
    ToolUpdate {
        tool_call_id: String,
        tool_name: String,
        partial_result: Value,
    },
    ToolEnd {
        tool_call_id: String,
        tool_name: String,
        result: Value,
        is_error: bool,
        execution_duration: Option<std::time::Duration>,
    },
    QueueUpdate {
        steering: Vec<String>,
        follow_up: Vec<String>,
    },
    RetryStart {
        raw: Value,
    },
    RetryEnd {
        success: bool,
        raw: Value,
    },
    CompactionStart {
        raw: Value,
    },
    CompactionEnd {
        result: Option<Value>,
        aborted: bool,
        will_retry: bool,
        error_message: Option<String>,
        raw: Value,
    },
    ExtensionRequest(ExtensionRequest),
    Subagents(crate::domain::session::subagents::SubagentEvent),
    SessionLiveness {
        session_id: String,
        value: crate::domain::session::subagents::SessionLiveness,
        raw: Value,
    },
    ExtensionNotification {
        message: String,
        level: ExtensionNotificationLevel,
        raw: Value,
    },
    ExtensionStatus {
        key: String,
        text: Option<String>,
        raw: Value,
    },
    ExtensionWidget {
        key: String,
        lines: Option<Vec<String>>,
        placement: Option<String>,
        raw: Value,
    },
    ExtensionTitle {
        title: String,
        raw: Value,
    },
    ExtensionEditorText {
        text: String,
        raw: Value,
    },
    ExtensionError {
        message: String,
        raw: Value,
    },
    BashUpdate {
        raw: Value,
    },
    Diagnostic {
        message: String,
        origin: DiagnosticOrigin,
    },
    Unknown(Value),
}

impl PiEvent {
    /// Admission also requires an observed parent settlement and no semantic work.
    pub fn establishes_runtime_quiescence(&self) -> bool {
        matches!(self, Self::AgentSettled)
            || matches!(self, Self::SessionLiveness { value, .. }
                if !value.active && value.subagents_registered)
    }
}

pub(super) fn prepare_message(message: &mut NormalizedMessage) {
    crate::tools::annotate(message);
    if message.role == MessageRole::ToolResult
        && !message.is_error
        && message.detached_tool.is_none()
    {
        message.detached_tool =
            adapt_tool_result(&message.raw.value(), message.tool_call_id.as_deref());
    }
    if message.detached_custom.is_none() {
        let details = message.details.as_ref().map(|raw| raw.value());
        message.detached_custom =
            adapt_custom_message(message.custom_type.as_deref(), details.as_deref());
    }
}

pub(crate) fn unknown_session_event(raw: Value) -> SessionEvent {
    SessionEvent::Unknown {
        event_type: raw.get("type").and_then(Value::as_str).map(str::to_owned),
        raw,
    }
}

pub(super) fn into_session_event(event: PiEvent) -> SessionEvent {
    match event {
        PiEvent::SessionInfoChanged { name } => SessionEvent::SessionInfoChanged { name },
        PiEvent::ThinkingLevelChanged { level } => SessionEvent::ThinkingLevelChanged {
            level: level.as_str().to_owned(),
        },
        PiEvent::AgentStart => SessionEvent::AgentStart,
        PiEvent::AgentEnd { will_retry } => SessionEvent::AgentEnd { will_retry },
        PiEvent::AgentSettled => SessionEvent::AgentSettled,
        PiEvent::TurnStart => SessionEvent::TurnStart,
        PiEvent::TurnEnd { raw } => SessionEvent::TurnEnd { raw },
        PiEvent::MessageStart { mut message } => {
            prepare_message(&mut message);
            message.state = Some(crate::domain::session::activity::ActivityState::Running);
            SessionEvent::MessageStart { message }
        }
        PiEvent::MessageUpdate { delta } => SessionEvent::MessageUpdate { delta },
        PiEvent::MessageEnd { mut message } => {
            prepare_message(&mut message);
            SessionEvent::MessageEnd { message }
        }
        PiEvent::EntryAppended { entry } => SessionEvent::EntryAppended { entry },
        PiEvent::ToolStart {
            tool_call_id,
            tool_name,
            args,
        } => SessionEvent::ToolStart {
            tool_call_id,
            tool_name,
            args,
        },
        PiEvent::ToolUpdate {
            tool_call_id,
            tool_name,
            partial_result,
        } => SessionEvent::ToolUpdate {
            tool_call_id,
            tool_name,
            partial_result,
        },
        PiEvent::ToolEnd {
            tool_call_id,
            tool_name,
            result,
            is_error,
            execution_duration,
        } => {
            let projection = (!is_error)
                .then(|| adapt_tool_result(&result, Some(&tool_call_id)))
                .flatten();
            let state = crate::tools::result_state(&result, result.get("details"), is_error, false);
            SessionEvent::ToolEnd {
                state,
                tool_call_id,
                tool_name,
                result,
                is_error,
                execution_duration,
                projection,
            }
        }
        PiEvent::QueueUpdate {
            steering,
            follow_up,
        } => SessionEvent::QueueUpdate {
            steering,
            follow_up,
        },
        PiEvent::RetryStart { raw } => SessionEvent::RetryStart {
            retry: crate::domain::session::event::RetryInfo {
                attempt: raw.get("attempt").and_then(Value::as_u64),
                max_attempts: raw.get("maxAttempts").and_then(Value::as_u64),
                delay_ms: raw.get("delayMs").and_then(Value::as_u64),
            },
            raw,
        },
        PiEvent::RetryEnd { success, raw } => SessionEvent::RetryEnd {
            state: if success {
                crate::domain::ActivityState::Succeeded
            } else {
                crate::domain::ActivityState::Failed
            },
            success,
            raw,
        },
        PiEvent::CompactionStart { raw } => SessionEvent::CompactionStart { raw },
        PiEvent::CompactionEnd {
            result,
            aborted,
            will_retry,
            error_message,
            raw,
        } => {
            let result = result.and_then(super::normalize_compaction_result);
            let state = if aborted {
                crate::domain::ActivityState::Cancelled
            } else if will_retry {
                crate::domain::ActivityState::Queued
            } else if error_message.is_some() || result.is_none() {
                crate::domain::ActivityState::Failed
            } else {
                crate::domain::ActivityState::Succeeded
            };
            SessionEvent::CompactionEnd {
                state,
                result,
                aborted,
                will_retry,
                error_message,
                raw,
            }
        }
        PiEvent::ExtensionRequest(request) => SessionEvent::ExtensionRequest(request),
        PiEvent::Subagents(event) => SessionEvent::Subagents(event),
        PiEvent::SessionLiveness { value, .. } => SessionEvent::SessionLiveness(value),
        PiEvent::ExtensionNotification {
            message,
            level,
            raw,
        } => SessionEvent::ExtensionNotification {
            message,
            level,
            raw,
        },
        PiEvent::ExtensionStatus { key, text, raw } => {
            SessionEvent::ExtensionStatus { key, text, raw }
        }
        PiEvent::ExtensionWidget {
            key,
            lines,
            placement,
            raw,
        } => SessionEvent::ExtensionWidget {
            key,
            lines,
            placement,
            raw,
        },
        PiEvent::ExtensionTitle { title, raw } => SessionEvent::ExtensionTitle { title, raw },
        PiEvent::ExtensionEditorText { text, raw } => {
            SessionEvent::ExtensionEditorText { text, raw }
        }
        PiEvent::ExtensionError { message, raw } => SessionEvent::ExtensionError {
            message,
            event_type: raw.get("type").and_then(Value::as_str).map(str::to_owned),
            raw,
        },
        PiEvent::BashUpdate { raw } => SessionEvent::BashUpdate {
            activity_id: raw
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("direct-bash")
                .to_owned(),
            raw,
        },
        PiEvent::Diagnostic { message, origin } => SessionEvent::Diagnostic { message, origin },
        PiEvent::Unknown(raw) => unknown_session_event(raw),
    }
}
