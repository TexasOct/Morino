use std::cell::Cell;

use nsh_core::{
    element::{SubmitBehavior, input},
    keymap::When,
    prelude::*,
};
use octarium_ui_kit::{
    self as ui_kit,
    occlusion::KeyboardYield,
    style::{self, ColorRole, ModernStyled, dimension, shape, space, typography},
};

use super::NamingForm;

/// Compact on-tab inline rename editor rendered directly inside a pane tab.
pub fn tab_inline_naming(
    f: NamingForm,
    placeholder: impl Fn() -> String + 'static,
    select_end: Option<u32>,
) -> impl IntoElement {
    let NamingForm {
        value,
        composing,
        title,
        confirm_label,
        dismiss_label,
        check_label,
        status: _,
        editable,
        confirmable,
        cancellable,
        check_visible,
        check_enabled,
        current,
        changed,
        confirm,
        dismiss,
        check,
    } = f;
    let initial_length =
        u32::try_from(value.get_untracked().encode_utf16().count()).unwrap_or(u32::MAX);
    let selection_end = select_end.unwrap_or(initial_length);
    let first_focus = Cell::new(true);
    let input_ref = element_ref();
    let yield_keyboard = use_context::<KeyboardYield>();
    let key_options = KeyOptions {
        when: When::Always,
        repeat: false,
        pass_through: false,
        ..Default::default()
    };
    let esc_current = current.clone();
    let esc_dismiss = dismiss.clone();
    effect(move || {
        if cancellable.get() {
            let current = esc_current.clone();
            let dismiss = esc_dismiss.clone();
            on_key_with("escape", key_options, move |_| {
                if current() {
                    dismiss();
                }
            });
        }
    });

    let native_editable = computed(move || editable.get() || composing.get());
    let confirm_current = current.clone();
    let cancel_current = current.clone();
    let check_current = current.clone();
    let confirm_press = confirm.clone();

    view()
        .test_id("tab-inline-rename")
        .flex_row()
        .items_center()
        .flex_1()
        .min_w(px(0.0))
        .gap(px(space::XXS))
        .child(
            input()
                .element_ref(&input_ref)
                .test_id("shared-name-input")
                .label(move || title())
                .placeholder(placeholder)
                .placeholder_color(ui_kit::input::placeholder_quiet)
                .value(move || value.get())
                .auto_focus(true)
                .on_focus({
                    let current = current.clone();
                    move || {
                        if let Some(yield_keyboard) = &yield_keyboard {
                            (yield_keyboard.0)();
                        }
                        if current() && first_focus.replace(false) {
                            input_ref.set_selection(0, selection_end);
                        }
                    }
                })
                .submit_behavior(SubmitBehavior::Submit)
                .readonly(move || !native_editable.get())
                .disabled(move || !native_editable.get())
                .on_change({
                    let current = current.clone();
                    move |text: &str| {
                        if current() && native_editable.get_untracked() {
                            changed(text.to_owned());
                        }
                    }
                })
                .on_composition_change({
                    let current = current.clone();
                    move |event: &Composition| {
                        if current() && (editable.get_untracked() || !event.composing) {
                            composing.set(event.composing);
                        }
                    }
                })
                .on_submit({
                    let current = current.clone();
                    let confirm = confirm.clone();
                    move |_: &str| {
                        if current() && editable.get_untracked() && !composing.get_untracked() {
                            confirm();
                        }
                    }
                })
                .flex_1()
                .min_w(px(88.0))
                .h(px(dimension::COMPOSER_ACTION - 4.0))
                .bg(AdaptiveColor::TRANSPARENT)
                .border(px(0.0))
                .modern_type(typography::TAB)
                .text_color(style::color(ColorRole::Text)),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(space::XXS))
                .flex_none()
                .child(each(
                    move || {
                        check_visible
                            .get()
                            .then_some(())
                            .into_iter()
                            .collect::<Vec<_>>()
                    },
                    |()| (),
                    move |_, _| {
                        let check_label = check_label.clone();
                        let check_current = check_current.clone();
                        let check = check.clone();
                        ui_kit::button::toolbar_icon_button(
                            "refresh-cw",
                            dimension::TAB_CLOSE_TARGET,
                        )
                        .adaptive_rounded(shape::TAB_CLOSE, shape::TAB_CLOSE)
                        .accessibility_label(move || Some(check_label().into()))
                        .disabled_style(|s| {
                            s.opacity(move || {
                                style::availability_opacity(
                                    !check_enabled.get() && !composing.get(),
                                    1.0,
                                )
                            })
                        })
                        .disabled(move || !check_enabled.get())
                        .on_press(move || {
                            if check_current() && check_enabled.get_untracked() {
                                check();
                            }
                        })
                        .into_element()
                    },
                ))
                .child(
                    ui_kit::button::toolbar_icon_button("check", dimension::TAB_CLOSE_TARGET)
                        .adaptive_rounded(shape::TAB_CLOSE, shape::TAB_CLOSE)
                        .text_color(move || {
                            style::color(if confirmable.get() {
                                ColorRole::Accent
                            } else {
                                ColorRole::Quiet
                            })
                        })
                        .accessibility_label(move || Some(confirm_label().into()))
                        .disabled_style(|s| {
                            s.opacity(move || {
                                style::availability_opacity(
                                    !confirmable.get() && !composing.get(),
                                    1.0,
                                )
                            })
                        })
                        .disabled(move || !confirmable.get())
                        .on_press(move || {
                            if confirm_current() && confirmable.get_untracked() {
                                confirm_press();
                            }
                        }),
                )
                .child(
                    ui_kit::button::toolbar_icon_button("close", dimension::TAB_CLOSE_TARGET)
                        .adaptive_rounded(shape::TAB_CLOSE, shape::TAB_CLOSE)
                        .accessibility_label(move || Some(dismiss_label().into()))
                        .disabled_style(|s| {
                            s.opacity(move || {
                                style::availability_opacity(
                                    !cancellable.get() && !composing.get(),
                                    1.0,
                                )
                            })
                        })
                        .disabled(move || !cancellable.get())
                        .on_press(move || {
                            if cancel_current() && cancellable.get_untracked() {
                                dismiss();
                            }
                        }),
                ),
        )
}
