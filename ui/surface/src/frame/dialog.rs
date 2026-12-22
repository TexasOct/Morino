//! Shared chrome for dialogs mounted inside the frame content. The caller
//! owns the focus, dismissal, and native-occlusion lifetime.

use nsh_core::{element::input, prelude::*};
use octarium_ui_kit::style::{
    self, ColorRole, ModernStyled, SurfaceRole, dimension, motion, shape, space, typography,
};
use octarium_ui_kit::{dialog as shared, input::placeholder_quiet};

pub use shared::{
    actions, backdrop, card, close_button, gutter, heading, marker, notice, notice_text, overlay,
};

/// Optional shell-provided callback to open the host connection / pairing flow.
#[derive(Clone)]
pub struct ConnectHostTrigger(pub std::rc::Rc<dyn Fn()>);

#[derive(Clone, Copy)]
pub enum Action {
    Neutral,
    Primary,
    Danger,
}

impl From<Action> for shared::DialogAction {
    fn from(value: Action) -> Self {
        match value {
            Action::Neutral => Self::Neutral,
            Action::Primary => Self::Primary,
            Action::Danger => Self::Danger,
        }
    }
}

pub fn action(icon: &str, tone: Action) -> nsh_base::ButtonElement {
    shared::action(icon, tone.into())
}

pub fn text_action(tone: impl Fn() -> Action + Copy + 'static) -> nsh_base::ButtonElement {
    shared::text_action(move || tone().into())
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
        .border(px(dimension::BORDER))
        .border_color(style::surface_edge(SurfaceRole::DialogField))
        .adaptive_rounded(shape::CONTROL, shape::MOBILE_INPUT)
        .focus(|s| s.border_color(style::tint(ColorRole::Focus, style::surface::FIELD_FOCUS)))
        .style_when(
            || !reduce_motion(),
            |s| {
                s.transition_colors()
                    .duration(motion::FEEDBACK_MS)
                    .ease_out()
            },
        )
}
