//! Agent extension questions in the composer shelf. One request is shown at a
//! time; consecutive requests arrive as new versions and replace the card.
use nsh_core::prelude::*;
use octarium_api::commands::ExtensionAnswer;
use octarium_domain::session::message::ExtensionMethod;
use octarium_i18n::message::{MessageId, UiValue};
use octarium_ui_kit::style::{self, ColorRole, ModernStyled, dimension, space, typography};

use super::{Translations, tr};
use crate::composer::state::Composer;
use crate::controller::ExtensionView;

pub(super) fn question(state: Composer, copy: Translations) -> impl IntoElement {
    let current = state.current();
    each(
        move || {
            current
                .get()
                .and_then(|row| row.extension.clone())
                .into_iter()
                .collect::<Vec<_>>()
        },
        |view| view.target.clone(),
        move |view, _| card(state.clone(), view, copy),
    )
}

fn method_label(method: ExtensionMethod) -> MessageId {
    match method {
        ExtensionMethod::Select => MessageId::SessionExtensionSelect,
        ExtensionMethod::Confirm => MessageId::SessionExtensionConfirm,
        ExtensionMethod::Input => MessageId::SessionExtensionInput,
        ExtensionMethod::Editor => MessageId::SessionExtensionEditor,
    }
}

fn submit(
    state: &Composer,
    signal_view: ReadSignal<ExtensionView>,
    submitting: Signal<bool>,
    answer: ExtensionAnswer,
) {
    if submitting.get_untracked() || !signal_view.get_untracked().enabled {
        return;
    }
    submitting.set(true);
    let target = signal_view.get_untracked().target;
    state.respond_extension(&target, answer);
}

fn card(
    state: Composer,
    signal_view: ReadSignal<ExtensionView>,
    copy: Translations,
) -> impl IntoElement {
    let selected = signal::<Option<usize>>(None);
    let draft_text = signal(
        signal_view
            .get_untracked()
            .request
            .prefill
            .clone()
            .unwrap_or_default(),
    );
    let submitting = signal(false);
    effect(move || {
        let current = signal_view.get();
        if !current.enabled || !current.status.is_empty() {
            submitting.set(false);
        }
    });
    let editable = move || signal_view.get().enabled && !submitting.get();
    let status = computed(move || {
        let value = signal_view.get().status;
        copy.with(|i18n| i18n.borrow_mut().render(&value))
    });
    let method = move || signal_view.get().request.method;
    let title = move || signal_view.get().request.title.clone().unwrap_or_default();
    let message = move || {
        signal_view
            .get()
            .request
            .message
            .clone()
            .unwrap_or_default()
    };

    let header = view()
        .flex_row()
        .items_center()
        .flex_wrap()
        .gap(px(space::XS))
        .min_w(px(0.0))
        .child(
            style::adaptive_icon(
                "message-square",
                dimension::COMPACT_ICON,
                dimension::MOBILE_ICON_SM,
            )
            .text_color(style::color(ColorRole::Muted))
            .accessibility_elements_hidden(true),
        )
        .child(
            text(move || tr(copy, MessageId::SessionExtensionRequest, &[]))
                .modern_type(typography::COMPOSER_PICKER)
                .style_when(style::is_touch_layout, |s| {
                    s.modern_type(typography::MOBILE_SEGMENT)
                })
                .font_weight(style::weight::MEDIUM)
                .text_color(style::color(ColorRole::Muted)),
        )
        .child(
            view()
                .flex_none()
                .px(px(space::XS))
                .rounded_full()
                .bg(style::wash_surface())
                .child(
                    text(move || tr(copy, method_label(method()), &[]))
                        .modern_type(typography::COMPOSER_HINT)
                        .style_when(style::is_touch_layout, |s| {
                            s.modern_type(typography::MOBILE_META)
                        })
                        .text_color(style::color(ColorRole::Muted)),
                ),
        )
        .child(view().flex_1().min_w(px(0.0)))
        .child(when(
            move || signal_view.get().deadline_remaining_ms.is_some(),
            move || {
                text(move || {
                    let seconds = signal_view
                        .get()
                        .deadline_remaining_ms
                        .map(|ms| ms / 1000)
                        .unwrap_or(0);
                    tr(
                        copy,
                        MessageId::SessionExtensionExpires,
                        &[("count", UiValue::Unsigned(seconds))],
                    )
                })
                .modern_type(typography::COMPOSER_HINT)
                .text_color(style::color(ColorRole::Quiet))
            },
        ));

    let options_state = state.clone();
    let options = when(
        move || method() == ExtensionMethod::Select,
        move || {
            let _ = &options_state;
            each(
                move || {
                    signal_view
                        .get()
                        .request
                        .options
                        .into_iter()
                        .enumerate()
                        .collect::<Vec<_>>()
                },
                |(index, _)| *index,
                move |option, _| {
                    let (index, _) = option.get_untracked();
                    let checked = move || selected.get() == Some(index);
                    let enabled = move || editable();
                    view()
                        .role(AccessibilityRole::Button)
                        .flex_row()
                        .items_center()
                        .gap(px(space::SM))
                        .w_full()
                        .min_w(px(0.0))
                        .min_h(px(dimension::CONTROL_HEIGHT))
                        .px(px(space::SM))
                        .rounded(px(style::shape::CONTROL))
                        .border(px(dimension::BORDER))
                        .border_color(move || {
                            if checked() {
                                style::tint(ColorRole::Accent, 0.45).into()
                            } else {
                                style::line_border()
                            }
                        })
                        .bg(move || {
                            if checked() {
                                style::tile_surface()
                            } else {
                                AdaptiveColor::TRANSPARENT
                            }
                        })
                        .style_when(move || !enabled(), |s| s.opacity(0.55))
                        .on_press(move || {
                            if enabled() {
                                selected.set(Some(index));
                            }
                        })
                        .child(when(
                            move || checked(),
                            || {
                                style::adaptive_icon(
                                    "check",
                                    dimension::COMPACT_ICON,
                                    dimension::MOBILE_ICON_SM,
                                )
                                .text_color(style::color(ColorRole::Accent))
                            },
                        ))
                        .child(
                            text(move || option.get_untracked().1)
                                .modern_type(typography::UI)
                                .text_color(style::color(ColorRole::Text))
                                .min_w(px(0.0)),
                        )
                },
            )
            .into_element()
        },
    );

    let confirm_source = state.clone();
    let confirm = when(
        move || method() == ExtensionMethod::Confirm,
        move || {
            let decline_state = confirm_source.clone();
            let confirm_state = confirm_source.clone();
            let cancel_state = confirm_source.clone();
            view()
                .flex_row()
                .items_center()
                .flex_wrap()
                .gap(px(space::SM))
                .min_w(px(0.0))
                .child(action_button(
                    move || tr(copy, MessageId::SessionCancel, &[]),
                    "close",
                    octarium_ui_kit::button::ButtonTone::Secondary,
                    editable,
                    move || {
                        submit(
                            &cancel_state,
                            signal_view,
                            submitting,
                            ExtensionAnswer::Cancel,
                        )
                    },
                ))
                .child(action_button(
                    move || tr(copy, MessageId::SessionDecline, &[]),
                    "close",
                    octarium_ui_kit::button::ButtonTone::DangerSoft,
                    editable,
                    move || {
                        submit(
                            &decline_state,
                            signal_view,
                            submitting,
                            ExtensionAnswer::Confirm(false),
                        )
                    },
                ))
                .child(action_button(
                    move || tr(copy, MessageId::SessionConfirm, &[]),
                    "check",
                    octarium_ui_kit::button::ButtonTone::Primary,
                    editable,
                    move || {
                        submit(
                            &confirm_state,
                            signal_view,
                            submitting,
                            ExtensionAnswer::Confirm(true),
                        )
                    },
                ))
        },
    );

    let entry_source = state.clone();
    let entry = when(
        move || matches!(method(), ExtensionMethod::Input | ExtensionMethod::Editor),
        move || {
            let state = entry_source.clone();
            let multiline = method() == ExtensionMethod::Editor;
            let field = octarium_ui_kit::input::text_field()
                .value(move || draft_text.get())
                .placeholder(move || tr(copy, MessageId::SessionExtensionResponsePlaceholder, &[]))
                .readonly(move || !editable())
                .on_change(move |value: &str| draft_text.set(value.to_owned()));
            let field = if multiline {
                field.multiline(true).min_h(px(72.0)).into_element()
            } else {
                field.into_element()
            };
            view()
                .flex_col()
                .gap(px(space::SM))
                .min_w(px(0.0))
                .child(field)
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_end()
                        .gap(px(space::SM))
                        .child(action_button(
                            move || tr(copy, MessageId::SessionCancel, &[]),
                            "close",
                            octarium_ui_kit::button::ButtonTone::Secondary,
                            editable,
                            {
                                let state = state.clone();
                                move || {
                                    submit(&state, signal_view, submitting, ExtensionAnswer::Cancel)
                                }
                            },
                        ))
                        .child(action_button(
                            move || tr(copy, MessageId::SessionSubmit, &[]),
                            "check",
                            octarium_ui_kit::button::ButtonTone::Primary,
                            move || editable() && !draft_text.get().trim().is_empty(),
                            move || {
                                submit(
                                    &state,
                                    signal_view,
                                    submitting,
                                    ExtensionAnswer::Text(draft_text.get_untracked()),
                                )
                            },
                        )),
                )
        },
    );

    let select_source = state.clone();
    let select_footer = when(
        move || method() == ExtensionMethod::Select,
        move || {
            let cancel_state = select_source.clone();
            let submit_state = select_source.clone();
            view()
                .flex_row()
                .items_center()
                .justify_end()
                .gap(px(space::SM))
                .min_w(px(0.0))
                .child(action_button(
                    move || tr(copy, MessageId::SessionCancel, &[]),
                    "close",
                    octarium_ui_kit::button::ButtonTone::Secondary,
                    editable,
                    move || {
                        submit(
                            &cancel_state,
                            signal_view,
                            submitting,
                            ExtensionAnswer::Cancel,
                        )
                    },
                ))
                .child(action_button(
                    move || tr(copy, MessageId::SessionSubmit, &[]),
                    "check",
                    octarium_ui_kit::button::ButtonTone::Primary,
                    move || editable() && selected.get().is_some(),
                    move || {
                        let Some(index) = selected.get_untracked() else {
                            return;
                        };
                        let label = signal_view
                            .get_untracked()
                            .request
                            .options
                            .get(index)
                            .cloned()
                            .unwrap_or_default();
                        submit(
                            &submit_state,
                            signal_view,
                            submitting,
                            ExtensionAnswer::Text(label),
                        )
                    },
                ))
        },
    );

    view()
        .test_id("composer-extension-question")
        .flex_col()
        .gap(px(space::SM))
        .px(px(dimension::COMPOSER_INSET_X))
        .py(px(space::MD))
        .style_when(style::is_touch_layout, |s| {
            s.p(px(space::MD))
                .pb(px(space::MD - dimension::MOBILE_COMPACT_ACTION_HALO_Y))
                .gap(px(space::MOBILE_TOOLBAR_GAP))
        })
        .adaptive_rounded(style::shape::SHELF_CARD, style::shape::MOBILE_CARD)
        .border(px(dimension::BORDER))
        .border_color(style::line_border())
        .bg(style::color(ColorRole::SelectedRow))
        .shadow(style::selected_row_shadows())
        .style_when(dark, |s| s.shadow(style::selected_row_shadows_for(true)))
        .min_w(px(0.0))
        .child(header)
        .child(when(
            move || !title().is_empty(),
            move || {
                text(title)
                    .modern_type(typography::COMPOSER_PICKER)
                    .font_weight(style::weight::MEDIUM)
                    .text_color(style::color(ColorRole::Text))
                    .min_w(px(0.0))
            },
        ))
        .child(when(
            move || !message().is_empty(),
            move || {
                text(message)
                    .modern_secondary()
                    .text_color(style::color(ColorRole::Body))
                    .min_w(px(0.0))
            },
        ))
        .child(options)
        .child(confirm)
        .child(entry)
        .child(select_footer)
        .child(when(
            move || !status.with(|s| s.is_empty()),
            move || text(move || status.get()).modern_secondary().min_w(px(0.0)),
        ))
}

fn action_button(
    label: impl Fn() -> String + Clone + 'static,
    icon: &'static str,
    tone: octarium_ui_kit::button::ButtonTone,
    enabled: impl Fn() -> bool + Copy + 'static,
    press: impl Fn() + 'static,
) -> impl IntoElement {
    let accessible = label.clone();
    octarium_ui_kit::button::compact_action_button(tone, icon, label)
        .accessibility_label(move || Some(accessible().into()))
        .disabled_style(move |s| {
            s.bg(AdaptiveColor::TRANSPARENT)
                .opacity(move || style::availability_opacity(!enabled(), 1.0))
        })
        .disabled(move || !enabled())
        .on_press(press)
}
