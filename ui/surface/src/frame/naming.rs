//! Presentation only. Operation owners supply validation, custody and guarded actions.
use std::{cell::Cell, rc::Rc};

use nsh_core::{element::SubmitBehavior, keymap::When, prelude::*};
use octarium_ui_kit::{
    self as ui_kit,
    style::{self, ColorRole, ModernStyled, dimension::DIALOG_INSET, space},
};

use crate::frame::dialog;

mod inline;
mod tab;
pub use inline::{InlineNamingOptions, inline_naming};
pub use tab::tab_inline_naming;

type Text = Rc<dyn Fn() -> String>;
#[derive(Clone)]
/// Labels, current-mount guard and actions supplied by one naming operation.
pub struct NamingForm {
    pub value: Signal<String>,
    pub composing: Signal<bool>,
    pub title: Text,
    pub confirm_label: Text,
    pub dismiss_label: Text,
    pub check_label: Text,
    pub status: Rc<dyn Fn() -> (String, ColorRole)>,
    pub editable: Memo<bool>,
    pub confirmable: Memo<bool>,
    pub cancellable: Memo<bool>,
    pub check_visible: Memo<bool>,
    pub check_enabled: Memo<bool>,
    pub current: Rc<dyn Fn() -> bool>,
    pub changed: Rc<dyn Fn(String)>,
    pub confirm: Rc<dyn Fn()>,
    pub dismiss: Rc<dyn Fn()>,
    pub check: Rc<dyn Fn()>,
}

/// The dialog's confirm callback also handles invalid native submit attempts.
pub fn naming_dialog(
    f: NamingForm,
    field_label: impl Fn() -> String + Clone + 'static,
) -> impl IntoElement {
    ui_kit::occlusion::modal();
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
    let initial_length =
        u32::try_from(value.get_untracked().encode_utf16().count()).unwrap_or(u32::MAX);
    let input_ref = element_ref();
    // Revoking edit authority must not disable an existing native IME owner.
    // Its marked text may finish locally, but confirmation stays owner-guarded.
    let native_editable = computed(move || editable.get() || composing.get());
    let first_focus = Rc::new(Cell::new(true));
    let request_dismiss = {
        let current = current.clone();
        let dismiss = dismiss.clone();
        move || {
            if current() && cancellable.get_untracked() {
                dismiss();
            }
        }
    };
    let key_options = KeyOptions {
        when: When::Always,
        repeat: false,
        pass_through: false,
        ..Default::default()
    };
    effect({
        let request_dismiss = request_dismiss.clone();
        move || {
            if cancellable.get() {
                let request_dismiss = request_dismiss.clone();
                let back_dismiss = request_dismiss.clone();
                on_key_with("escape", key_options, move |_| request_dismiss());
                on_back_press(move || {
                    back_dismiss();
                    true
                });
            }
        }
    });

    let dismiss_ref = element_ref();
    let check_ref = element_ref();
    let confirm_ref = element_ref();
    let focus = Rc::new(Cell::new(None));
    for (index, target) in [input_ref, dismiss_ref, check_ref, confirm_ref]
        .into_iter()
        .enumerate()
    {
        let focus = focus.clone();
        target.on_focus_in(move || {
            focus.set(Some(index));
            target.reveal(nsh_core::RevealOptions::default().animated(false));
        });
    }
    for (key, reverse) in [("tab", false), ("shift+tab", true)] {
        let focus = focus.clone();
        let current = current.clone();
        on_key_with(key, key_options, move |_| {
            if !current() || composing.get_untracked() {
                return;
            }
            let targets = [
                (input_ref, native_editable.get_untracked()),
                (dismiss_ref, cancellable.get_untracked()),
                (
                    check_ref,
                    check_visible.get_untracked() && check_enabled.get_untracked(),
                ),
                (confirm_ref, confirmable.get_untracked()),
            ];
            let start = focus
                .get()
                .unwrap_or(if reverse { 0 } else { targets.len() - 1 });
            for step in 1..=targets.len() {
                let n = targets.len();
                let index = (start + if reverse { n - step } else { step }) % n;
                if targets[index].1 {
                    targets[index].0.focus();
                    break;
                }
            }
        });
    }
    let scrim_region = ui_kit::occlusion::region(|| true);
    let card_region = ui_kit::occlusion::region(|| true);
    let laid_out = Cell::new(false);

    dialog::overlay(50)
        .test_id("shared-naming-dialog")
        .label({
            let title = title.clone();
            move || SharedString::from(title())
        })
        .child(
            dialog::backdrop()
                .test_id("shared-naming-backdrop")
                .element_ref(&scrim_region)
                .on_press({
                    let request_dismiss = request_dismiss.clone();
                    move || request_dismiss()
                }),
        )
        .child(
            dialog::card(420.0)
                .test_id("shared-naming-card")
                .element_ref(&card_region)
                .on_layout({
                    let current = current.clone();
                    move |_: &Bounds<Points>| {
                        if current() && !laid_out.replace(true) && !native_editable.get_untracked()
                        {
                            dismiss_ref.focus();
                        }
                    }
                })
                .child(
                    scroll()
                        .test_id("shared-naming-scroll")
                        .w_full()
                        .flex_shrink(1.0)
                        .min_h(px(0.0))
                        .child(
                            view()
                                .flex_col()
                                .flex_none()
                                .w_full()
                                .min_w(px(0.0))
                                .p(px(DIALOG_INSET))
                                .gap(px(space::MD))
                                .child(dialog::heading("pencil", move || title()))
                                .child(
                                    view()
                                        .flex_col()
                                        .min_w(px(0.0))
                                        .gap(px(space::XS))
                                        .child(text(field_label.clone()).modern_secondary())
                                        .child(
                                            dialog::field()
                                                .test_id("shared-name-input")
                                                .label(field_label)
                                                .element_ref(&input_ref)
                                                .value(move || value.get())
                                                .auto_focus(true)
                                                .on_focus({
                                                    let current = current.clone();
                                                    move || {
                                                        if current() && first_focus.replace(false) {
                                                            input_ref
                                                                .set_selection(0, initial_length);
                                                        }
                                                    }
                                                })
                                                .submit_behavior(SubmitBehavior::Submit)
                                                .readonly(move || !native_editable.get())
                                                .disabled(move || !native_editable.get())
                                                .on_change({
                                                    let current = current.clone();
                                                    move |text: &str| {
                                                        if current()
                                                            && native_editable.get_untracked()
                                                        {
                                                            changed(text.to_owned());
                                                        }
                                                    }
                                                })
                                                .on_composition_change({
                                                    let current = current.clone();
                                                    move |event: &Composition| {
                                                        // Ending marked text is not a new edit or command. Even
                                                        // a revoked grant must let the current input relinquish it.
                                                        if current()
                                                            && (editable.get_untracked()
                                                                || !event.composing)
                                                        {
                                                            composing.set(event.composing);
                                                        }
                                                    }
                                                })
                                                .on_submit({
                                                    let current = current.clone();
                                                    let confirm = confirm.clone();
                                                    move |_: &str| {
                                                        if current()
                                                            && editable.get_untracked()
                                                            && !composing.get_untracked()
                                                        {
                                                            confirm();
                                                        }
                                                    }
                                                }),
                                        ),
                                )
                                .child(
                                    text({
                                        let status = status.clone();
                                        move || status().0
                                    })
                                    .modern_secondary()
                                    .style_when(
                                        {
                                            let status = status.clone();
                                            move || status().0.is_empty()
                                        },
                                        |s| s.hidden(),
                                    )
                                    .text_color(move || style::color(status().1)),
                                )
                                .child(
                                    dialog::actions()
                                        .child(
                                            dialog::action("close", dialog::Action::Neutral)
                                                .element_ref(&dismiss_ref)
                                                .accessibility_label({
                                                    let label = dismiss_label.clone();
                                                    move || Some(label().into())
                                                })
                                                .disabled_style(|s| {
                                                    s.opacity(move || {
                                                        style::availability_opacity(
                                                            !cancellable.get() && !composing.get(),
                                                            1.0,
                                                        )
                                                    })
                                                })
                                                .disabled(move || !cancellable.get())
                                                .on_press(request_dismiss)
                                                .child(text(move || dismiss_label())),
                                        )
                                        .child(
                                            dialog::action("refresh-cw", dialog::Action::Neutral)
                                                .element_ref(&check_ref)
                                                .accessibility_label({
                                                    let label = check_label.clone();
                                                    move || Some(label().into())
                                                })
                                                .style_when(
                                                    move || !check_visible.get(),
                                                    |s| s.hidden(),
                                                )
                                                .disabled_style(|s| {
                                                    s.opacity(move || {
                                                        style::availability_opacity(
                                                            !check_enabled.get()
                                                                && !composing.get(),
                                                            1.0,
                                                        )
                                                    })
                                                })
                                                .disabled(move || !check_enabled.get())
                                                .on_press({
                                                    let current = current.clone();
                                                    move || {
                                                        if current()
                                                            && check_enabled.get_untracked()
                                                        {
                                                            check();
                                                        }
                                                    }
                                                })
                                                .child(text(move || check_label())),
                                        )
                                        .child(
                                            dialog::action("check", dialog::Action::Primary)
                                                .element_ref(&confirm_ref)
                                                .accessibility_label({
                                                    let label = confirm_label.clone();
                                                    move || Some(label().into())
                                                })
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
                                                    if current() && confirmable.get_untracked() {
                                                        confirm();
                                                    }
                                                })
                                                .child(text(move || confirm_label())),
                                        ),
                                ),
                        ),
                ),
        )
}
