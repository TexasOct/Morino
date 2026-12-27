//! Per-panel localization and presentation-only mapping of semantic states.
use std::sync::{Arc, Mutex};

use morino_domain::{
    ActivityState, ConversationPhase, RuntimeState,
    session::{
        hook::HookState,
        message::{ExtensionMethod, MessageRole},
    },
    settings::locale::SupportedLocale,
};
use morino_plugin_sdk::i18n::{
    I18n,
    message::{UiText, UiValue},
};

use crate::message::presentation::InformationModel;

#[derive(Clone)]
pub struct SessionLocale(Arc<Mutex<I18n>>);

impl SessionLocale {
    pub fn new(locale: SupportedLocale) -> Self {
        crate::i18n::register();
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

    pub fn text(&self, id: impl Into<morino_plugin_sdk::i18n::message::MessageRef>) -> String {
        self.tr(id, &[])
    }

    pub fn tr(
        &self,
        id: impl Into<morino_plugin_sdk::i18n::message::MessageRef>,
        args: &[(&'static str, UiValue)],
    ) -> String {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .tr_ref(id, args)
    }

    pub fn render(&self, text: &UiText) -> String {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .render(text)
    }
}

pub fn runtime(state: &RuntimeState) -> crate::i18n::SessionsMessage {
    match state {
        RuntimeState::Dormant => crate::i18n::SessionsMessage::SessionRuntimeIdle,
        RuntimeState::Starting => crate::i18n::SessionsMessage::SessionRuntimeStarting,
        RuntimeState::Idle => crate::i18n::SessionsMessage::SessionRuntimeReady,
        RuntimeState::Running => crate::i18n::SessionsMessage::SessionRuntimeRunning,
        RuntimeState::WaitingForInput => crate::i18n::SessionsMessage::SessionRuntimeWaiting,
        RuntimeState::Retrying => crate::i18n::SessionsMessage::SessionRuntimeRetrying,
        RuntimeState::Compacting => crate::i18n::SessionsMessage::SessionRuntimeCompacting,
        RuntimeState::Stopping => crate::i18n::SessionsMessage::SessionRuntimeStopping,
        RuntimeState::Crashed { .. } => crate::i18n::SessionsMessage::SessionRuntimeCrashed,
    }
}

pub fn phase(phase: &ConversationPhase) -> Option<crate::i18n::SessionsMessage> {
    Some(match phase {
        ConversationPhase::Settled => return None,
        ConversationPhase::Queued => crate::i18n::SessionsMessage::SessionPhaseQueued,
        ConversationPhase::Streaming => crate::i18n::SessionsMessage::SessionPhaseStreaming,
        ConversationPhase::Retrying => crate::i18n::SessionsMessage::SessionPhaseRetrying,
        ConversationPhase::Compacting => crate::i18n::SessionsMessage::SessionPhaseCompacting,
        ConversationPhase::WaitingForInput => crate::i18n::SessionsMessage::SessionPhaseWaiting,
        ConversationPhase::Failed => crate::i18n::SessionsMessage::SessionPhaseFailed,
        ConversationPhase::Aborted => crate::i18n::SessionsMessage::SessionPhaseAborted,
    })
}

pub fn activity_state(state: ActivityState) -> crate::i18n::SessionsMessage {
    match state {
        ActivityState::Queued => crate::i18n::SessionsMessage::SessionActivityQueued,
        ActivityState::Running => crate::i18n::SessionsMessage::SessionActivityRunning,
        ActivityState::WaitingForInput => crate::i18n::SessionsMessage::SessionActivityWaiting,
        ActivityState::Succeeded => crate::i18n::SessionsMessage::SessionActivityDone,
        ActivityState::Failed => crate::i18n::SessionsMessage::SessionActivityFailed,
        ActivityState::Cancelled => crate::i18n::SessionsMessage::SessionActivityCancelled,
        ActivityState::Interrupted => crate::i18n::SessionsMessage::SessionActivityInterrupted,
    }
}

pub fn hook_state(state: HookState, live: bool) -> crate::i18n::SessionsMessage {
    match state {
        HookState::Running if !live => crate::i18n::SessionsMessage::SessionHookObservedRunning,
        HookState::Running => crate::i18n::SessionsMessage::SessionHookRunning,
        HookState::Completed => crate::i18n::SessionsMessage::SessionHookCompleted,
        HookState::Failed => crate::i18n::SessionsMessage::SessionHookFailed,
        HookState::Blocked => crate::i18n::SessionsMessage::SessionHookBlocked,
        HookState::Stopped => crate::i18n::SessionsMessage::SessionHookStopped,
    }
}

pub fn role(role: &MessageRole) -> Option<crate::i18n::SessionsMessage> {
    Some(match role {
        MessageRole::System => crate::i18n::SessionsMessage::SessionRoleSystem,
        MessageRole::User => crate::i18n::SessionsMessage::SessionRoleUser,
        MessageRole::Assistant => crate::i18n::SessionsMessage::SessionRoleAssistant,
        MessageRole::ToolResult => crate::i18n::SessionsMessage::SessionRoleToolResult,
        MessageRole::BashExecution => crate::i18n::SessionsMessage::SessionRoleBash,
        MessageRole::BranchSummary => crate::i18n::SessionsMessage::SessionRoleBranchSummary,
        MessageRole::CompactionSummary => {
            crate::i18n::SessionsMessage::SessionRoleCompactionSummary
        }
        MessageRole::Custom(_) | MessageRole::Unknown(_) => return None,
    })
}

/// Original information-kind label, independent of native icons or painting.
/// Keep result-only tools distinct from invocations and preserve reported hook
/// and notification semantics instead of substituting generic native titles.
pub fn information(info: &InformationModel, locale: &SessionLocale) -> String {
    use morino_domain::session::message::ExtensionNotificationLevel;

    use crate::message::presentation::{InformationKind, SectionKind};
    match &info.kind {
        InformationKind::ExecutionCode | InformationKind::CodePreview => {
            locale.text(crate::i18n::SessionsMessage::SessionPayloadCode)
        }
        InformationKind::Tool => locale.text(
            if info
                .sections
                .iter()
                .any(|section| section.kind == SectionKind::Input)
            {
                crate::i18n::SessionsMessage::SessionKindTool
            } else {
                crate::i18n::SessionsMessage::SessionRoleToolResult
            },
        ),
        InformationKind::Terminal => locale.text(crate::i18n::SessionsMessage::SessionRoleBash),
        InformationKind::Hook { state, live } => format!(
            "{} · {}",
            locale.text(crate::i18n::SessionsMessage::SessionHook),
            locale.text(hook_state(*state, *live))
        ),
        InformationKind::HookRetention { omitted } => locale.tr(
            crate::i18n::SessionsMessage::SessionHookRetention,
            &[("count", UiValue::Text(omitted.to_string()))],
        ),
        InformationKind::Compaction => locale.text(if info.state == Some(ActivityState::Running) {
            crate::i18n::SessionsMessage::SessionCompactionRunning
        } else {
            crate::i18n::SessionsMessage::SessionCompactionTitle
        }),
        InformationKind::Thinking => locale.text(crate::i18n::SessionsMessage::SessionThinking),
        InformationKind::Notice(ExtensionNotificationLevel::Info) => {
            locale.text(crate::i18n::SessionsMessage::SessionNotificationInfo)
        }
        InformationKind::Notice(ExtensionNotificationLevel::Warning) => {
            locale.text(crate::i18n::SessionsMessage::SessionNotificationWarning)
        }
        InformationKind::Notice(ExtensionNotificationLevel::Error) => {
            locale.text(crate::i18n::SessionsMessage::SessionNotificationError)
        }
        InformationKind::Notice(ExtensionNotificationLevel::Unknown(level)) => locale.tr(
            crate::i18n::SessionsMessage::SessionNotificationUnknown,
            &[("level", UiValue::Text(level.clone()))],
        ),
        InformationKind::SupervisorNotice(notice) => {
            use morino_domain::session::message::SupervisorNoticeReason;
            locale.text(match notice.reason {
                SupervisorNoticeReason::Decision => {
                    crate::i18n::SessionsMessage::SessionSupervisorDecision
                }
                SupervisorNoticeReason::Interview => {
                    crate::i18n::SessionsMessage::SessionSupervisorInterview
                }
                SupervisorNoticeReason::Progress => {
                    crate::i18n::SessionsMessage::SessionSupervisorProgress
                }
            })
        }
        InformationKind::MessageNotice(notice) => {
            use morino_domain::session::message::MessageNoticeKind;
            locale.text(match notice.kind {
                MessageNoticeKind::Info => crate::i18n::SessionsMessage::SessionNotificationInfo,
                MessageNoticeKind::Attention => {
                    crate::i18n::SessionsMessage::SessionNoticeAttention
                }
                MessageNoticeKind::LongRunning => {
                    crate::i18n::SessionsMessage::SessionNoticeLongRunning
                }
                MessageNoticeKind::Result => crate::i18n::SessionsMessage::SessionNoticeResult,
                MessageNoticeKind::DeliveryFailed => {
                    crate::i18n::SessionsMessage::SessionNoticeDeliveryFailed
                }
                MessageNoticeKind::DeliveryPartial => {
                    crate::i18n::SessionsMessage::SessionNoticeDeliveryPartial
                }
                MessageNoticeKind::DeliveryRecovered => {
                    crate::i18n::SessionsMessage::SessionNoticeDeliveryRecovered
                }
            })
        }
        InformationKind::Diagnostic(_) => {
            locale.text(crate::i18n::SessionsMessage::SessionDiagnostic)
        }
        InformationKind::MessageError => {
            locale.text(crate::i18n::SessionsMessage::SessionMessageError)
        }
        InformationKind::Marker(_) => info.label.clone().unwrap_or_default(),
        InformationKind::Image => {
            locale.text(crate::i18n::SessionsMessage::SessionImageUnknownType)
        }
        InformationKind::Raw => locale.text(crate::i18n::SessionsMessage::SessionRawRecord),
        InformationKind::Message(message_role) => role(message_role)
            .map(|id| locale.text(id))
            .unwrap_or_else(|| message_role.label().to_owned()),
    }
}

/// Format only neutral adapter-supplied display facts. Neither producer prose
/// nor raw detail JSON determines available controls or execution state.
pub(super) fn notice_summary(
    notice: &morino_domain::session::message::MessageNotice,
    locale: &SessionLocale,
) -> String {
    use morino_domain::session::message::{MessageNoticeFact, MessageNoticeOutcome};
    let mut facts = notice
        .summary
        .iter()
        .take(3)
        .map(|fact| match fact {
            MessageNoticeFact::Text(text) => crate::message::tool_summary::bounded(text),
            MessageNoticeFact::Duration(elapsed) => {
                crate::message::work_time::duration_text(*elapsed)
            }
            MessageNoticeFact::Outcome { subject, outcome } => format!(
                "{} · {}",
                crate::message::tool_summary::bounded(subject),
                locale.text(match outcome {
                    MessageNoticeOutcome::Completed =>
                        crate::i18n::SessionsMessage::SessionNoticeOutcomeCompleted,
                    MessageNoticeOutcome::Failed =>
                        crate::i18n::SessionsMessage::SessionNoticeOutcomeFailed,
                    MessageNoticeOutcome::Paused =>
                        crate::i18n::SessionsMessage::SessionNoticeOutcomePaused,
                    MessageNoticeOutcome::Stopped =>
                        crate::i18n::SessionsMessage::SessionNoticeOutcomeStopped,
                })
            ),
        })
        .filter(|fact| !fact.is_empty())
        .collect::<Vec<_>>();
    if notice.summary.len() > 3 {
        facts.push(locale.tr(
            crate::i18n::SessionsMessage::SessionNoticeMore,
            &[(
                "count",
                UiValue::Unsigned((notice.summary.len() - 3) as u64),
            )],
        ));
    }
    facts.join(" · ")
}

pub fn extension_method(method: &ExtensionMethod) -> crate::i18n::SessionsMessage {
    match method {
        ExtensionMethod::Select => crate::i18n::SessionsMessage::SessionExtensionSelect,
        ExtensionMethod::Confirm => crate::i18n::SessionsMessage::SessionExtensionConfirm,
        ExtensionMethod::Input => crate::i18n::SessionsMessage::SessionExtensionInput,
        ExtensionMethod::Editor => crate::i18n::SessionsMessage::SessionExtensionEditor,
    }
}
