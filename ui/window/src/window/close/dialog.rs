//! Generic window-level close confirmation overlay over captured close entries.
use std::{cell::RefCell, hash::Hash, rc::Rc};

use nsh_core::prelude::*;
use octarium_i18n::{
    I18n,
    message::{MessageId, UiText, UiValue},
};
use octarium_ui_theme::style::{self, ColorRole, ModernStyled, dimension, typography, weight};

use super::{CloseDecision, ClosePhase, ClosePrompt, ClosePromptItem};
use crate::{dialog, window::overlay_scrim};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DialogTone {
    Info,
    Danger,
    Pending,
    Error,
}

/// Presentation and action bindings for one active close decision in [`close_dialog`].
pub struct CloseDialogEntry {
    pub prompt: Memo<ClosePrompt>,
    pub phase: Memo<Option<ClosePhase>>,
    pub needs_decision: Memo<bool>,
    pub unavailable: bool,
    pub escape_to_cancel: bool,
    pub can_cancel: Memo<bool>,
    pub can_confirm: Memo<bool>,
    pub cancel: Rc<dyn Fn()>,
    pub confirm: Rc<dyn Fn()>,
    pub decide: Rc<dyn Fn(CloseDecision)>,
}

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

/// Mount one foreground close confirmation modal from a caller-provided decision key.
pub fn close_dialog<K: Copy + Eq + Hash + 'static>(
    active: Memo<Option<K>>,
    blocked: Memo<bool>,
    copy: ReadSignal<Rc<RefCell<I18n>>>,
    entry: impl Fn(K) -> CloseDialogEntry + 'static,
) -> impl IntoElement {
    let entry = Rc::new(entry);
    each(
        move || active.get().into_iter().collect::<Vec<_>>(),
        |key| *key,
        move |key, _| {
            octarium_ui_theme::occlusion::modal();
            let entry = entry(key.get_untracked());
            let prompt = entry.prompt;
            let phase = entry.phase;
            let needs_decision = entry.needs_decision;
            let unavailable = entry.unavailable;
            let can_cancel = entry.can_cancel;
            let can_confirm = entry.can_confirm;
            let entry_cancel = entry.cancel;
            let entry_confirm = entry.confirm;
            let entry_decide = entry.decide;

            let decide: Rc<dyn Fn(CloseDecision)> = Rc::new(move |decision| {
                if !blocked.get() {
                    (entry_decide)(decision);
                }
            });
            let cancel_decide = decide.clone();
            let cancel: Rc<dyn Fn()> = Rc::new(move || {
                if !can_cancel.get() {
                    return;
                }
                if needs_decision.get() {
                    cancel_decide(CloseDecision::KeepOpen);
                } else {
                    (entry_cancel)();
                }
            });
            let confirm = move || {
                if can_confirm.get() {
                    (entry_confirm)();
                }
            };

            let tone = computed(move || {
                if unavailable {
                    return DialogTone::Error;
                }
                if needs_decision.get() {
                    return DialogTone::Info;
                }
                match phase.get() {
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
                }
            });

            let title = move || prompt.with(|p| render_text(copy, &p.title));
            let detail = move || {
                if needs_decision.get() {
                    return prompt.with(|p| render_text(copy, &p.detail));
                }
                copy.with(|i| {
                    let mut i18n = i.borrow_mut();
                    if unavailable {
                        return i18n.tr(MessageId::WorkspaceCloseUnavailable, &[]);
                    }
                    match phase.get() {
                        Some(ClosePhase::Confirming) => prompt.with(|p| i18n.render(&p.detail)),
                        Some(ClosePhase::Pending) => {
                            i18n.tr(MessageId::WorkspaceClosePending, &[])
                        }
                        Some(ClosePhase::Unknown(reason)) => i18n.tr(
                            MessageId::WorkspaceCloseUnknown,
                            &[("reason", UiValue::Text(reason))],
                        ),
                        Some(ClosePhase::Failed(reason)) if !reason.is_empty() => i18n.tr(
                            MessageId::WorkspaceCloseFailed,
                            &[("reason", UiValue::Text(reason))],
                        ),
                        Some(ClosePhase::Failed(_)) | None => {
                            i18n.tr(MessageId::WorkspaceCloseUnavailable, &[])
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
            let keep_open = decide.clone();
            let discard = decide.clone();
            let save = decide;
            let focus_root = element_ref();
            let focused = std::cell::Cell::new(false);
            let scrim_region = octarium_ui_theme::occlusion::region(|| true);
            let card_region = octarium_ui_theme::occlusion::region(|| true);
            if entry.escape_to_cancel {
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
                    overlay_scrim(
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
                                                        keep_open(CloseDecision::KeepOpen)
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
                                                        discard(CloseDecision::Discard)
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
                                                    .on_press(move || save(CloseDecision::Save))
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
                                                    move || unavailable,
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
