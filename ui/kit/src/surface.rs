//! Unified surfaces, inset code panels, callouts, banners, empty/loading states, and progress.

use crate::style::{
    self, ColorRole, ModernStyled, RoleColor, dimension, motion, shape, space, typography,
};
use nsh_core::{element::ImageSrc, prelude::*};

/// Apply bordered inset code-box skin onto any `StyleRefinement`.
pub fn style_code_box(
    style: nsh_core::element::StyleRefinement,
) -> nsh_core::element::StyleRefinement {
    style
        .modern_inset()
        .border(px(dimension::BORDER))
        .border_color(style::color(ColorRole::SoftBorder))
        .rounded(px(shape::CODE))
}

/// Bordered inset box for code snippets, commands, terminal payloads, and evidence text.
pub fn code_box() -> View {
    view()
        .w_full()
        .min_w(px(0.0))
        .modern_inset()
        .border(px(dimension::BORDER))
        .border_color(style::color(ColorRole::SoftBorder))
        .rounded(px(shape::CODE))
        .p(px(space::SM))
}

/// Neutral surface card for item rows (hosts, archived entries, summary containers).
pub fn item_card() -> View {
    view()
        .flex_col()
        .gap(px(space::SM))
        .p(px(space::MD))
        .rounded(px(shape::CARD))
        .bg(style::surface_tint())
        .border(px(dimension::BORDER))
        .border_color(style::color(ColorRole::SoftBorder))
}

/// Centered reading-measure column shared by transcript, preview, and empty-state wrappers.
pub fn reading_column() -> View {
    view()
        .flex_col()
        .w_full()
        .max_w(px(dimension::READING_MAX))
        .mx(auto())
        .min_w(px(0.0))
        .px(px(dimension::READING_INSET_X))
}

/// Centered composer-measure column sharing the reading axis width.
pub fn composer_column() -> View {
    view()
        .flex_col()
        .w_full()
        .max_w(px(dimension::COMPOSER_MAX))
        .mx(auto())
        .min_w(px(0.0))
        .px(px(dimension::READING_INSET_X))
}

/// Composer card frame with focus-within border accent highlight.
pub fn composer_frame() -> View {
    view()
        .flex_col()
        .w_full()
        .composer_card_surface()
        .focus_within(|s| s.border_color(style::tint(ColorRole::Accent, 0.54)))
}

/// Sidebar project group container: translucent wash and hairline when expanded.
pub fn sidebar_group_card(expanded: impl Fn() -> bool + Copy + 'static) -> View {
    view()
        .flex_col()
        .w_full()
        .min_w(px(0.0))
        .p(px(space::XXS))
        .rounded(px(shape::DRAWER_GROUP))
        .border(px(dimension::BORDER))
        .bg(move || {
            if expanded() {
                style::wash_surface()
            } else {
                AdaptiveColor::TRANSPARENT
            }
        })
        .border_color(move || {
            if expanded() {
                style::line_border()
            } else {
                AdaptiveColor::TRANSPARENT
            }
        })
}

/// Compact inline horizontal action/status strip (conflict notice, recovery banner, etc.).
pub fn banner_strip(message: impl Fn() -> String + 'static) -> View {
    view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .w_full()
        .min_w(px(0.0))
        .gap(px(space::SM))
        .px(px(dimension::FILE_MODE_INSET_X))
        .py(px(space::SM))
        .bg(style::wash_surface())
        .border_b(px(dimension::BORDER))
        .border_color(style::line_border())
        .child(text(message).modern_secondary().flex_1().min_w(px(0.0)))
}

/// Pane-level feedback with a content inset and a distinct callout surface.
pub fn pane_notice(tone: ColorRole, message: impl Fn() -> String + 'static) -> View {
    view()
        .flex_none()
        .px(px(space::SM))
        .py(px(space::XS))
        .child(
            view()
                .flex_row()
                .items_center()
                .min_w(px(0.0))
                .gap(px(space::SM))
                .px(px(space::MD))
                .py(px(space::SM))
                .bg(style::wash_surface())
                .rounded(px(shape::DRAWER_GROUP))
                .border(px(dimension::BORDER))
                .border_color(style::tint(tone, 0.28))
                .child(
                    style::icon("alert-circle")
                        .size(px(dimension::COMPACT_ICON))
                        .flex_none()
                        .text_color(style::color(tone))
                        .accessibility_elements_hidden(true),
                )
                .child(text(message).modern_secondary().flex_1().min_w(px(0.0))),
        )
}

/// Centered empty/error state with reactive title & detail so callers can append action buttons.
pub fn empty_state(
    icon_name: &str,
    title: impl Fn() -> String + 'static,
    detail: impl Fn() -> String + 'static,
) -> View {
    view()
        .flex_col()
        .items_center()
        .justify_center()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .gap(px(space::SM))
        .p(px(space::XL))
        .child(
            style::icon(icon_name)
                .w(px(dimension::EMPTY_STATE_ICON))
                .h(px(dimension::EMPTY_STATE_ICON))
                .text_color(style::color(ColorRole::Quiet))
                .accessibility_elements_hidden(true),
        )
        .child(
            text(title)
                .modern_type(typography::HEADING)
                .text_color(style::color(ColorRole::Text))
                .text_center(),
        )
        .child(text(detail).modern_secondary().text_center())
}

/// Centered loading view with localized status text.
pub fn loading_state(label: impl Fn() -> String + 'static) -> View {
    view()
        .flex_col()
        .items_center()
        .justify_center()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .gap(px(space::SM))
        .p(px(space::SM))
        .child(
            view()
                .flex_none()
                .text_color(style::color(ColorRole::Muted))
                .child(spinner(dimension::ICON)),
        )
        .child(text(label).modern_secondary().text_center())
}

/// Spinning circular loader respecting Reduce Motion.
pub fn spinner(size: f32) -> impl IntoElement {
    style::icon("loader-circle")
        .w(px(size))
        .h(px(size))
        .style_when(style::animations_active, |s| s.animate_spin())
        .accessibility_elements_hidden(true)
}

/// Horizontal linear progress bar clamped to `[0.0, 1.0]`.
pub fn progress_bar(
    ratio: impl Fn() -> f32 + Copy + 'static,
    fill_color: impl Fn() -> RoleColor + 'static,
    fill_test_id: Option<&'static str>,
) -> View {
    let mut fill = view()
        .absolute()
        .left(px(0.0))
        .top(px(0.0))
        .bottom(px(0.0))
        .rounded_full()
        .w(move || percentage(ratio().clamp(0.0, 1.0)))
        .bg(fill_color);
    if let Some(id) = fill_test_id {
        fill = fill.test_id(id);
    }
    view()
        .relative()
        .w_full()
        .h(px(dimension::COMPOSER_CONTEXT_BAR))
        .rounded_full()
        .overflow_hidden()
        .bg(style::color(ColorRole::Raised))
        .child(fill)
}

const APP_ICON_LIGHT: &str = include_str!("../../../assets/icons/morino/morino-app-icon-light.svg");
const APP_ICON_DARK: &str = include_str!("../../../assets/icons/morino/morino-app-icon-dark.svg");

/// Morino application icon mark that adapts between light and dark appearances.
pub fn brand_app_icon(size: f32) -> impl IntoElement {
    svg(move || {
        ImageSrc::svg_markup(if dark() {
            APP_ICON_DARK
        } else {
            APP_ICON_LIGHT
        })
    })
    .flex_none()
    .w(px(size))
    .h(px(size))
    .rounded(px(shape::CONTROL))
    .overflow_hidden()
    .accessibility_elements_hidden(true)
}

/// Zero-height-shift indeterminate progress bar anchored along a card's bottom edge.
pub fn edge_progress_bar(
    active: impl Fn() -> bool + Copy + 'static,
    test_id: Option<&'static str>,
) -> View {
    let mut bar = view()
        .absolute()
        .left(px(space::MD))
        .right(px(space::MD))
        .bottom(px(0.0))
        .h(px(2.5))
        .rounded_full()
        .overflow_hidden()
        .pointer_events(PointerEvents::None)
        .accessibility_elements_hidden(true)
        .opacity(move || if active() { 1.0_f32 } else { 0.0_f32 })
        .style_when(
            || !reduce_motion(),
            |s| s.transition().duration(motion::FEEDBACK_MS).ease_out(),
        )
        .bg(style::color(ColorRole::Raised))
        .child(
            view()
                .w_full()
                .h_full()
                .rounded_full()
                .bg(style::color(ColorRole::Accent))
                .style_when(
                    move || active() && style::animations_active(),
                    |s| s.animate_pulse(),
                ),
        );
    if let Some(id) = test_id {
        bar = bar.test_id(id);
    }
    bar
}
