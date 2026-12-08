//! The window's close decisions, handed to the shared presenter.
//!
//! Backend owners consume Pending requests and publish exact typed results;
//! presentation never interprets disappearance or IPC admission as success.
use std::{cell::RefCell, rc::Rc};

use nsh_core::prelude::*;
use octarium_i18n::{
    I18n,
    message::{MessageId, UiText},
};
use octarium_ui_window::{
    closing::{CloseDialogEntry, ClosePhase, ClosePrompt, CloseSource, close_presenter},
    window::close::CloseDecision,
};

use crate::nsh::window::{ViewState, pane::projection::Pane};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Decision {
    Close(u64),
    Window(u64),
    Terminal(u64),
    Unavailable,
}

#[cfg(test)]
mod tests;

type Copy = ReadSignal<Rc<RefCell<I18n>>>;

fn terminal_prompt(
    projection: ReadSignal<
        std::collections::HashMap<u64, octarium_ui_terminal::view::TabProjection>,
    >,
    id: u64,
) -> ClosePrompt {
    projection.with(|entries| octarium_ui_terminal::view::terminal_close_prompt(entries.get(&id)))
}

/// The client's close custody: queue, window close and projected terminals.
#[derive(Clone)]
struct Decisions {
    state: ViewState,
}

impl CloseSource for Decisions {
    type Id = Decision;

    /// A foreground form keeps focus until dismissed. Deferral does not cancel
    /// a close or discard its original receipt/decision custody.
    fn suspended(&self) -> Memo<bool> {
        let naming = self.state.naming;
        let files = self.state.files_window().creation.active();
        computed(move || {
            naming.with(|n| n.as_ref().is_some_and(|n| n.visible.get()))
                || files.with(|f| f.as_ref().is_some_and(|f| f.visible.get()))
        })
    }

    fn blocked(&self) -> Memo<bool> {
        let suspended = self.suspended();
        let state = self.state.clone();
        computed(move || suspended.get() || state.navigation_blocked())
    }

    fn foreground(&self) -> Option<Decision> {
        let state = &self.state;
        let queue = state.closes;
        let window_close = state.window_close.pending();
        let projection = state.terminal_window().mounts.projections();
        let decisions = state.close_decisions;
        window_close
            .with(|w| w.as_ref().map(|req| Decision::Window(req.id)))
            .or_else(|| {
                queue.with(|q| {
                    decisions
                        .with(|ids| q.foreground(ids).map(|r| Decision::Close(r.id)))
                        .or_else(|| q.unavailable.then_some(Decision::Unavailable))
                })
            })
            .or_else(|| {
                projection.with(|p| {
                    p.values()
                        .find(|p| p.actions.confirmation_open.get())
                        .map(|p| Decision::Terminal(p.request))
                })
            })
    }

    fn entry(&self, decision: Decision) -> CloseDialogEntry {
        let state = self.state.clone();
        let queue = state.closes;
        let window_close = state.window_close.pending();
        let projection = state.terminal_window().mounts.projections();
        let decisions = state.close_decisions;
        let blocked = self.blocked();
        let request = computed(move || {
            queue.with(|q| match decision {
                Decision::Close(id) => q.requests.iter().find(|r| r.id == id).cloned(),
                _ => None,
            })
        });
        let window_request = computed(move || {
            window_close.with(|w| match decision {
                Decision::Window(id) => w.as_ref().filter(|r| r.id == id).cloned(),
                _ => None,
            })
        });
        let terminal_actions = {
            move || match decision {
                Decision::Terminal(id) => {
                    projection.with(|p| p.get(&id).map(|p| p.actions.clone()))
                }
                _ => None,
            }
        };
        let needs_decision = computed(move || match decision {
            Decision::Close(id) => decisions.with(|ids| ids.contains(&id)),
            _ => false,
        });
        let prompt = computed(move || match decision {
            Decision::Close(_) => request.with(|r| {
                r.as_ref().map_or_else(
                    || {
                        ClosePrompt::new(
                            UiText::message(MessageId::WorkspaceClosePane),
                            UiText::message(MessageId::WorkspaceCloseUnavailable),
                        )
                        .with_danger(false)
                        .with_icon("alert-circle")
                    },
                    |r| r.prompt.clone(),
                )
            }),
            Decision::Window(_) => window_request.with(|w| {
                w.as_ref().map_or_else(
                    || {
                        ClosePrompt::new(
                            UiText::message(MessageId::WindowConfirmCloseTitle),
                            UiText::message(MessageId::WindowConfirmCloseDetail),
                        )
                    },
                    |w| w.prompt.clone(),
                )
            }),
            Decision::Terminal(id) => terminal_prompt(projection, id),
            Decision::Unavailable => ClosePrompt::new(
                UiText::message(MessageId::WorkspaceCloseTab),
                UiText::message(MessageId::WorkspaceCloseUnavailable),
            )
            .with_danger(false)
            .with_icon("alert-circle"),
        });
        let phase = computed(move || match decision {
            Decision::Close(_) => request.with(|r| r.as_ref().map(|r| r.phase.clone())),
            Decision::Window(_) => {
                window_request.with(|w| w.as_ref().map(|_| ClosePhase::Confirming))
            }
            Decision::Terminal(_) => terminal_actions()
                .and_then(|a| a.close_decision.get())
                .map(|d| d.phase.close_phase()),
            Decision::Unavailable => None,
        });
        let can_cancel = computed(move || {
            !blocked.get()
                && (needs_decision.get()
                    || match decision {
                        Decision::Close(_) => request.with(|r| {
                            r.as_ref().is_some_and(|r| {
                                matches!(r.phase, ClosePhase::Confirming | ClosePhase::Failed(_))
                            })
                        }),
                        Decision::Window(_) => window_request.with(|w| w.is_some()),
                        Decision::Terminal(_) => {
                            terminal_actions().is_some_and(|a| a.can_cancel_close.get())
                        }
                        Decision::Unavailable => true,
                    })
        });
        let can_confirm = computed(move || {
            !blocked.get()
                && !needs_decision.get()
                && match decision {
                    Decision::Close(_) => request.with(|r| {
                        r.as_ref()
                            .is_some_and(|r| r.phase == ClosePhase::Confirming)
                    }),
                    Decision::Window(_) => window_request.with(|w| w.is_some()),
                    Decision::Terminal(_) => {
                        terminal_actions().is_some_and(|a| a.can_confirm_close.get())
                    }
                    Decision::Unavailable => false,
                }
        });
        let cancel_state = state.clone();
        let confirm_state = state.clone();
        let decide_state = state.clone();
        CloseDialogEntry {
            prompt,
            phase,
            needs_decision,
            unavailable: decision == Decision::Unavailable,
            escape_to_cancel: matches!(decision, Decision::Terminal(_)),
            can_cancel,
            can_confirm,
            cancel: Rc::new(move || match decision {
                Decision::Close(id) => {
                    if let Some(r) = request.get() {
                        Pane::new(&cancel_state.for_leaf(r.capture.leaf.0)).cancel_close(id);
                    }
                }
                Decision::Window(_) => cancel_state.cancel_window_close(),
                Decision::Terminal(_) => {
                    if let Some(a) = terminal_actions() {
                        (a.cancel_close)();
                    }
                }
                Decision::Unavailable => queue.update(|q| q.unavailable = false),
            }),
            confirm: Rc::new(move || match decision {
                Decision::Close(id) => {
                    if let Some(r) = request.get() {
                        Pane::new(&confirm_state.for_leaf(r.capture.leaf.0)).confirm_close(id);
                    }
                }
                Decision::Window(_) => confirm_state.confirm_window_close(),
                Decision::Terminal(_) => {
                    if let Some(a) = terminal_actions() {
                        (a.confirm_close)();
                    }
                }
                Decision::Unavailable => {}
            }),
            decide: Rc::new(move |choice: CloseDecision| {
                if let Decision::Close(id) = decision {
                    decide_state.decide_close(id, choice);
                }
            }),
        }
    }
}

/// One foreground decision per window. Silent closes stay offscreen unless
/// the resource needs a choice or reports a failed/unknown result.
pub(crate) fn close(state: ViewState, copy: Copy) -> impl IntoElement {
    close_presenter(Decisions { state }, copy)
}
