//! Shared composer layout, independent of draft or session state.
use nsh_core::{element::View, prelude::*};
use octarium_ui_kit::style::{self, dimension};

use crate::composer::protocol::EditorMeasure;

/// Reading-width column surrounding the composer surface.
pub fn composer_column() -> View {
    octarium_ui_kit::surface::reading_column()
        .flex_none()
        // No band above the surface: the input starts where the stream's
        // viewport ends, and the floating controls hang over the stream.
        .px(px(dimension::COMPOSER_WRAP_INSET_X))
        .pb(px(dimension::COMPOSER_WRAP_INSET_BOTTOM))
        .gap(px(dimension::COMPOSER_HINT_INSET_TOP))
        .relative()
}

/// Card surface shared by draft and active session.
pub fn composer_surface() -> View {
    view()
        .flex_col()
        .flex_none()
        .w_full()
        .min_w(px(0.0))
        .bg(style::surface_fill(style::SurfaceRole::Card))
        .border(px(dimension::BORDER))
        .border_color(style::neutral(style::surface::COMPOSER_FOCUS_EDGE))
        .rounded(px(style::shape::COMPOSER))
        .style_when(
            || window().width.0 <= octarium_ui_kit::design::breakpoint::COMPACT,
            |s| {
                s.rounded(px(style::shape::MOBILE_COMPOSER))
                    .border_color(style::surface_edge(style::SurfaceRole::Card))
            },
        )
}

/// Toolbar geometry below the native text area.
pub fn composer_toolbar() -> View {
    view()
        .flex_row()
        .flex_none()
        .min_w(px(0.0))
        .items_center()
        .gap(px(dimension::COMPOSER_ACTION_GAP))
        .pt(px(dimension::COMPOSER_TOOLBAR_INSET_TOP))
        .px(px(dimension::COMPOSER_TOOLBAR_INSET_X))
        .pb(px(dimension::COMPOSER_TOOLBAR_INSET_BOTTOM))
}

/// Wrap whole picker chips when the available width is narrow.
pub fn composer_picker_group() -> View {
    view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .min_w(px(0.0))
        .flex_1()
        .gap(px(dimension::COMPOSER_TOOLBAR_GAP))
}

/// Extra height from wrapped picker chips above the built-in one-row allowance.
pub(super) fn toolbar_extra(bounds: &Bounds<Points>) -> f32 {
    (bounds.size.height.0
        - dimension::COMPOSER_ACTION
        - dimension::COMPOSER_TOOLBAR_INSET_TOP
        - dimension::COMPOSER_TOOLBAR_INSET_BOTTOM)
        .max(0.0)
}

/// Size the native editor from its measured content and available viewport.
/// The composer's textarea height.
///
/// `available_height` is the room the reported window leaves, or `None` when
/// that report cannot bound the composer (see
/// [`octarium_ui_kit::viewport::room`]); a composer measured against its own
/// host passes its own room instead.
pub fn composer_textarea_height(
    native_content: Option<EditorMeasure>,
    available_height: Option<f32>,
    short: bool,
    measured_extras: f32,
) -> f32 {
    // Real measured shelves include permission/queue/completion, attachments and
    // the hint. Toolbar/outer insets are construction metrics, not fake lines.
    let reserved = dimension::COMPOSER_ACTION
        + dimension::COMPOSER_TOOLBAR_INSET_TOP
        + dimension::COMPOSER_TOOLBAR_INSET_BOTTOM
        + dimension::BORDER * 2.0
        + dimension::COMPOSER_WRAP_INSET_BOTTOM
        + dimension::COMPOSER_HINT_INSET_TOP * 2.0
        + if measured_extras.is_finite() {
            measured_extras.max(0.0)
        } else {
            0.0
        };
    let budget = available_height.map_or(dimension::COMPOSER_TEXTAREA_MAX, |height| {
        height.max(0.0) * if short { 0.45 } else { 0.55 } - reserved
    });
    let measured = native_content
        .filter(|measure| measure.valid())
        .map(|measure| {
            // The first line uses the theme's line box, not the fallback font's
            // taller fragment. Empty and one-line CJK/emoji drafts otherwise jump
            // by the difference between the typing face and its fallback.
            if measure.height <= measure.minimum_height + 1.0 {
                EditorMeasure {
                    height: dimension::COMPOSER_LINE_MIN - dimension::COMPOSER_NATIVE_TOP,
                    minimum_height: dimension::COMPOSER_LINE_MIN - dimension::COMPOSER_NATIVE_TOP,
                    ..measure
                }
            } else {
                measure
            }
        });
    let minimum = measured
        .map(|measure| measure.minimum_height + dimension::COMPOSER_NATIVE_TOP)
        .unwrap_or(dimension::COMPOSER_LINE_MIN)
        .min(dimension::COMPOSER_TEXTAREA_MAX);
    let cap = budget.clamp(minimum, dimension::COMPOSER_TEXTAREA_MAX);
    measured
        .map(|measure| measure.height + dimension::COMPOSER_NATIVE_TOP)
        .unwrap_or(minimum)
        .clamp(minimum, cap)
}
