//! Sessions, composer, picker, completion, and subagent layout metrics,
//! typography, shapes, and view recipes.
//!
//! Shared semantic colors, base scales, elevation shadows, and generic controls
//! live in [`morino_ui_kit`]; this module owns only Sessions-exclusive tokens
//! and compositions.

use morino_ui_kit::style::{
    self, ColorRole, ModernStyled, SurfaceRole, composer_shadows, composer_shadows_for,
    dimension::{COMPACT_ICON, MOBILE_ICON_MD, MOBILE_ICON_XS, READING, READING_INSET_X},
    motion, neutral, quiet_button, round_action_cap, round_action_target, row,
    shape::{MOBILE_ROW, WORKSPACE_ROW},
    space::SM,
    state::DISABLED_OPACITY,
    surface_fill, tint,
};
use nsh_base::ButtonElement;
use nsh_core::prelude::*;

pub mod surface {
    pub const COMPOSER_INACTIVE_INK: f32 = 0.55;
    pub(crate) const COMPOSER_ACTION_FILL: [f32; 2] = [0.067, 0.08];
    pub(crate) const ACTION_HOVER: [f32; 2] = [0.09, 0.12];
}

pub mod space {
    pub const MOBILE_COMPOSER_X: f32 = 10.0;
    pub const MOBILE_TRANSCRIPT_X: f32 = MOBILE_COMPOSER_X + 4.0;
    pub const MOBILE_COMPOSER_BOTTOM: f32 = 8.0;
}

pub mod shape {
    pub const COMPOSER: f32 = 19.0;
    pub const MOBILE_COMPOSER: f32 = 22.0;
    pub const SHELF_CARD: f32 = 13.0;
    pub const COMPLETION_OPTION: f32 = 8.0;
    pub const STOP_MARK: f32 = 2.0;
}

pub mod typography {
    use morino_ui_kit::style::{
        TypeRole,
        typography::{FILE_FOOTER, SEGMENTED},
    };

    pub const COMPOSER: TypeRole = TypeRole::new(14.0, 22.0);
    pub const MOBILE_COMPOSER: TypeRole = TypeRole::new(16.0, 24.0);
    pub const COMPOSER_HINT: TypeRole = TypeRole::new(11.5, 17.0);
    pub const COMPOSER_PICKER: TypeRole = TypeRole::new(12.5, 18.0);
    pub const PICKER_DETAIL: TypeRole = TypeRole::new(11.1, 15.0);
    pub const PICKER_HINT: TypeRole = TypeRole::new(10.5, 15.0);
    pub const PICKER_GROUP: TypeRole = TypeRole::new(10.8, 15.0);
    pub const AGENT_TITLE: TypeRole = SEGMENTED;
    pub const AGENT_META: TypeRole = FILE_FOOTER;
    pub const AGENT_DETAIL_HEADING: TypeRole = TypeRole::new(13.5, 24.3);
    pub const AGENT_DETAIL: TypeRole = TypeRole::new(12.3, 22.14);
    pub const AGENT_STEP: TypeRole = TypeRole::new(12.0, 18.0);
}

pub mod dimension {

    /// Outer composer column limit (`632.0` inner width + `2 * READING_INSET_X`),
    /// sharing the same reading center axis.
    use morino_ui_kit::style::dimension::COMPACT_ICON;
    use morino_ui_kit::style::dimension::READING_INSET_X;

    use super::typography::COMPOSER;
    pub const COMPOSER_MAX: f32 = 656.0;
    pub const COMPOSER_TEXTAREA_HEIGHT_FRACTION: f32 = 0.30;
    pub const COMPOSER_ACTION_GAP: f32 = 4.0;
    pub const COMPOSER_ACTION_ICON: f32 = 16.0;
    pub const COMPOSER_CONTEXT_METER: f32 = 17.0;
    pub const COMPOSER_STOP_MARK: f32 = 8.0;
    pub const COMPOSER_REMOVE_TARGET: f32 = 18.0;
    pub const COMPOSER_REMOVE_ICON: f32 = 10.0;
    pub const COMPOSER_ATTACHMENT_GAP: f32 = 10.0;
    /// Context tooltip content width, inside the stock tooltip frame.
    pub const COMPOSER_CONTEXT_TOOLTIP: f32 = 216.0;
    /// Content-driven native textarea ceiling, further limited by pane height.
    pub const COMPOSER_TEXTAREA_MAX: f32 = 240.0;
    /// Compact pending media tile; the tray adds its own focus/scroll inset.
    pub const COMPOSER_ATTACHMENT_TILE: f32 = 52.0;
    pub const COMPOSER_INSET_TOP: f32 = 12.0;
    pub const COMPOSER_INSET_X: f32 = 14.0;
    pub const COMPOSER_INSET_BOTTOM: f32 = 11.0;
    /// Native NSTextView has symmetric y insets. A retained NSH wrapper
    /// supplies only this difference, keeping the total textarea budget.
    pub const COMPOSER_NATIVE_TOP: f32 = COMPOSER_INSET_TOP - COMPOSER_INSET_BOTTOM;
    /// The composer surface sits on the reading measure's inset, so the
    /// messages above it keep the same left/right boundary.
    pub const COMPOSER_WRAP_INSET_X: f32 = READING_INSET_X;
    pub const COMPOSER_WRAP_INSET_TOP: f32 = 10.5;
    pub const COMPOSER_WRAP_INSET_BOTTOM: f32 = 8.25;
    pub const COMPOSER_TOOLBAR_GAP: f32 = 4.5;
    pub const COMPOSER_TOOLBAR_INSET_TOP: f32 = 4.5;
    pub const COMPOSER_TOOLBAR_INSET_X: f32 = 8.0;
    pub const COMPOSER_TOOLBAR_INSET_BOTTOM: f32 = 8.0;
    /// Bootstrap only, until the retained editor reports its font's native line.
    pub const COMPOSER_LINE_MIN: f32 =
        COMPOSER.line_height + COMPOSER_INSET_TOP + COMPOSER_INSET_BOTTOM;
    /// The most the Agent and Model pickers' row lists grow before they scroll
    /// under Model's pinned search field and key hint.
    pub const COMPOSER_POPUP_MAX: f32 = 225.0;
    pub const COMPOSER_POPUP_MAX_HEIGHT: f32 = 400.0;
    /// Share of the window height those row lists may take, so a short window
    /// shortens a list before the overlay has to.
    pub const COMPOSER_POPUP_HEIGHT_FRACTION: f32 = 0.5;
    pub const COMPOSER_THINKING_POPUP: f32 = 165.0;
    /// Agent and Model picker width: wide enough for advertised names and ids.
    pub const COMPOSER_PICKER_POPUP: f32 = 320.0;
    /// The Agent picker's own width: its rows are a short product name plus a
    /// mark, so a third less room still fits every advertised name.
    pub const COMPOSER_AGENT_PICKER_POPUP: f32 = 213.0;
    /// Session chooser width: enough for a readable title without letting a
    /// long prompt expand the popup across the window.
    pub const SESSION_CHOOSER_POPUP: f32 = 360.0;
    pub const PICKER_SEARCH_MARGIN_X: f32 = 2.25;
    pub const PICKER_SEARCH_MARGIN_TOP: f32 = 2.25;
    pub const PICKER_SEARCH_MARGIN_BOTTOM: f32 = 3.75;
    pub const PICKER_SEARCH_INSET_X: f32 = 9.0;
    pub const PICKER_SEARCH_INSET_Y: f32 = 8.25;
    pub const PICKER_SEARCH_GAP: f32 = 7.5;
    pub const PICKER_SEARCH_ICON: f32 = 14.25;
    pub const PICKER_HINT_MARGIN_TOP: f32 = 3.0;
    pub const PICKER_HINT_INSET_TOP: f32 = 6.75;
    pub const PICKER_HINT_INSET_X: f32 = 9.75;
    pub const PICKER_HINT_INSET_BOTTOM: f32 = 3.0;
    pub const PICKER_GROUP_INSET_TOP: f32 = 8.25;
    pub const PICKER_GROUP_INSET_X: f32 = 9.75;
    pub const PICKER_GROUP_INSET_BOTTOM: f32 = 3.0;
    pub const COMPLETION_BOTTOM: f32 = 9.75;
    pub const COMPLETION_OPTION_INSET: f32 = 8.0;
    pub const COMPLETION_OPTION_GAP: f32 = 8.0;
    pub const COMPLETION_ROW_HEIGHT: f32 = 32.0;
    pub const COMPLETION_MAX_HEIGHT: f32 = 320.0;
    pub const QUEUE_MAX: f32 = 150.0;
    pub const COMPOSER_PICKER_INSET_X: f32 = 6.75;
    pub const COMPOSER_PICKER_COMPACT_INSET_X: f32 = 3.0;
    pub const COMPOSER_PICKER_INSET_Y: f32 = 5.25;
    pub const COMPOSER_PICKER_ICON: f32 = COMPACT_ICON;
    pub const COMPOSER_NARROW_COMPACT: f32 = 450.0;
    pub const COMPOSER_NARROW_TIGHT: f32 = 349.0;
    pub const COMPOSER_HINT_INSET_TOP: f32 = 5.25;
    pub const COMPOSER_HINT_INSET_X: f32 = COMPOSER_INSET_X;
    pub const COMPOSER_THINKING_ICON: f32 = 14.25;
    pub const MOBILE_COMPOSER_CONTEXT_METER: f32 = 20.0;
    pub const MOBILE_COMPOSER_STOP_MARK: f32 = 10.0;
    pub const MOBILE_REMOVE_TARGET: f32 = 24.0;
    pub const MOBILE_SESSION_ROW: f32 = 46.0;
    pub const MOBILE_COMPOSER_MAX_HEIGHT: f32 = 154.0;
    pub const MOBILE_COMPOSER_TYPING_MAX: f32 = 104.0;
    pub const MOBILE_SHELF_TYPING_MAX: f32 = 58.0;
    pub const MOBILE_SHELF_MAX: f32 = 170.0;
    pub const INSPECTOR_TOOLBAR_GAP: f32 = 4.5;
    pub const INSPECTOR_TOOLBAR_INSET_TOP: f32 = 8.25;
    pub const INSPECTOR_TOOLBAR_INSET_X: f32 = 10.5;
    pub const INSPECTOR_TOOLBAR_INSET_BOTTOM: f32 = 5.25;
    pub const AGENT_LIST_INSET_X: f32 = 12.75;
    pub const AGENT_ROW_INSET_X: f32 = 9.75;
    pub const AGENT_TITLE_GAP: f32 = 5.25;
    pub const AGENT_DETAIL_GAP: f32 = 15.0;
    pub const AGENT_DETAIL_INSET_X: f32 = 9.75;
    pub const AGENT_DETAIL_INSET_Y: f32 = 15.0;
    pub const AGENT_STEP_ICON: f32 = 13.5;
    pub const AGENT_STEP_GAP: f32 = 9.75;
    pub const AGENT_STEP_INSET_Y: f32 = 6.75;
}

/// Centered reading-measure column shared by transcript, preview, and empty-state wrappers.
pub fn reading_column() -> View {
    view()
        .flex_col()
        .w_full()
        .max_w(px(READING))
        .mx(auto())
        .min_w(px(0.0))
        .px(px(READING_INSET_X))
}

/// Centered composer-measure column sharing the reading axis width.
pub fn composer_column() -> View {
    view()
        .flex_col()
        .w_full()
        .max_w(px(dimension::COMPOSER_MAX))
        .mx(auto())
        .min_w(px(0.0))
        .px(px(READING_INSET_X))
}

/// Elevated floating composer card with bright input surface and soft drop shadow.
pub fn composer_card_surface<E: ModernStyled>(element: E) -> E {
    element
        .min_w(px(0.0))
        .bg(surface_fill(SurfaceRole::InputActive))
        .adaptive_rounded(shape::COMPOSER, shape::MOBILE_COMPOSER)
        .shadow(composer_shadows())
        .style_when(dark, |s| s.shadow(composer_shadows_for(true)))
        .style_when(
            || !reduce_motion(),
            |s| s.transition().duration(motion::FEEDBACK_MS).ease_out(),
        )
}

/// Composer card elevated above the transcript.
pub fn composer_frame() -> View {
    composer_card_surface(view().flex_col().w_full())
}

/// Agent inventory command root: Hover and Selection follow the clean sidebar row palette.
pub fn agent_row() -> View {
    row()
        .adaptive_rounded(WORKSPACE_ROW, MOBILE_ROW)
        .hover(|s| {
            s.bg(style::hover_surface())
                .selected(|s| s.bg(style::color(ColorRole::SelectedRow)))
        })
        .selected(|s| s.bg(style::color(ColorRole::SelectedRow)))
}

/// Whether the composer uses mobile phone consolidation (bottom-sheet
/// agent/model/thinking/mode controls and a single adaptive Send/Stop slot).
pub fn is_mobile_composer() -> bool {
    use_context::<style::MobileSurface>().is_some_and(|s| s.0.get())
        && (idiom() == nsh_core::platform::Idiom::Phone
            || (idiom() == nsh_core::platform::Idiom::Pad
                && horizontal_size_class() == nsh_core::platform::SizeClass::Compact))
}

/// Send button that distinguishes temporary unavailability from an active
/// asynchronous send (keeping Accent fill and showing a spinning loader).
pub fn send_action_with_status(unavailable: Memo<bool>, sending: Memo<bool>) -> ButtonElement {
    composer_send_action(unavailable, sending, computed(|| true))
}

pub fn composer_send_action(
    unavailable: Memo<bool>,
    sending: Memo<bool>,
    focused: Memo<bool>,
) -> ButtonElement {
    let ready = move || sending.get() || !unavailable.get();
    let emphasis = move || {
        if focused.get() {
            1.0
        } else {
            surface::COMPOSER_INACTIVE_INK
        }
    };
    let background = move || {
        if ready() {
            tint(ColorRole::Accent, emphasis()).into()
        } else {
            neutral(surface::COMPOSER_ACTION_FILL)
        }
    };
    let foreground = move || {
        if ready() {
            style::color(ColorRole::OnAccent)
        } else {
            tint(ColorRole::Muted, emphasis())
        }
    };
    round_action_target()
        .disabled_style(|s| s.bg(AdaptiveColor::TRANSPARENT).opacity(1.0))
        .child(
            round_action_cap()
                .test_id("composer-send-cap")
                .bg(background)
                .text_color(foreground)
                .hover(move |s| {
                    s.bg(move || {
                        if ready() {
                            style::color(ColorRole::AccentHover).into()
                        } else {
                            background()
                        }
                    })
                    .text_color(move || {
                        if ready() {
                            style::color(ColorRole::OnAccent)
                        } else {
                            foreground()
                        }
                    })
                })
                .style_when(
                    || !reduce_motion(),
                    |s| s.transition().duration(motion::FEEDBACK_MS).ease_out(),
                )
                .child(
                    view()
                        .relative()
                        .w(px(dimension::COMPOSER_ACTION_ICON))
                        .h(px(dimension::COMPOSER_ACTION_ICON))
                        .style_when(style::is_touch_layout, |s| {
                            s.w(px(MOBILE_ICON_MD)).h(px(MOBILE_ICON_MD))
                        })
                        .items_center()
                        .justify_center()
                        .child(
                            style::adaptive_icon(
                                "arrow-up",
                                dimension::COMPOSER_ACTION_ICON,
                                MOBILE_ICON_MD,
                            )
                            .opacity(move || if sending.get() { 0.0_f32 } else { 1.0_f32 })
                            .scale(move || if sending.get() { 0.6_f32 } else { 1.0_f32 })
                            .style_when(
                                || !reduce_motion(),
                                |s| s.transition().duration(motion::FAST_MS).ease_out(),
                            ),
                        )
                        .child(
                            style::adaptive_icon(
                                "loader-circle",
                                dimension::COMPOSER_ACTION_ICON,
                                MOBILE_ICON_MD,
                            )
                            .absolute()
                            .inset(px(0.0))
                            .opacity(move || if sending.get() { 1.0_f32 } else { 0.0_f32 })
                            .scale(move || if sending.get() { 1.0_f32 } else { 0.6_f32 })
                            .style_when(
                                || !reduce_motion(),
                                |s| s.transition().duration(motion::FAST_MS).ease_out(),
                            )
                            .style_when(
                                move || sending.get() && style::animations_active(),
                                |s| s.animate_spin(),
                            ),
                        ),
                ),
        )
}

/// The running session's stop command. Caller owns whether it is shown,
/// its accessible name and cancellation callback; no running state is created.
pub fn stop_action() -> ButtonElement {
    round_action_target()
        .disabled_style(|s| s.bg(AdaptiveColor::TRANSPARENT).opacity(DISABLED_OPACITY))
        .child(
            round_action_cap()
                .test_id("composer-stop-cap")
                .bg(neutral(surface::COMPOSER_ACTION_FILL))
                .text_color(style::color(ColorRole::Text))
                .hover(|s| {
                    s.bg(neutral(surface::ACTION_HOVER))
                        .text_color(style::color(ColorRole::Text))
                })
                .style_when(
                    || !reduce_motion(),
                    |s| s.transition().duration(motion::FEEDBACK_MS).ease_out(),
                )
                .child(
                    view()
                        .size(px(dimension::COMPOSER_STOP_MARK))
                        .style_when(style::is_touch_layout, |s| {
                            s.size(px(dimension::MOBILE_COMPOSER_STOP_MARK))
                        })
                        .rounded(px(shape::STOP_MARK))
                        .bg(style::color(ColorRole::Text)),
                ),
        )
}

/// Circular composer attachment trigger sharing the same hit-target and cap geometry.
pub fn composer_attach_action() -> ButtonElement {
    round_action_target()
        .disabled_style(|s| s.bg(AdaptiveColor::TRANSPARENT).opacity(DISABLED_OPACITY))
        .child(
            round_action_cap()
                .bg(style::wash_surface())
                .text_color(style::color(ColorRole::Muted))
                .hover(|s| {
                    s.bg(style::tile_surface())
                        .text_color(style::color(ColorRole::Text))
                })
                .style_when(
                    || !reduce_motion(),
                    |s| s.transition().duration(motion::FEEDBACK_MS).ease_out(),
                )
                .child(
                    style::adaptive_icon("paperclip", COMPACT_ICON, MOBILE_ICON_MD)
                        .accessibility_elements_hidden(true),
                ),
        )
}

pub fn attachment_remove() -> ButtonElement {
    style::press_feedback(
        quiet_button()
            .size(px(dimension::COMPOSER_REMOVE_TARGET))
            .style_when(style::is_touch_layout, |s| {
                s.size(px(dimension::MOBILE_REMOVE_TARGET))
            })
            .rounded_full()
            .bg(style::color(ColorRole::AttachmentRemove))
            .text_color(style::color(ColorRole::AttachmentRemoveInk))
            .hover(|s| {
                s.bg(style::color(ColorRole::AttachmentRemoveHover))
                    .text_color(style::color(ColorRole::AttachmentRemoveInk))
            })
            .child(style::adaptive_icon(
                "close",
                dimension::COMPOSER_REMOVE_ICON,
                MOBILE_ICON_XS,
            )),
        motion::ICON_PRESS_SCALE,
    )
}

// Keep kit_space imported cleanly only if needed in future additions.
#[allow(dead_code)]
const _: f32 = SM;

#[cfg(test)]
#[allow(clippy::assertions_on_constants)]
mod tests {
    use std::collections::HashMap;

    use morino_ui_kit::style::{
        dimension::{COMPOSER_ACTION, MOBILE_COMPOSER_ACTION, MOBILE_TOUCH},
        shape::{MOBILE_ROW, WORKSPACE_ROW},
    };
    use nsh_core::{
        ApproxTextEngine, Core, MountItem, NodeId, Points,
        element::{Environment, Root},
        platform::{Appearance, Idiom, Os},
    };

    use super::*;

    #[test]
    fn composer_tokens_match_design_values() {
        assert_eq!(dimension::COMPOSER_MAX, 656.0);
        assert_eq!(dimension::COMPOSER_POPUP_MAX_HEIGHT, 400.0);
        assert_eq!(dimension::COMPOSER_POPUP_HEIGHT_FRACTION, 0.5);
        assert_eq!(dimension::COMPOSER_THINKING_POPUP, 165.0);
        assert_eq!(dimension::COMPOSER_NARROW_COMPACT, 450.0);
        assert_eq!(dimension::COMPOSER_NARROW_TIGHT, 349.0);
        assert_eq!(dimension::COMPOSER_TEXTAREA_HEIGHT_FRACTION, 0.30);
        assert_eq!(shape::COMPOSER, 19.0);
        assert_eq!(shape::MOBILE_COMPOSER, 22.0);
        assert_eq!(
            typography::COMPOSER,
            morino_ui_kit::style::TypeRole::new(14.0, 22.0)
        );
        assert_eq!(dimension::COMPOSER_LINE_MIN, 45.0);
        assert!(dimension::MOBILE_REMOVE_TARGET > dimension::COMPOSER_REMOVE_TARGET);
        assert_eq!(space::MOBILE_COMPOSER_X % 2.0, 0.0);
        assert_eq!(space::MOBILE_TRANSCRIPT_X, space::MOBILE_COMPOSER_X + 4.0);
        assert_eq!(space::MOBILE_TRANSCRIPT_X % 2.0, 0.0);
        assert_eq!(space::MOBILE_COMPOSER_BOTTOM % 2.0, 0.0);
        assert!(space::MOBILE_COMPOSER_X < morino_ui_kit::style::space::MOBILE_PAGE_X);
    }

    #[test]
    fn composer_action_caps_separate_mobile_touch_target_from_visual_circle() {
        #[component]
        fn ComposerActionsFixture() -> impl IntoElement {
            view()
                .flex_row()
                .child(
                    composer_send_action(computed(|| false), computed(|| false), computed(|| true))
                        .test_id("send-target")
                        .accessibility_label("Send"),
                )
                .child(
                    stop_action()
                        .test_id("stop-target")
                        .accessibility_label("Stop"),
                )
        }

        for (os, idiom, width, height, expected_target, expected_cap) in [
            (
                Os::MacOs,
                Idiom::Desktop,
                1200.0,
                800.0,
                COMPOSER_ACTION,
                COMPOSER_ACTION,
            ),
            (
                Os::Ios,
                Idiom::Phone,
                402.0,
                874.0,
                MOBILE_TOUCH,
                MOBILE_COMPOSER_ACTION,
            ),
        ] {
            let size = nsh_core::Size::new(Points(width), Points(height));
            let mut core = Core::new(ApproxTextEngine, size);
            core.set_environment(Environment {
                os,
                idiom,
                window: size,
                ..Default::default()
            });
            core.set_appearance(Appearance::Light);
            core.set_components(nsh_base::registry());
            core.mount_root(&Root::new::<ComposerActionsFixture>(|| ()));

            let mut test_ids = HashMap::<String, NodeId>::new();
            let mut frames = HashMap::<NodeId, nsh_core::Bounds<Points>>::new();
            for _ in 0..16 {
                let Some(batch) = core.commit() else {
                    continue;
                };
                for item in batch.items {
                    match item {
                        MountItem::ViewProps { id, props } => {
                            if let Some(test_id) = props.test_id {
                                test_ids.insert(test_id.to_string(), id);
                            }
                        }
                        MountItem::Frame { id, frame } => {
                            frames.insert(id, frame);
                        }
                        _ => {}
                    }
                }
            }

            for (target_id, cap_id) in [
                ("send-target", "composer-send-cap"),
                ("stop-target", "composer-stop-cap"),
            ] {
                let target = frames[&test_ids[target_id]];
                let cap = frames[&test_ids[cap_id]];
                assert_eq!(
                    target.size.width.0, expected_target,
                    "{idiom:?} {target_id} width"
                );
                assert_eq!(
                    target.size.height.0, expected_target,
                    "{idiom:?} {target_id} height"
                );
                assert_eq!(cap.size.width.0, expected_cap, "{idiom:?} {cap_id} width");
                assert_eq!(cap.size.height.0, expected_cap, "{idiom:?} {cap_id} height");
            }
        }
    }

    #[test]
    fn agent_row_uses_adaptive_workspace_and_mobile_radii() {
        #[component]
        fn AgentRowFixture() -> impl IntoElement {
            agent_row().test_id("shape-agent-row").child(text("Agent"))
        }

        for (os, idiom, width, height, continuous, expected) in [
            (
                Os::MacOs,
                Idiom::Desktop,
                1280.0,
                800.0,
                false,
                WORKSPACE_ROW,
            ),
            (Os::Ios, Idiom::Phone, 402.0, 874.0, true, MOBILE_ROW),
        ] {
            let size = nsh_core::Size::new(Points(width), Points(height));
            let mut core = Core::new(ApproxTextEngine, size);
            core.set_environment(Environment {
                os,
                idiom,
                window: size,
                ..Default::default()
            });
            core.set_appearance(Appearance::Light);
            core.set_components(nsh_base::registry());
            core.mount_root(&Root::new::<AgentRowFixture>(|| ()));

            let mut row_id = None;
            let mut styles = HashMap::<NodeId, nsh_core::ViewStyle>::new();
            for _ in 0..8 {
                core.run_component_tasks();
                let Some(batch) = core.commit() else {
                    continue;
                };
                for item in batch.items {
                    match item {
                        MountItem::ViewProps { id, props }
                            if props.test_id.as_deref() == Some("shape-agent-row") =>
                        {
                            row_id = Some(id);
                        }
                        MountItem::ViewStyle { id, style } => {
                            styles.insert(id, *style);
                        }
                        _ => {}
                    }
                }
            }
            let style = &styles[&row_id.expect("agent row mounted")];
            assert_eq!(style.border_radius.0, expected, "{idiom:?} radius");
            assert_eq!(
                style.continuous_corners, continuous,
                "{idiom:?} continuous_corners"
            );
        }
    }
}
