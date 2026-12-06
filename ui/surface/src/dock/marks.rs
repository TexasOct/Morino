//! Dock status decoration. The host owns the status; this only draws it.
use nsh_core::prelude::*;
use octarium_ui_theme::style::{self, ColorRole, StatusLight, dimension};

/// A session's leading mark: the status light and the brand it reports on, drawn
/// as one object. The light sits on the mark's own inset rather than in a slot
/// of its own, so it reads as "this session is running" instead of two unrelated
/// leading decorations.
///
/// Nothing is drawn while normal, and the light never reserves space: a quiet
/// tab is exactly its icon. The brand keeps its authored fills in every state.
pub fn status_mark(
    status: Memo<StatusLight>,
    mark: impl IntoElement + 'static,
) -> impl IntoElement {
    view()
        .flex_row()
        .flex_none()
        .items_center()
        .gap(px(dimension::TAB_STATUS_GAP))
        .child(style::status_light(status))
        .child(mark)
}

/// A mark that is its own light. The terminal glyph carries both the type and
/// the status, the way it did before the status was unified: quiet keeps a type
/// mark's tone, an open turn holds the accent and pulses, a failure holds the
/// alert tone still. No second dot is drawn beside it, and nothing is recolored
/// while normal, so the glyph is never a light that "is off".
pub fn status_glyph(status: Memo<StatusLight>, icon: &'static str) -> impl IntoElement {
    style::icon(icon)
        .text_color(move || style::color(status_tone(status.get())))
        .style_when(
            move || status.get() == StatusLight::Running && style::animations_active(),
            |style| style.animate_pulse(),
        )
}

fn status_tone(status: StatusLight) -> ColorRole {
    match status {
        StatusLight::Normal => ColorRole::Text,
        StatusLight::Running => ColorRole::Accent,
        StatusLight::Done => ColorRole::Success,
        StatusLight::Error => ColorRole::Danger,
    }
}
