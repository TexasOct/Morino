//! One window-level Dialog presenter over exact retained close captures and window closes.
//! Backend owner consumes Pending requests and publishes exact typed results;
//! presentation never interprets disappearance or IPC admission as success.
use std::{cell::RefCell, rc::Rc};

use nsh_core::prelude::*;
use octarium_i18n::{
    I18n,
    message::{MessageId, UiText, UiValue},
};
use octarium_ui_surface::{
    dialog,
    window::close::{ClosePhase, ClosePrompt, ClosePromptItem},
};
use octarium_ui_terminal::view::TerminalClosePhase;
use octarium_ui_theme::style::{self, ColorRole, ModernStyled, dimension, typography, weight};

use crate::nsh::window::{ViewState, pane::projection::Pane};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Decision {
    Close(u64),
    Window(u64),
    Terminal(u64),
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DialogTone {
    Info,
    Danger,
    Pending,
    Error,
}

#[cfg(test)]
mod tests;

fn render_text(copy: ReadSignal<Rc<RefCell<I18n>>>, text: &UiText) -> String {
    copy.with(|i| i.borrow_mut().render(text))
}

fn secondary_button(disabled: impl Fn() -> bool + 'static) -> nsh_base::ButtonElement {
    dialog::text_action(|| dialog::Action::Neutral).disabled(disabled)
}

fn soft_danger_button(disabled: impl Fn() -> bool + 'static) -> nsh_base::ButtonElement {
    dialog::text_action(|| dialog::Action::Danger).disabled(disabled)
}

fn primary_button(
    danger: impl Fn() -> bool + Copy + 'static,
    disabled: impl Fn() -> bool + 'static,
) -> nsh_base::ButtonElement {
    dialog::text_action(move || {
        if danger() {
            dialog::Action::Danger
        } else {
            dialog::Action::Primary
        }
    })
    .disabled(disabled)
}

fn terminal_prompt(
    projection: ReadSignal<
        std::collections::HashMap<u64, octarium_ui_terminal::view::TabProjection>,
    >,
    id: u64,
) -> ClosePrompt {
    projection.with(|entries| octarium_ui_terminal::view::terminal_close_prompt(entries.get(&id)))
}

/// One foreground decision per window. Silent closes stay offscreen unless
/// the resource needs a choice or reports a failed/unknown result.
pub(crate) fn close(state: ViewState, copy: ReadSignal<Rc<RefCell<I18n>>>) -> impl IntoElement {
    let queue = state.closes;
    let window_close = state.window_close.pending();
    let projection = state.terminal_window().mounts.projections();
    let decisions = state.close_decisions;
    let naming = state.naming;
    let files = state.files_window().creation.active();
    let naming_visible = computed(move || {
        naming.with(|n| n.as_ref().is_some_and(|n| n.visible.get()))
            || files.with(|f| f.as_ref().is_some_and(|f| f.visible.get()))
    });
    let top = computed(move || {
        // A foreground form keeps focus until it is dismissed. Deferral does not
        // cancel a close or discard its original receipt/decision custody.
        if naming_visible.get() {
            return None;
        }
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
    });
    each(
        move || top.get().into_iter().collect::<Vec<_>>(),
        |d| *d,
        move |decision, _| {
            octarium_ui_theme::occlusion::modal();
            let decision = decision.get_untracked();
            let guard = state.clone();
            let blocked = computed(move || naming_visible.get() || guard.navigation_blocked());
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
            let actions = move || {
                projection.with(|p| match decision {
                    Decision::Terminal(id) => p.get(&id).map(|p| p.actions.clone()),
                    _ => None,
                })
            };
            let decisions = state.close_decisions;
            let needs_decision = computed(move || match decision {
                Decision::Close(id) => decisions.with(|ids| ids.contains(&id)),
                _ => false,
            });
            let decision_state = state.clone();
            let decide: Rc<dyn Fn(octarium_ui_files::editor::EditorAction)> =
                Rc::new(move |action| {
                    if !blocked.get()
                        && let Decision::Close(id) = decision
                    {
                        decision_state.decide_file_close(id, action);
                    }
                });
            let save = decide.clone();
            let discard = decide.clone();
            let keep_open = decide.clone();
            let dismiss_file = decide.clone();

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

            let tone = computed(move || match decision {
                Decision::Unavailable => DialogTone::Error,
                Decision::Window(_) => {
                    if prompt.with(|p| p.danger) {
                        DialogTone::Danger
                    } else {
                        DialogTone::Info
                    }
                }
                Decision::Terminal(_) => match actions()
                    .and_then(|a| a.close_decision.get())
                    .map(|d| d.phase)
                {
                    Some(TerminalClosePhase::Pending) => DialogTone::Pending,
                    Some(TerminalClosePhase::Unknown(_) | TerminalClosePhase::Failed(_)) | None => {
                        DialogTone::Error
                    }
                    Some(TerminalClosePhase::Confirming) => DialogTone::Danger,
                },
                Decision::Close(_) => {
                    if needs_decision.get() {
                        DialogTone::Info
                    } else {
                        request.with(|r| match r.as_ref().map(|r| &r.phase) {
                            Some(ClosePhase::Pending) => DialogTone::Pending,
                            Some(ClosePhase::Unknown(_) | ClosePhase::Failed(_)) | None => {
                                DialogTone::Error
                            }
                            Some(ClosePhase::Confirming) => {
                                if prompt.with(|p| p.danger) {
                                    DialogTone::Danger
                                } else {
                                    DialogTone::Info
                                }
                            }
                        })
                    }
                }
            });

            let can_cancel = computed(move || {
                !blocked.get()
                    && (needs_decision.get()
                        || match decision {
                            Decision::Close(_) => request.with(|r| {
                                r.as_ref().is_some_and(|r| {
                                    matches!(
                                        r.phase,
                                        ClosePhase::Confirming | ClosePhase::Failed(_)
                                    )
                                })
                            }),
                            Decision::Window(_) => window_request.with(|w| w.is_some()),
                            Decision::Terminal(_) => {
                                actions().is_some_and(|a| a.can_cancel_close.get())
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
                            actions().is_some_and(|a| a.can_confirm_close.get())
                        }
                        Decision::Unavailable => false,
                    }
            });

            let cancel_state = state.clone();
            let cancel: Rc<dyn Fn()> = Rc::new(move || {
                if !can_cancel.get() {
                    return;
                }
                if needs_decision.get() {
                    dismiss_file(octarium_ui_files::editor::EditorAction::CancelClose);
                    return;
                }
                match decision {
                    Decision::Close(id) => {
                        if let Some(r) = request.get() {
                            Pane::new(&cancel_state.for_leaf(r.capture.leaf.0)).cancel_close(id);
                        }
                    }
                    Decision::Window(_) => {
                        cancel_state.cancel_window_close();
                    }
                    Decision::Terminal(_) => {
                        if let Some(a) = actions() {
                            (a.cancel_close)();
                        }
                    }
                    Decision::Unavailable => queue.update(|q| q.unavailable = false),
                }
            });

            let confirm_state = state.clone();
            let confirm = move || {
                if !can_confirm.get() {
                    return;
                }
                match decision {
                    Decision::Close(id) => {
                        if let Some(r) = request.get() {
                            Pane::new(&confirm_state.for_leaf(r.capture.leaf.0)).confirm_close(id);
                        }
                    }
                    Decision::Window(_) => {
                        confirm_state.confirm_window_close();
                    }
                    Decision::Terminal(_) => {
                        if let Some(a) = actions() {
                            (a.confirm_close)();
                        }
                    }
                    Decision::Unavailable => {}
                }
            };

            let title = move || prompt.with(|p| render_text(copy, &p.title));
            let detail = move || {
                if needs_decision.get() {
                    return prompt.with(|p| render_text(copy, &p.detail));
                }
                copy.with(|i| {
                    let mut i18n = i.borrow_mut();
                    match decision {
                        Decision::Terminal(_) => match actions()
                            .and_then(|a| a.close_decision.get())
                            .map(|d| d.phase)
                        {
                            Some(TerminalClosePhase::Confirming) => {
                                prompt.with(|p| i18n.render(&p.detail))
                            }
                            Some(TerminalClosePhase::Pending) => {
                                i18n.tr(MessageId::WorkspaceClosePending, &[])
                            }
                            Some(TerminalClosePhase::Unknown(reason)) => i18n.tr(
                                MessageId::WorkspaceCloseUnknown,
                                &[("reason", UiValue::Text(reason))],
                            ),
                            Some(TerminalClosePhase::Failed(reason)) => i18n.tr(
                                MessageId::WorkspaceCloseFailed,
                                &[("reason", UiValue::Text(reason))],
                            ),
                            None => i18n.tr(MessageId::WorkspaceCloseUnavailable, &[]),
                        },
                        Decision::Unavailable => i18n.tr(MessageId::WorkspaceCloseUnavailable, &[]),
                        Decision::Window(_) => prompt.with(|p| i18n.render(&p.detail)),
                        Decision::Close(_) => {
                            request.with(|r| match r.as_ref().map(|r| &r.phase) {
                                Some(ClosePhase::Confirming) => {
                                    prompt.with(|p| i18n.render(&p.detail))
                                }
                                Some(ClosePhase::Pending) => {
                                    i18n.tr(MessageId::WorkspaceClosePending, &[])
                                }
                                Some(ClosePhase::Unknown(reason)) => i18n.tr(
                                    MessageId::WorkspaceCloseUnknown,
                                    &[("reason", UiValue::Text(reason.clone()))],
                                ),
                                Some(ClosePhase::Failed(reason)) if !reason.is_empty() => i18n.tr(
                                    MessageId::WorkspaceCloseFailed,
                                    &[("reason", UiValue::Text(reason.clone()))],
                                ),
                                _ => i18n.tr(MessageId::WorkspaceCloseUnavailable, &[]),
                            })
                        }
                    }
                })
            };

            let summary_items = computed(move || {
                if needs_decision.get()
                    || matches!(tone.get(), DialogTone::Pending | DialogTone::Error)
                {
                    Vec::new()
                } else {
                    prompt.with(|p| p.items.clone())
                }
            });

            let is_danger = move || prompt.with(|p| p.danger);
            let cancel_label = move || {
                prompt.with(|p| {
                    p.cancel_label.as_ref().map_or_else(
                        || copy.with(|i| i.borrow_mut().tr(MessageId::NoticeCancel, &[])),
                        |label| render_text(copy, label),
                    )
                })
            };
            let confirm_label = move || prompt.with(|p| render_text(copy, &p.confirm_label));

            let native_cancel = cancel.clone();
            let header_cancel = cancel.clone();
            let footer_cancel = cancel.clone();
            let focus_root = element_ref();
            let focused = std::cell::Cell::new(false);
            let scrim_region = octarium_ui_theme::occlusion::region(|| true);
            let card_region = octarium_ui_theme::occlusion::region(|| true);
            if matches!(decision, Decision::Terminal(_)) {
                let escape_cancel = cancel.clone();
                nsh_core::element::on_key_with(
                    "escape",
                    nsh_core::element::KeyOptions {
                        when: nsh_core::keymap::When::Always,
                        repeat: false,
                        pass_through: false,
                        ..Default::default()
                    },
                    move |_| escape_cancel(),
                );
            }

            dialog::overlay(50)
                .test_id("global-close-dialog")
                .label(move || SharedString::from(title()))
                .accessibility_description(move || SharedString::from(detail()))
                .child(
                    octarium_ui_surface::window::overlay_scrim(
                        move || copy.with(|i| i.borrow_mut().tr(MessageId::NoticeCancel, &[])),
                        move || native_cancel(),
                    )
                    .test_id("global-close-dialog-backdrop")
                    .element_ref(&scrim_region),
                )
                .child(
                    dialog::card(420.0)
                        .element_ref(&card_region)
                        .element_ref(&focus_root)
                        .focusable(true)
                        .outline(px(0.0))
                        .on_layout(move |_: &Bounds<Points>| {
                            if !focused.replace(true) {
                                focus_root.focus();
                            }
                        })
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(12.0))
                                .px(px(20.0))
                                .pt(px(18.0))
                                .pb(px(12.0))
                                .child(
                                    view()
                                        .flex_none()
                                        .w(px(34.0))
                                        .h(px(34.0))
                                        .rounded(px(9.0))
                                        .items_center()
                                        .justify_center()
                                        .border(px(dimension::BORDER))
                                        .bg(move || match tone.get() {
                                            DialogTone::Danger | DialogTone::Error => {
                                                AdaptiveColor::from(style::color(
                                                    ColorRole::DangerSurface,
                                                ))
                                            }
                                            DialogTone::Info | DialogTone::Pending => {
                                                AdaptiveColor::from(style::selection_surface())
                                            }
                                        })
                                        .border_color(move || match tone.get() {
                                            DialogTone::Danger | DialogTone::Error => {
                                                AdaptiveColor::from(style::tint(
                                                    ColorRole::Danger,
                                                    0.24,
                                                ))
                                            }
                                            DialogTone::Info | DialogTone::Pending => {
                                                AdaptiveColor::from(style::selection_border())
                                            }
                                        })
                                        .child(dynamic(move || match tone.get() {
                                            DialogTone::Pending => style::icon("loader-circle")
                                                .w(px(17.0))
                                                .h(px(17.0))
                                                .text_color(style::color(ColorRole::Accent))
                                                .style_when(
                                                    style::animations_active,
                                                    |s| s.animate_spin(),
                                                )
                                                .into_element(),
                                            DialogTone::Error => style::icon("triangle-alert")
                                                .w(px(17.0))
                                                .h(px(17.0))
                                                .text_color(style::color(ColorRole::Danger))
                                                .into_element(),
                                            DialogTone::Danger => {
                                                let icon_name = prompt.with(|p| p.icon);
                                                style::icon(icon_name)
                                                    .w(px(17.0))
                                                    .h(px(17.0))
                                                    .text_color(style::color(ColorRole::Danger))
                                                    .into_element()
                                            }
                                            DialogTone::Info => {
                                                let icon_name = prompt.with(|p| p.icon);
                                                style::icon(icon_name)
                                                    .w(px(17.0))
                                                    .h(px(17.0))
                                                    .text_color(style::color(ColorRole::Accent))
                                                    .into_element()
                                            }
                                        })),
                                )
                                .child(
                                    view().flex_1().min_w(px(0.0)).child(
                                        text(title)
                                            .min_w(px(0.0))
                                            .truncate()
                                            .modern_type(typography::HEADING)
                                            .font_weight(weight::STRONG)
                                            .text_color(style::color(ColorRole::Text)),
                                    ),
                                )
                                .child(
                                    dialog::close_button()
                                        .accessibility_label(move || {
                                            Some(cancel_label().into())
                                        })
                                        .style_when(move || !can_cancel.get(), |s| s.hidden())
                                        .disabled(move || !can_cancel.get())
                                        .on_press(move || header_cancel()),
                                ),
                        )
                        .child(
                            view()
                                .flex_col()
                                .gap(px(12.0))
                                .px(px(20.0))
                                .pb(px(18.0))
                                .child(
                                    view()
                                        .style_when(
                                            move || {
                                                matches!(
                                                    tone.get(),
                                                    DialogTone::Pending | DialogTone::Error
                                                )
                                            },
                                            |s| {
                                                s.px(px(12.0))
                                                    .py(px(10.0))
                                                    .rounded(px(10.0))
                                                    .border(px(dimension::BORDER))
                                                    .bg(move || {
                                                        if tone.get() == DialogTone::Error {
                                                            AdaptiveColor::from(style::color(
                                                                ColorRole::DangerSurface,
                                                            ))
                                                        } else {
                                                            style::surface_tint()
                                                        }
                                                    })
                                                    .border_color(move || {
                                                        if tone.get() == DialogTone::Error {
                                                            AdaptiveColor::from(style::tint(
                                                                ColorRole::Danger,
                                                                0.25,
                                                            ))
                                                        } else {
                                                            style::surface_border()
                                                        }
                                                    })
                                            },
                                        )
                                        .child(
                                            text(detail)
                                                .modern_type(typography::UI)
                                                .text_color(move || match tone.get() {
                                                    DialogTone::Error => {
                                                        style::color(ColorRole::Danger)
                                                    }
                                                    DialogTone::Pending => {
                                                        style::color(ColorRole::Body)
                                                    }
                                                    _ => style::color(ColorRole::Muted),
                                                }),
                                        ),
                                )
                                .child(when(
                                    move || summary_items.with(|items| !items.is_empty()),
                                    move || {
                                        octarium_ui_component::surface::item_card()
                                            .gap(px(6.0))
                                            .px(px(12.0))
                                            .py(px(10.0))
                                            .rounded(px(10.0))
                                            .border_color(style::surface_border())
                                            .children(summary_items.get().into_iter().map(
                                                |item: ClosePromptItem| {
                                                    let item_label = item.label.clone();
                                                    view()
                                                        .flex_row()
                                                        .items_center()
                                                        .gap(px(8.0))
                                                        .child(
                                                            style::icon(item.icon)
                                                                .w(px(14.0))
                                                                .h(px(14.0))
                                                                .text_color(style::color(
                                                                    if item.danger {
                                                                        ColorRole::Danger
                                                                    } else {
                                                                        ColorRole::Accent
                                                                    },
                                                                )),
                                                        )
                                                        .child(
                                                            text(move || {
                                                                render_text(copy, &item_label)
                                                            })
                                                            .modern_type(typography::TAB)
                                                            .text_color(style::color(
                                                                ColorRole::Body,
                                                            )),
                                                        )
                                                },
                                            ))
                                    },
                                )),
                        )
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .justify_end()
                                .flex_wrap()
                                .gap(px(8.0))
                                .px(px(20.0))
                                .py(px(14.0))
                                .border_t(px(dimension::BORDER))
                                .border_color(style::surface_border())
                                .bg(style::surface_tint())
                                .child(when(
                                    move || needs_decision.get(),
                                    move || {
                                        let keep_open = keep_open.clone();
                                        let discard = discard.clone();
                                        let save = save.clone();
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .flex_wrap()
                                            .w_full()
                                            .gap(px(8.0))
                                            .child(
                                                secondary_button(move || blocked.get())
                                                    .on_press(move || {
                                                        keep_open(
                                                            octarium_ui_files::editor::EditorAction::CancelClose,
                                                        )
                                                    })
                                                    .child(text(move || {
                                                        copy.with(|i| {
                                                            i.borrow_mut()
                                                                .tr(MessageId::FileKeepOpen, &[])
                                                        })
                                                    })),
                                            )
                                            .child(view().flex_1().min_w(px(4.0)))
                                            .child(
                                                soft_danger_button(move || blocked.get())
                                                    .on_press(move || {
                                                        discard(
                                                            octarium_ui_files::editor::EditorAction::DiscardAndClose,
                                                        )
                                                    })
                                                    .child(text(move || {
                                                        copy.with(|i| {
                                                            i.borrow_mut().tr(
                                                                MessageId::FileDiscardAndClose,
                                                                &[],
                                                            )
                                                        })
                                                    })),
                                            )
                                            .child(
                                                primary_button(|| false, move || blocked.get())
                                                    .on_press(move || {
                                                        save(
                                                            octarium_ui_files::editor::EditorAction::SaveAndClose,
                                                        )
                                                    })
                                                    .child(text(move || {
                                                        copy.with(|i| {
                                                            i.borrow_mut().tr(
                                                                MessageId::FileSaveAndClose,
                                                                &[],
                                                            )
                                                        })
                                                    })),
                                            )
                                    },
                                ))
                                .child(when(
                                    move || !needs_decision.get(),
                                    move || {
                                        let footer_cancel = footer_cancel.clone();
                                        let confirm = confirm.clone();
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .justify_end()
                                            .flex_wrap()
                                            .gap(px(8.0))
                                            .child(
                                                secondary_button(move || !can_cancel.get())
                                                    .accessibility_label(move || {
                                                        Some(cancel_label().into())
                                                    })
                                                    .on_press(move || footer_cancel())
                                                    .child(text(cancel_label)),
                                            )
                                            .child(
                                                primary_button(is_danger, move || {
                                                    !can_confirm.get()
                                                })
                                                .style_when(
                                                    move || decision == Decision::Unavailable,
                                                    |s| s.hidden(),
                                                )
                                                .on_press(confirm)
                                                .child(text(confirm_label)),
                                            )
                                    },
                                )),
                        ),
                )
        },
    )
}
