use std::cell::Cell;

use morino_ui_kit::{
    self as ui_kit,
    button::{ButtonSize, ButtonTone},
    occlusion::KeyboardYield,
    style::{self, ColorRole, ModernStyled, dimension, space, typography},
};
use nsh_core::{
    element::{SubmitBehavior, input},
    prelude::*,
};

use super::NamingForm;

#[derive(Clone, Copy, Default)]
pub struct InlineNamingOptions {
    pub depth: usize,
    pub select_end: Option<u32>,
}

pub fn inline_naming(
    f: NamingForm,
    placeholder: impl Fn() -> String + 'static,
    icon: &'static str,
    options: InlineNamingOptions,
) -> impl IntoElement {
    let NamingForm {
        value,
        composing,
        title,
        confirm_label,
        dismiss_label,
        check_label,
        status,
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
    let focused = signal(false);
    let first_focus = Cell::new(true);
    let input_ref = element_ref();
    let yield_keyboard = use_context::<KeyboardYield>();
    let dismiss_current = current.clone();
    let esc_dismiss = dismiss.clone();
    effect(move || {
        if focused.get() && cancellable.get() {
            let current = dismiss_current.clone();
            let dismiss = esc_dismiss.clone();
            on_key_with(
                "escape",
                KeyOptions {
                    when: nsh_core::keymap::When::Always,
                    ..Default::default()
                },
                move |_| {
                    if current() {
                        dismiss();
                    }
                },
            );
        }
    });
    let native_editable = computed(move || editable.get() || composing.get());
    let has_danger_border = {
        let status = status.clone();
        move || {
            let (msg, role) = status();
            !msg.is_empty() && matches!(role, ColorRole::Danger)
        }
    };
    let has_danger = {
        let status = status.clone();
        move || {
            let (msg, role) = status();
            !msg.is_empty() && matches!(role, ColorRole::Danger)
        }
    };
    let status_text = status.clone();
    let status_hidden_check = status.clone();
    let inspect_current = current.clone();
    let confirm_current = current.clone();
    let cancel_current = current.clone();
    let check_text = check_label.clone();
    let confirm_text = confirm_label;
    let dismiss_text = dismiss_label;
    let select_end = options.select_end;

    view()
        .flex_col()
        .w_full()
        .min_w(px(0.0))
        .py(px(dimension::BORDER))
        .style_when(style::is_touch_layout, move |s| {
            let s = s.py(px(6.0)).pr(px(12.0));
            if options.depth == 0 {
                s.pl(px(12.0))
            } else {
                s
            }
        })
        .child(
            view()
                .flex_row()
                .items_center()
                .w_full()
                .min_w(px(0.0))
                .h(px(dimension::FILE_TREE_ROW_HEIGHT))
                .style_when(style::is_touch_layout, |s| s.h(px(44.0)))
                .child(style::files_tree_guides(options.depth))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .flex_1()
                        .min_w(px(0.0))
                        .h(px(dimension::FILE_TREE_ROW_HEIGHT))
                        .px(px(dimension::FILE_TREE_ROW_INSET_X))
                        .gap(px(space::XS))
                        .rounded(px(dimension::FILE_TREE_ROW_RADIUS))
                        .style_when(style::is_touch_layout, |s| {
                            s.h(px(44.0))
                                .pl(px(14.0))
                                .pr(px(6.0))
                                .gap(px(6.0))
                                .rounded(px(12.0))
                                .border(px(dimension::BORDER))
                                .border_color(move || {
                                    style::color(if has_danger_border() {
                                        ColorRole::Danger
                                    } else if focused.get() {
                                        ColorRole::Accent
                                    } else {
                                        ColorRole::SoftBorder
                                    })
                                })
                        })
                        .bg(move || -> AdaptiveColor {
                            if has_danger() {
                                style::color(ColorRole::DangerWash).into()
                            } else if style::is_touch_layout() {
                                style::surface_fill(if focused.get() {
                                    style::SurfaceRole::InputActive
                                } else {
                                    style::SurfaceRole::InputInactive
                                })()
                            } else if focused.get() {
                                style::focus_surface().into()
                            } else {
                                style::surface_fill(style::SurfaceRole::DialogField)()
                            }
                        })
                        .child(when(
                            move || !style::is_touch_layout(),
                            move || {
                                style::icon(icon)
                                    .size(px(dimension::FILE_TREE_ICON))
                                    .text_color(move || {
                                        style::color(if focused.get() {
                                            ColorRole::Link
                                        } else {
                                            ColorRole::Muted
                                        })
                                    })
                                    .flex_none()
                            },
                        ))
                        .child(
                            input()
                                .element_ref(&input_ref)
                                .test_id("shared-name-input")
                                .label(move || title())
                                .placeholder(placeholder)
                                .placeholder_color(ui_kit::input::placeholder_quiet)
                                .value(move || value.get())
                                .auto_focus(true)
                                .on_focus(move || {
                                    focused.set(true);
                                    if let Some(yield_keyboard) = &yield_keyboard {
                                        (yield_keyboard.0)();
                                    }
                                    if first_focus.replace(false)
                                        && let Some(end) = select_end
                                    {
                                        input_ref.set_selection(0, end);
                                    }
                                })
                                .on_blur(move || focused.set(false))
                                .submit_behavior(SubmitBehavior::Submit)
                                .readonly(move || !native_editable.get())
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
                                        if current()
                                            && (editable.get_untracked() || !event.composing)
                                        {
                                            composing.set(event.composing);
                                        }
                                    }
                                })
                                .on_submit({
                                    let current = current.clone();
                                    let confirm = confirm.clone();
                                    move |_: &str| {
                                        if current() && confirmable.get_untracked() {
                                            confirm();
                                        }
                                    }
                                })
                                .flex_1()
                                .min_w(px(0.0))
                                .h(px(dimension::FILE_TREE_ROW_HEIGHT - 2.0))
                                .bg(AdaptiveColor::TRANSPARENT)
                                .border(px(0.0))
                                .modern_type(typography::FILE_TREE_LABEL)
                                .style_when(style::is_touch_layout, |s| {
                                    s.h(px(40.0)).modern_type(typography::MOBILE_UI)
                                })
                                .font_family(typography::FILE_TREE_FAMILY)
                                .text_color(style::color(ColorRole::Text)),
                        )
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(space::XXS))
                                .flex_none()
                                .child(
                                    ui_kit::button::toolbar_icon_button(
                                        "check",
                                        dimension::TAB_CLOSE_TARGET,
                                    )
                                    .style_when(style::is_touch_layout, |s| {
                                        s.w(px(34.0)).h(px(34.0)).rounded(px(8.0))
                                    })
                                    .bg(move || -> AdaptiveColor {
                                        if style::is_touch_layout() && confirmable.get() {
                                            style::tint(ColorRole::Accent, 0.14).into()
                                        } else {
                                            AdaptiveColor::TRANSPARENT
                                        }
                                    })
                                    .text_color(move || {
                                        style::color(if confirmable.get() {
                                            ColorRole::Accent
                                        } else {
                                            ColorRole::Quiet
                                        })
                                    })
                                    .accessibility_label(move || Some(confirm_text().into()))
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
                                            confirm();
                                        }
                                    }),
                                )
                                .child(
                                    ui_kit::button::toolbar_icon_button(
                                        "close",
                                        dimension::TAB_CLOSE_TARGET,
                                    )
                                    .style_when(style::is_touch_layout, |s| {
                                        s.w(px(34.0)).h(px(34.0)).rounded(px(8.0))
                                    })
                                    .accessibility_label(move || Some(dismiss_text().into()))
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
                        ),
                ),
        )
        .child(
            view()
                .flex_row()
                .items_start()
                .w_full()
                .min_w(px(0.0))
                .style_when(
                    move || status_hidden_check().0.is_empty() && !check_visible.get(),
                    |s| s.hidden(),
                )
                .child(style::files_tree_guides(options.depth))
                .child(
                    view()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.0))
                        .pl(px(dimension::FILE_TREE_ROW_INSET_X
                            + dimension::FILE_TREE_ICON
                            + space::XS))
                        .pr(px(dimension::FILE_TREE_ROW_INSET_X))
                        .style_when(style::is_touch_layout, |s| s.px(px(14.0)))
                        .pt(px(space::XXS))
                        .pb(px(space::XS))
                        .gap(px(space::XS))
                        .child(
                            text(move || status_text().0)
                                .modern_type(typography::FILE_FOOTER)
                                .style_when(
                                    {
                                        let status = status.clone();
                                        move || status().0.is_empty()
                                    },
                                    |s| s.hidden(),
                                )
                                .text_color(move || style::color(status().1)),
                        )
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
                                let label = check_label.clone();
                                let text_label = check_text.clone();
                                let current = inspect_current.clone();
                                let check = check.clone();
                                ui_kit::button::labeled_button(
                                    ButtonTone::Secondary,
                                    ButtonSize::Default,
                                    "refresh-cw",
                                )
                                .accessibility_label(move || Some(label().into()))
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
                                    if current() && check_enabled.get_untracked() {
                                        check();
                                    }
                                })
                                .child(text(move || text_label()))
                            },
                        )),
                ),
        )
}
