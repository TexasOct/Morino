//! Shared chrome for dialogs mounted inside the frame content. The caller
//! owns the focus, dismissal, and native-occlusion lifetime.

use std::rc::Rc;

pub use dialog::{
    actions, backdrop, card, close_button, gutter, heading, marker, notice, notice_text, overlay,
};
use nsh_base::ButtonElement;
use nsh_core::{element::input, prelude::*};
use octarium_ui_kit::{
    dialog,
    input::placeholder_quiet,
    style::{
        self, ColorRole, ModernStyled, SurfaceRole, dimension, motion, shape, space, typography,
    },
};

/// Optional shell-provided callback to open the host connection / pairing flow.
#[derive(Clone)]
pub struct ConnectHostTrigger(pub Rc<dyn Fn()>);

#[derive(Clone, Copy)]
pub enum Action {
    Neutral,
    Primary,
    Danger,
}

impl From<Action> for dialog::DialogAction {
    fn from(value: Action) -> Self {
        match value {
            Action::Neutral => Self::Neutral,
            Action::Primary => Self::Primary,
            Action::Danger => Self::Danger,
        }
    }
}

pub fn action(icon: &str, tone: Action) -> ButtonElement {
    dialog::action(icon, tone.into())
}

pub fn text_action(tone: impl Fn() -> Action + Copy + 'static) -> ButtonElement {
    dialog::text_action(move || tone().into())
}

fn touch() -> bool {
    matches!(
        idiom(),
        nsh_core::platform::Idiom::Phone | nsh_core::platform::Idiom::Pad
    )
}

pub fn field() -> nsh_core::element::Input {
    input()
        .modern_type(typography::UI)
        .text_color(style::color(ColorRole::Text))
        .w_full()
        .min_w(px(0.0))
        .h(px(dimension::DIALOG_FIELD))
        .style_when(touch, |s| {
            s.h(|| px(style::mobile_touch_target()))
                .px(px(space::MD + 2.0))
        })
        .px(px(space::MD))
        .placeholder_color(placeholder_quiet)
        .bg(style::surface_fill(SurfaceRole::DialogField))
        .adaptive_rounded(shape::CONTROL, shape::MOBILE_INPUT)
        .focus(|s| s.bg(style::focus_surface()))
        .style_when(
            || !reduce_motion(),
            |s| {
                s.transition_colors()
                    .duration(motion::FEEDBACK_MS)
                    .ease_out()
            },
        )
}
