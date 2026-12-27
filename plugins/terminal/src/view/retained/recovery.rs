use std::{cell::RefCell, rc::Rc};

use morino_plugin_sdk::i18n::message::UiText;
use morino_ui_kit::design::FeedbackLevel;
use nsh_core::prelude::*;

use crate::view::{Kind, TerminalInputFailure, TerminalInputRecovery};

/// The action a persistent recovery toast offers.
#[derive(Clone)]
pub struct RecoveryToastAction {
    pub label: UiText,
    pub enabled: Rc<dyn Fn() -> bool>,
    pub invoke: Rc<dyn Fn()>,
}

/// What a recovery toast says. The host renders it; this crate owns no
/// notification stack.
#[derive(Clone)]
pub struct RecoveryToast {
    pub level: FeedbackLevel,
    pub message: UiText,
    pub detail: Option<UiText>,
    pub action: Option<RecoveryToastAction>,
}

impl Kind {
    /// Keep one persistent action for the exact failure of this mount.
    pub fn register_input_recovery(
        &self,
        recovery: TerminalInputRecovery,
        show: impl Fn(u64, RecoveryToast) + 'static,
        dismiss: impl Fn(u64) + 'static,
    ) {
        let dismiss = Rc::new(dismiss);
        let last = Rc::new(RefCell::new(None::<TerminalInputFailure>));
        let retiring = last.clone();
        let dismiss_on_cleanup = dismiss.clone();
        cleanup(move || {
            if let Some(failure) = retiring.borrow_mut().take() {
                dismiss_on_cleanup(failure.id);
            }
        });
        let owner = Owner::current();
        effect(move || {
            let failure = recovery.failure.get();
            if *last.borrow() == failure {
                return;
            }
            let previous = last.replace(failure.clone());
            if let Some(previous) = previous
                && failure.as_ref().is_none_or(|next| next.id != previous.id)
            {
                dismiss(previous.id);
            }
            if let Some(failure) = failure {
                let id = failure.id;
                let can_resume = recovery.can_resume;
                let current = recovery.failure;
                let resume = recovery.resume.clone();
                let enabled = Rc::new(move || {
                    owner.is_live()
                        && can_resume.get()
                        && current.get().is_some_and(|failure| failure.id == id)
                });
                show(
                    id,
                    RecoveryToast {
                        level: FeedbackLevel::Error,
                        message: UiText::from_ref(
                            crate::i18n::TerminalMessage::TerminalInputPaused,
                        ),
                        detail: Some(UiText::Verbatim(failure.message)),
                        action: Some(RecoveryToastAction {
                            label: UiText::from_ref(
                                crate::i18n::TerminalMessage::TerminalResumeAction,
                            ),
                            enabled: enabled.clone(),
                            invoke: Rc::new(move || {
                                if enabled() {
                                    resume(id);
                                }
                            }),
                        }),
                    },
                );
            }
        });
    }
}
