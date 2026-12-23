//! Per-panel localization and presentation-only mapping of semantic states.
use std::sync::{Arc, Mutex};

use octarium_domain::{
    ActivityState, ConversationPhase, RuntimeState,
    session::{
        hook::HookState,
        message::{ExtensionMethod, MessageRole},
    },
    settings::locale::SupportedLocale,
};
use octarium_i18n::{
    I18n,
    message::{MessageId, UiText, UiValue},
};

use crate::presentation::InformationModel;

#[derive(Clone)]
pub struct SessionLocale(Arc<Mutex<I18n>>);

impl SessionLocale {
    pub fn new(locale: SupportedLocale) -> Self {
        Self(Arc::new(Mutex::new(I18n::new(locale))))
    }

    pub fn set_locale(&self, locale: SupportedLocale) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_locale(locale);
    }

    pub fn locale(&self) -> SupportedLocale {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).locale()
    }

    pub fn text(&self, id: MessageId) -> String {
        self.tr(id, &[])
    }

    pub fn tr(&self, id: MessageId, args: &[(&'static str, UiValue)]) -> String {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .tr(id, args)
    }

    pub fn render(&self, text: &UiText) -> String {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .render(text)
    }
}

pub fn runtime(state: &RuntimeState) -> MessageId {
    match state {
        RuntimeState::Dormant => MessageId::SessionRuntimeIdle,
        RuntimeState::Starting => MessageId::SessionRuntimeStarting,
        RuntimeState::Idle => MessageId::SessionRuntimeReady,
        RuntimeState::Running => MessageId::SessionRuntimeRunning,
        RuntimeState::WaitingForInput => MessageId::SessionRuntimeWaiting,
        RuntimeState::Retrying => MessageId::SessionRuntimeRetrying,
        RuntimeState::Compacting => MessageId::SessionRuntimeCompacting,
        RuntimeState::Stopping => MessageId::SessionRuntimeStopping,
        RuntimeState::Crashed { .. } => MessageId::SessionRuntimeCrashed,
    }
}

pub fn phase(phase: &ConversationPhase) -> Option<MessageId> {
    Some(match phase {
        ConversationPhase::Settled => return None,
        ConversationPhase::Queued => MessageId::SessionPhaseQueued,
        ConversationPhase::Streaming => MessageId::SessionPhaseStreaming,
        ConversationPhase::Retrying => MessageId::SessionPhaseRetrying,
        ConversationPhase::Compacting => MessageId::SessionPhaseCompacting,
        ConversationPhase::WaitingForInput => MessageId::SessionPhaseWaiting,
        ConversationPhase::Failed => MessageId::SessionPhaseFailed,
        ConversationPhase::Aborted => MessageId::SessionPhaseAborted,
    })
}

pub fn activity_state(state: ActivityState) -> MessageId {
    match state {
        ActivityState::Queued => MessageId::SessionActivityQueued,
        ActivityState::Running => MessageId::SessionActivityRunning,
        ActivityState::WaitingForInput => MessageId::SessionActivityWaiting,
        ActivityState::Succeeded => MessageId::SessionActivityDone,
        ActivityState::Failed => MessageId::SessionActivityFailed,
        ActivityState::Cancelled => MessageId::SessionActivityCancelled,
        ActivityState::Interrupted => MessageId::SessionActivityInterrupted,
    }
}

pub fn hook_state(state: HookState, live: bool) -> MessageId {
    match state {
        HookState::Running if !live => MessageId::SessionHookObservedRunning,
        HookState::Running => MessageId::SessionHookRunning,
        HookState::Completed => MessageId::SessionHookCompleted,
        HookState::Failed => MessageId::SessionHookFailed,
        HookState::Blocked => MessageId::SessionHookBlocked,
        HookState::Stopped => MessageId::SessionHookStopped,
    }
}

pub fn role(role: &MessageRole) -> Option<MessageId> {
    Some(match role {
        MessageRole::System => MessageId::SessionRoleSystem,
        MessageRole::User => MessageId::SessionRoleUser,
        MessageRole::Assistant => MessageId::SessionRoleAssistant,
        MessageRole::ToolResult => MessageId::SessionRoleToolResult,
        MessageRole::BashExecution => MessageId::SessionRoleBash,
        MessageRole::BranchSummary => MessageId::SessionRoleBranchSummary,
        MessageRole::CompactionSummary => MessageId::SessionRoleCompactionSummary,
        MessageRole::Custom(_) | MessageRole::Unknown(_) => return None,
    })
}

/// Original information-kind label, independent of native icons or painting.
/// Keep result-only tools distinct from invocations and preserve reported hook
/// and notification semantics instead of substituting generic native titles.
pub fn information(info: &InformationModel, locale: &SessionLocale) -> String {
    use octarium_domain::session::message::ExtensionNotificationLevel;

    use crate::presentation::{InformationKind, SectionKind};
    match &info.kind {
        InformationKind::ExecutionCode | InformationKind::CodePreview => {
            locale.text(MessageId::SessionPayloadCode)
        }
        InformationKind::Tool => locale.text(
            if info
                .sections
                .iter()
                .any(|section| section.kind == SectionKind::Input)
            {
                MessageId::SessionKindTool
            } else {
                MessageId::SessionRoleToolResult
            },
        ),
        InformationKind::Terminal => locale.text(MessageId::SessionRoleBash),
        InformationKind::Hook { state, live } => format!(
            "{} · {}",
            locale.text(MessageId::SessionHook),
            locale.text(hook_state(*state, *live))
        ),
        InformationKind::HookRetention { omitted } => locale.tr(
            MessageId::SessionHookRetention,
            &[("count", UiValue::Text(omitted.to_string()))],
        ),
        InformationKind::Compaction => locale.text(if info.state == Some(ActivityState::Running) {
            MessageId::SessionCompactionRunning
        } else {
            MessageId::SessionCompactionTitle
        }),
        InformationKind::Thinking => locale.text(MessageId::SessionThinking),
        InformationKind::Notice(ExtensionNotificationLevel::Info) => {
            locale.text(MessageId::SessionNotificationInfo)
        }
        InformationKind::Notice(ExtensionNotificationLevel::Warning) => {
            locale.text(MessageId::SessionNotificationWarning)
        }
        InformationKind::Notice(ExtensionNotificationLevel::Error) => {
            locale.text(MessageId::SessionNotificationError)
        }
        InformationKind::Notice(ExtensionNotificationLevel::Unknown(level)) => locale.tr(
            MessageId::SessionNotificationUnknown,
            &[("level", UiValue::Text(level.clone()))],
        ),
        InformationKind::SupervisorNotice(notice) => {
            use octarium_domain::session::message::SupervisorNoticeReason;
            locale.text(match notice.reason {
                SupervisorNoticeReason::Decision => MessageId::SessionSupervisorDecision,
                SupervisorNoticeReason::Interview => MessageId::SessionSupervisorInterview,
                SupervisorNoticeReason::Progress => MessageId::SessionSupervisorProgress,
            })
        }
        InformationKind::MessageNotice(notice) => {
            use octarium_domain::session::message::MessageNoticeKind;
            locale.text(match notice.kind {
                MessageNoticeKind::Info => MessageId::SessionNotificationInfo,
                MessageNoticeKind::Attention => MessageId::SessionNoticeAttention,
                MessageNoticeKind::LongRunning => MessageId::SessionNoticeLongRunning,
                MessageNoticeKind::Result => MessageId::SessionNoticeResult,
                MessageNoticeKind::DeliveryFailed => MessageId::SessionNoticeDeliveryFailed,
                MessageNoticeKind::DeliveryPartial => MessageId::SessionNoticeDeliveryPartial,
                MessageNoticeKind::DeliveryRecovered => MessageId::SessionNoticeDeliveryRecovered,
            })
        }
        InformationKind::Diagnostic(_) => locale.text(MessageId::SessionDiagnostic),
        InformationKind::MessageError => locale.text(MessageId::SessionMessageError),
        InformationKind::Marker(_) => info.label.clone().unwrap_or_default(),
        InformationKind::Image => locale.text(MessageId::SessionImageUnknownType),
        InformationKind::Raw => locale.text(MessageId::SessionRawRecord),
        InformationKind::Message(message_role) => role(message_role)
            .map(|id| locale.text(id))
            .unwrap_or_else(|| message_role.label().to_owned()),
    }
}

/// Format only neutral adapter-supplied display facts. Neither producer prose
/// nor raw detail JSON determines available controls or execution state.
pub(super) fn notice_summary(
    notice: &octarium_domain::session::message::MessageNotice,
    locale: &SessionLocale,
) -> String {
    use octarium_domain::session::message::{MessageNoticeFact, MessageNoticeOutcome};
    let mut facts = notice
        .summary
        .iter()
        .take(3)
        .map(|fact| match fact {
            MessageNoticeFact::Text(text) => crate::tool_summary::bounded(text),
            MessageNoticeFact::Duration(elapsed) => crate::work_time::duration_text(*elapsed),
            MessageNoticeFact::Outcome { subject, outcome } => format!(
                "{} · {}",
                crate::tool_summary::bounded(subject),
                locale.text(match outcome {
                    MessageNoticeOutcome::Completed => MessageId::SessionNoticeOutcomeCompleted,
                    MessageNoticeOutcome::Failed => MessageId::SessionNoticeOutcomeFailed,
                    MessageNoticeOutcome::Paused => MessageId::SessionNoticeOutcomePaused,
                    MessageNoticeOutcome::Stopped => MessageId::SessionNoticeOutcomeStopped,
                })
            ),
        })
        .filter(|fact| !fact.is_empty())
        .collect::<Vec<_>>();
    if notice.summary.len() > 3 {
        facts.push(locale.tr(
            MessageId::SessionNoticeMore,
            &[(
                "count",
                UiValue::Unsigned((notice.summary.len() - 3) as u64),
            )],
        ));
    }
    facts.join(" · ")
}

pub fn extension_method(method: &ExtensionMethod) -> MessageId {
    match method {
        ExtensionMethod::Select => MessageId::SessionExtensionSelect,
        ExtensionMethod::Confirm => MessageId::SessionExtensionConfirm,
        ExtensionMethod::Input => MessageId::SessionExtensionInput,
        ExtensionMethod::Editor => MessageId::SessionExtensionEditor,
    }
}
