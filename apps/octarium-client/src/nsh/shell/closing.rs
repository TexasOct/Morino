//! Shell close-queue polling, window-close orchestration, and confirmation modal.

use std::rc::Rc;

use nsh_core::prelude::*;
use octarium_i18n::message::{MessageId, UiText};
use octarium_ui_surface::frame::{
    CloseOutcome, ClosePhase,
    close::{CloseDecision, CloseKind, ClosePrompt},
};

use super::ShellState;

/// Which window-level close confirmation copy applies to this exit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::nsh) enum WindowClosePrompt {
    CloseWindow,
    QuitClient,
    QuitService,
}

impl WindowClosePrompt {
    fn prompt(self) -> ClosePrompt {
        let (title, detail, confirm) = match self {
            Self::CloseWindow => (
                MessageId::WindowConfirmCloseTitle,
                MessageId::WindowConfirmCloseDetail,
                MessageId::WindowConfirmCloseAction,
            ),
            Self::QuitClient => (
                MessageId::WindowConfirmQuitTitle,
                MessageId::WindowConfirmQuitDetail,
                MessageId::WindowConfirmQuitAction,
            ),
            Self::QuitService => (
                MessageId::WindowConfirmQuitServiceTitle,
                MessageId::WindowConfirmQuitServiceDetail,
                MessageId::WindowConfirmQuitServiceAction,
            ),
        };
        ClosePrompt::new(
            UiText::message(title),
            UiText::message(confirm),
            UiText::message(MessageId::WindowCloseCancel),
        )
        .with_detail(UiText::message(detail))
    }
}

pub(super) fn install_poller(shell: &ShellState) {
    let current = shell.clone();
    let closing = computed(move || {
        current.read(|s| {
            s.close_queue()
                .entries()
                .iter()
                .any(|entry| entry.phase == ClosePhase::Running)
        })
    });
    let current = shell.clone();
    effect(move || {
        if closing.get() {
            let current = current.clone();
            spawn(async move {
                while closing.get_untracked() {
                    nsh_core::element::timer(std::time::Duration::from_millis(50)).await;
                    if !closing.get_untracked() {
                        break;
                    }
                    current.owner.run(|| {
                        let outcomes = current.frame.borrow_mut().state_mut().poll_close();
                        if !outcomes.is_empty() {
                            if outcomes.iter().any(|o| {
                                matches!(o, CloseOutcome::Cancelled(_) | CloseOutcome::Failed(_, _))
                            }) {
                                current.window_close_cancelled.set(true);
                            }
                            batch(|| {
                                let mut frame = current.frame.borrow_mut();
                                current.refresh(&mut frame);
                            });
                            current.settle_window_close();
                        }
                    });
                }
            });
        }
    });
}

impl ShellState {
    pub fn close_pending(&self) -> bool {
        self.read(|s| s.close_queue().pending() != 0)
    }

    pub fn has_pending_window_close(&self) -> bool {
        self.pending_window_close.borrow().is_some()
    }

    /// Coordinate window close or quit across any panels that need confirmation or async shutdown.
    ///
    /// Window-level close confirms work loss but never removes panels: the tab
    /// layout stays intact so reopening the window or app restores it. Only
    /// file save/discard decisions run as jobs before proceeding.
    pub fn request_window_close(
        &self,
        kind: WindowClosePrompt,
        on_proceed: Rc<dyn Fn()>,
        on_cancel: Rc<dyn Fn()>,
    ) {
        if self.has_pending_window_close() || self.close_pending() {
            return;
        }
        let confirmable: Vec<_> = self.read(|s| {
            s.instances()
                .filter(|instance| instance.instance.close_kind() != CloseKind::Direct)
                .map(|instance| instance.key.clone())
                .collect()
        });
        if confirmable.is_empty() {
            on_proceed();
            return;
        }
        self.window_close_cancelled.set(false);
        *self.pending_window_close.borrow_mut() = Some((on_proceed, on_cancel));
        let prompt = kind.prompt();
        self.mutate(|f| {
            if f.state_mut()
                .request_window_close_many(&confirmable, prompt)
                .is_err()
            {
                self.window_close_cancelled.set(true);
            }
        });
        self.settle_window_close();
    }

    pub(super) fn settle_window_close(&self) {
        if self.frame.borrow().state().close_queue().pending() > 0 {
            return;
        }
        let Some((on_proceed, on_cancel)) = self.pending_window_close.borrow_mut().take() else {
            return;
        };
        if self.window_close_cancelled.replace(false) {
            on_cancel();
        } else {
            on_proceed();
        }
    }

    pub(super) fn cancel_all_close(&self) {
        self.window_close_cancelled.set(true);
        self.mutate(|f| f.state_mut().cancel_close());
        self.settle_window_close();
    }

    pub fn confirmation(&self, copy: crate::nsh::app::Locale) -> AnyElement {
        let current = self.clone();
        let prompt = computed(move || current.read(|s| s.close_queue().summary()));
        let cancel = self.clone();
        let confirm = self.clone();
        when(
            move || prompt.get().is_some(),
            move || {
                let cancel = cancel.clone();
                let confirm = confirm.clone();
                let render = move |text| copy.with(|i| i.borrow_mut().render(&text));
                let decide = confirm.read(|s| {
                    s.close_queue().entries().iter().any(|entry| {
                        entry.phase == ClosePhase::AwaitingConfirmation
                            && entry.job.as_ref().is_some_and(|job| job.needs_decision())
                    })
                });
                let discard = confirm.clone();
                let extra = decide.then(|| {
                    octarium_ui_kit::button::button(
                        octarium_ui_kit::button::ButtonTone::Ghost,
                        octarium_ui_kit::button::ButtonSize::Medium,
                    )
                    .accessibility_label(move || {
                        Some(render(UiText::message(MessageId::FileDiscardAndClose)).into())
                    })
                    .child(text(move || {
                        render(UiText::message(MessageId::FileDiscardAndClose))
                    }))
                    .on_press(move || {
                        discard.mutate(|f| f.state_mut().decide_close(CloseDecision::Discard));
                        discard.settle_window_close();
                    })
                    .into_element()
                });
                octarium_ui_kit::dialog::confirm_dialog(
                    10,
                    "surface-close",
                    "alert-circle",
                    move || prompt.get().map(|p| render(p.title)).unwrap_or_default(),
                    move || {
                        prompt
                            .get()
                            .map(|p| {
                                p.detail
                                    .into_iter()
                                    .chain(p.items.into_iter().map(|item| item.label))
                                    .map(render)
                                    .collect::<Vec<_>>()
                                    .join("\n")
                            })
                            .unwrap_or_default()
                    },
                    move || {
                        prompt
                            .get()
                            .map(|p| render(p.cancel_label))
                            .unwrap_or_default()
                    },
                    move || {
                        if decide {
                            render(UiText::message(MessageId::FileSaveAndClose))
                        } else {
                            prompt
                                .get()
                                .map(|p| render(p.confirm_label))
                                .unwrap_or_default()
                        }
                    },
                    None,
                    || false,
                    extra,
                    move || cancel.cancel_all_close(),
                    move || {
                        confirm.mutate(|f| {
                            if decide {
                                f.state_mut().decide_close(CloseDecision::Save);
                            } else {
                                f.state_mut().confirm_close();
                            }
                        });
                        confirm.settle_window_close();
                    },
                )
            },
        )
        .into_element()
    }
}
