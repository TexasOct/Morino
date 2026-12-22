//! Unified surfaces, inset code panels, callouts, banners, empty/loading states, and progress.

use std::time::Duration;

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
        .adaptive_rounded(shape::CODE, shape::MOBILE_CARD)
}

/// Bordered inset box for code snippets, commands, terminal payloads, and evidence text.
pub fn code_box() -> View {
    view()
        .w_full()
        .min_w(px(0.0))
        .modern_inset()
        .border(px(dimension::BORDER))
        .border_color(style::color(ColorRole::SoftBorder))
        .adaptive_rounded(shape::CODE, shape::MOBILE_CARD)
        .p(px(space::SM))
}

/// Neutral surface card for item rows (hosts, archived entries, summary containers).
pub fn item_card() -> View {
    view()
        .flex_col()
        .gap(px(space::SM))
        .p(px(space::MD))
        .adaptive_rounded(shape::CARD, shape::MOBILE_CARD)
        .bg(style::surface_tint())
        .border(px(dimension::BORDER))
        .border_color(style::color(ColorRole::SoftBorder))
}

/// Centered reading-measure column shared by transcript, preview, and empty-state wrappers.
pub fn reading_column() -> View {
    view()
        .flex_col()
        .w_full()
        .max_w(px(dimension::READING))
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
        .adaptive_rounded(shape::DRAWER_GROUP, shape::MOBILE_CARD)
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
                .adaptive_rounded(shape::DRAWER_GROUP, shape::MOBILE_CARD)
                .border(px(dimension::BORDER))
                .border_color(style::tint(tone, 0.28))
                .child(
                    style::adaptive_icon(
                        "alert-circle",
                        dimension::COMPACT_ICON,
                        dimension::MOBILE_ICON_SM,
                    )
                    .flex_none()
                    .text_color(style::color(tone))
                    .accessibility_elements_hidden(true),
                )
                .child(
                    text(message)
                        .modern_secondary()
                        .style_when(style::is_touch_layout, |s| {
                            s.modern_type(typography::MOBILE_META)
                                .text_color(style::color(ColorRole::Muted))
                        })
                        .flex_1()
                        .min_w(px(0.0)),
                ),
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
            style::adaptive_icon(
                icon_name,
                dimension::EMPTY_STATE_ICON,
                dimension::MOBILE_EMPTY_STATE_ICON,
            )
            .text_color(style::color(ColorRole::Quiet))
            .accessibility_elements_hidden(true),
        )
        .child(
            text(title)
                .modern_type(typography::HEADING)
                .style_when(style::is_touch_layout, |s| {
                    s.modern_type(typography::MOBILE_BAR_TITLE)
                })
                .text_color(style::color(ColorRole::Text))
                .text_center(),
        )
        .child(
            text(detail)
                .modern_secondary()
                .style_when(style::is_touch_layout, |s| {
                    s.modern_type(typography::MOBILE_META)
                        .text_color(style::color(ColorRole::Muted))
                })
                .text_center(),
        )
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
                .child(
                    spinner(dimension::ICON).style_when(style::is_touch_layout, |s| {
                        s.w(px(dimension::MOBILE_ICON_LG))
                            .h(px(dimension::MOBILE_ICON_LG))
                    }),
                ),
        )
        .child(
            text(label)
                .modern_secondary()
                .style_when(style::is_touch_layout, |s| {
                    s.modern_type(typography::MOBILE_META)
                        .text_color(style::color(ColorRole::Muted))
                })
                .text_center(),
        )
}

/// Spinning circular loader respecting Reduce Motion.
pub fn spinner(size: f32) -> nsh_core::element::Svg {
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
    .adaptive_rounded(shape::CONTROL, shape::MOBILE_CONTROL)
    .overflow_hidden()
    .accessibility_elements_hidden(true)
}

/// State of [`edge_progress_bar`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EdgeProgress {
    Idle,
    Indeterminate,
    Determinate(f32),
}

fn ease_in_out_cubic(t: f32) -> f32 {
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

/// Zero-height-shift progress bar anchored cleanly above a card's bottom divider.
///
/// Supports both a sweeping indeterminate capsule (36% width) and a smooth
/// determinate gradient fill with a specular sheen sweep, matching the
/// Settings update preview while honoring `reduce_motion()`.
pub fn edge_progress_bar(
    state: impl Fn() -> EdgeProgress + Copy + 'static,
    bottom_inset: f32,
    horizontal_inset: f32,
    test_id: Option<&'static str>,
    fill_test_id: Option<&'static str>,
) -> View {
    const INDETERMINATE_RATIO: f32 = 0.36;
    const INDETERMINATE_STATIC_OFFSET: f32 = 0.32;
    const SHEEN_RATIO: f32 = 0.45;
    const FRAME_MS: u64 = 16;
    const INDETERMINATE_CYCLE_MS: f32 = 1250.0;
    const SHEEN_CYCLE_MS: f32 = 1400.0;

    let track_width = signal(0.0_f32);
    let phase = signal(0.0_f32);
    let task: std::rc::Rc<std::cell::RefCell<Option<nsh_core::element::Spawned<()>>>> =
        std::rc::Rc::new(std::cell::RefCell::new(None));
    let cleanup_task = std::rc::Rc::clone(&task);
    cleanup(move || {
        if let Some(handle) = cleanup_task.borrow_mut().take() {
            handle.cancel();
        }
    });
    effect(move || {
        if let Some(handle) = task.borrow_mut().take() {
            handle.cancel();
        }
        let mode = state();
        let cycle_ms = match mode {
            EdgeProgress::Indeterminate => Some(INDETERMINATE_CYCLE_MS),
            EdgeProgress::Determinate(r) if r > 0.0 && r < 1.0 => Some(SHEEN_CYCLE_MS),
            _ => None,
        };
        if let Some(cycle) = cycle_ms
            && style::animations_active()
        {
            phase.set(0.0);
            let step = (FRAME_MS as f32) / cycle;
            *task.borrow_mut() = Some(set_interval(Duration::from_millis(FRAME_MS), move || {
                phase.update(|p| {
                    *p = (*p + step).rem_euclid(1.0);
                });
            }));
        } else {
            phase.set(0.0);
        }
    });

    let mut sheen = view()
        .absolute()
        .top(px(0.0))
        .bottom(px(0.0))
        .left(px(0.0))
        .w(percentage(SHEEN_RATIO))
        .pointer_events(PointerEvents::None)
        .bg_linear_to_r()
        .gradient_from(AdaptiveColor::TRANSPARENT)
        .gradient_via(style::drag_sheen())
        .gradient_to(AdaptiveColor::TRANSPARENT)
        .style_when(
            move || {
                !matches!(state(), EdgeProgress::Determinate(r) if r > 0.0 && r < 1.0)
                    || !style::animations_active()
            },
            |s| s.hidden(),
        )
        .translate_x(move || {
            let ratio = match state() {
                EdgeProgress::Determinate(r) => r.clamp(0.0, 1.0),
                _ => 0.0,
            };
            let fill_w = track_width.get() * ratio;
            let start = -SHEEN_RATIO * fill_w;
            let end = fill_w;
            px(start + (end - start) * phase.get())
        });
    sheen = sheen.accessibility_elements_hidden(true);

    let mut fill = view()
        .relative()
        .h_full()
        .rounded_full()
        .overflow_hidden()
        .bg_linear_to_r()
        .gradient_from(move || style::color(ColorRole::Accent).opacity(0.82))
        .gradient_to(style::color(ColorRole::Accent))
        .w(move || match state() {
            EdgeProgress::Determinate(r) => percentage(r.clamp(0.0, 1.0)),
            EdgeProgress::Indeterminate => percentage(INDETERMINATE_RATIO),
            EdgeProgress::Idle => percentage(0.0),
        })
        .translate_x(move || match state() {
            EdgeProgress::Indeterminate => {
                let width = track_width.get();
                if style::animations_active() {
                    let eased = ease_in_out_cubic(phase.get());
                    let start = -INDETERMINATE_RATIO * width;
                    let end = width;
                    px(start + (end - start) * eased)
                } else {
                    px(INDETERMINATE_STATIC_OFFSET * width)
                }
            }
            EdgeProgress::Determinate(_) | EdgeProgress::Idle => px(0.0),
        })
        .child(sheen);
    if let Some(id) = fill_test_id {
        fill = fill.test_id(id);
    }

    let mut bar = view()
        .absolute()
        .left(px(horizontal_inset))
        .right(px(horizontal_inset))
        .bottom(px(bottom_inset))
        .h(px(3.0))
        .rounded_full()
        .overflow_hidden()
        .pointer_events(PointerEvents::None)
        .accessibility_elements_hidden(true)
        .on_layout(move |bounds: &Bounds<Points>| {
            let width = bounds.size.width.0.max(0.0);
            if (track_width.get_untracked() - width).abs() > 0.5 {
                track_width.set(width);
            }
        })
        .opacity(move || {
            if matches!(state(), EdgeProgress::Idle) {
                0.0_f32
            } else {
                1.0_f32
            }
        })
        .style_when(
            || !reduce_motion(),
            |s| s.transition().duration(motion::FAST_MS).ease_out(),
        )
        .bg(style::tint(ColorRole::Accent, 0.16))
        .child(fill);
    if let Some(id) = test_id {
        bar = bar.test_id(id);
    }
    bar
}

#[cfg(test)]
mod tests {
    use nsh_core::{ApproxTextEngine, Core, MountItem, element::Root};

    use super::*;

    thread_local! {
        static EDGE_STATE: std::cell::Cell<EdgeProgress> =
            const { std::cell::Cell::new(EdgeProgress::Idle) };
    }

    #[component]
    fn EdgeProgressFixture() -> impl IntoElement {
        let state = signal(EDGE_STATE.with(std::cell::Cell::get));
        view()
            .relative()
            .w(px(400.0))
            .h(px(64.0))
            .child(edge_progress_bar(
                move || state.get(),
                6.0,
                0.0,
                Some("edge-track"),
                Some("edge-fill"),
            ))
    }

    fn measure_fill_ratio(state: EdgeProgress) -> (f32, f32, f32, f32) {
        EDGE_STATE.with(|slot| slot.set(state));
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(400.0), Points(64.0)),
        );
        core.set_environment(nsh_core::element::Environment {
            reduce_motion: true,
            window: nsh_core::Size::new(Points(800.0), Points(600.0)),
            ..Default::default()
        });
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<EdgeProgressFixture>(|| ()));
        let mut track_id = None;
        let mut fill_id = None;
        if let Some(batch) = core.commit() {
            for item in batch.items {
                if let MountItem::ViewProps { id, props } = item {
                    match props.test_id.as_deref() {
                        Some("edge-track") => track_id = Some(id),
                        Some("edge-fill") => fill_id = Some(id),
                        _ => {}
                    }
                }
            }
        }
        let track = core.measure(track_id.expect("track mounted")).unwrap();
        let fill = core.measure(fill_id.expect("fill mounted")).unwrap();
        (
            track.frame.size.width.0,
            fill.frame.size.width.0,
            track.page.y.0 + track.frame.size.height.0,
            track.frame.size.height.0,
        )
    }

    #[test]
    fn edge_progress_scales_determinate_and_indeterminate_widths() {
        for (state, expected_ratio) in [
            (EdgeProgress::Determinate(0.0), 0.0),
            (EdgeProgress::Determinate(0.5), 0.5),
            (EdgeProgress::Determinate(1.0), 1.0),
            (EdgeProgress::Determinate(1.5), 1.0),
            (EdgeProgress::Indeterminate, 0.36),
        ] {
            let (track_w, fill_w, bottom, height) = measure_fill_ratio(state);
            assert!((track_w - 400.0).abs() <= 0.5, "track_w={track_w}");
            assert!((height - 3.0).abs() <= 0.5, "height={height}");
            assert!((bottom - 58.0).abs() <= 0.5, "bottom={bottom}");
            let actual_ratio = fill_w / track_w;
            assert!(
                (actual_ratio - expected_ratio).abs() <= 0.02,
                "{state:?}: expected {expected_ratio}, got {actual_ratio} (fill={fill_w}, track={track_w})"
            );
        }
    }
}
