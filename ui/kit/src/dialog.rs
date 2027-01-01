//! Shared modal overlay, scrim, card, header, action bar, and confirmation dialog primitives.

use std::{cell::Cell, rc::Rc};

use nsh_base::ButtonElement;
use nsh_core::prelude::*;

use crate::{
    button::{ButtonSize, ButtonTone, icon_button, reactive_button},
    design::breakpoint,
    style::{self, ColorRole, ModernStyled, dimension, motion, shape, space, typography, weight},
    viewport,
};

#[cfg(test)]
mod tests {
    //! A dialog card is capped by the window it is drawn in. A host that draws it in
    //! a window of its own reports *that* window instead, and a share of it is no cap.
    use std::collections::HashMap;

    use nsh_core::{
        ApproxTextEngine, Core, MountItem, NodeId, Size,
        element::{Root, component},
    };

    use super::*;

    #[component]
    fn CardFixture() -> impl IntoElement {
        card(400.0).label("dialog card").child(text("A dialog"))
    }

    /// Mounts the card with `window` as the platform's report of the window the app
    /// is drawn in, and returns the card's frame.
    fn card_frame(window: Size<Points>) -> nsh_core::Bounds<Points> {
        let mut core = Core::new(ApproxTextEngine, Size::new(px(800.0), px(600.0)));
        core.set_environment(nsh_core::element::Environment {
            window,
            ..Default::default()
        });
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<CardFixture>(|| ()));
        let mut card = None;
        let mut frames = HashMap::<NodeId, nsh_core::Bounds<Points>>::new();
        for _ in 0..8 {
            core.run_component_tasks();
            let Some(batch) = core.commit() else { continue };
            for item in batch.items {
                match item {
                    MountItem::ViewProps { id, props }
                        if props.accessibility.label.as_deref() == Some("dialog card") =>
                    {
                        card = Some(id);
                    }
                    MountItem::Frame { id, frame } => {
                        frames.insert(id, frame);
                    }
                    _ => {}
                }
            }
        }
        frames[&card.expect("the card mounts")]
    }

    #[test]
    fn a_dialog_card_keeps_its_width_when_the_host_reports_a_runner_window() {
        let window = card_frame(Size::new(px(800.0), px(600.0)));
        assert!(
            (window.size.width.0 - 400.0).abs() <= 0.5,
            "the card takes its own width in a real window: {window:?}"
        );
        // The GPUI Fast host draws the app in a window root of its own and reports
        // its invisible 1 × 1 point runner window as the viewport instead.
        let runner = card_frame(Size::new(px(1.0), px(1.0)));
        assert!(
            (runner.size.width.0 - 400.0).abs() <= 0.5,
            "a report that cannot hold the card must not squeeze it: {runner:?}"
        );
    }

    #[component]
    fn LoaderNoticeFixture() -> impl IntoElement {
        card(360.0).child(notice(
            "loader-circle",
            || "Loading".into(),
            ColorRole::Muted,
        ))
    }

    #[test]
    fn loader_notice_mounts_on_desktop_and_mobile() {
        for (window, os, idiom) in [
            (
                Size::new(px(1200.0), px(800.0)),
                nsh_core::platform::Os::MacOs,
                nsh_core::platform::Idiom::Desktop,
            ),
            (
                Size::new(px(402.0), px(844.0)),
                nsh_core::platform::Os::Ios,
                nsh_core::platform::Idiom::Phone,
            ),
        ] {
            let mut core = Core::new(ApproxTextEngine, window);
            core.set_environment(nsh_core::element::Environment {
                window,
                os,
                idiom,
                ..Default::default()
            });
            core.set_components(nsh_base::registry());
            core.mount_root(&Root::new::<LoaderNoticeFixture>(|| ()));
            let mut saw_text = false;
            for _ in 0..8 {
                core.run_component_tasks();
                let Some(batch) = core.commit() else { continue };
                for item in batch.items {
                    if let MountItem::Text { text, .. } = item
                        && text.text == "Loading"
                    {
                        saw_text = true;
                    }
                }
            }
            assert!(saw_text, "loader notice should mount on {os:?}");
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DialogAction {
    Neutral,
    Primary,
    Danger,
}

impl From<DialogAction> for ButtonTone {
    fn from(value: DialogAction) -> Self {
        match value {
            DialogAction::Neutral => Self::Secondary,
            DialogAction::Primary => Self::Primary,
            DialogAction::Danger => Self::DangerSoft,
        }
    }
}

/// Keep overlays inside the window tree so GPUI attaches them to the window root.
pub fn overlay(layer: i32) -> View {
    view()
        .role(AccessibilityRole::Dialog)
        .absolute()
        .inset_0()
        .z_index(layer)
        .items_center()
        .justify_center()
        .pt(move || px(gutter() + safe_area().top.0))
        .pl(move || px(gutter() + safe_area().left.0))
        .pr(move || px(gutter() + safe_area().right.0))
        .pb(move || px(gutter() + keyboard_height().0.max(safe_area().bottom.0)))
        .style_when(style::is_mobile_layout, |s| {
            s.items_stretch()
                .justify_end()
                .pt(move || px(safe_area().top.0 + space::MD))
                .pl(px(0.0))
                .pr(px(0.0))
                .pb(move || px(keyboard_height().0))
        })
}

pub fn gutter() -> f32 {
    let window = window();
    // A host that draws the dialog in a window of its own reports that window,
    // which is not the one the gutter is chosen against: an unusable report
    // keeps the desktop gutter.
    let width = viewport::room(window.width.0, 0.0, dimension::VIEWPORT_BOUNDING_FLOOR);
    let height = viewport::room(window.height.0, 0.0, dimension::VIEWPORT_BOUNDING_FLOOR);
    match (width, height) {
        (Some(width), Some(height))
            if width <= breakpoint::COMPACT || height <= breakpoint::COMPACT =>
        {
            space::MD
        }
        _ => space::LG,
    }
}

/// Full-window translucent scrim behind modal dialogs.
pub fn backdrop() -> View {
    let enter = motion().entering(
        MotionSpec::new(KeyframeTiming::new(motion::POPUP_ENTER_MS).easing(Easing::EaseOut))
            .values(MotionChannel::Opacity, [0.0, 1.0]),
    );
    view()
        .focusable(false)
        .absolute()
        .inset_0()
        .bg(style::modal_scrim())
        .bind_motion(&enter)
}

/// Modal card surface with consistent elevation, rounded corners, and viewport caps.
pub fn card(width: f32) -> View {
    let mobile = style::is_mobile_layout();
    let enter = motion().entering(if mobile {
        MotionSpec::new(
            KeyframeTiming::new(motion::DRAWER_ENTER_MS)
                .easing(Easing::Bezier(0.22, 1.0, 0.36, 1.0)),
        )
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::TranslateY, [56.0, 0.0])
    } else {
        MotionSpec::new(
            KeyframeTiming::new(motion::DIALOG_ENTER_MS)
                .easing(Easing::Bezier(0.22, 1.0, 0.36, 1.0)),
        )
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::TranslateY, [motion::DIALOG_ENTER_Y, 0.0])
        .values(MotionChannel::Scale, [motion::DIALOG_ENTER_SCALE, 1.0])
    });
    let vibrant = style::vibrancy_active();
    let vibrant_shadow = vibrant.clone();
    let mut surface = view()
        .relative()
        .flex_col()
        .w(px(width))
        .max_w(percentage(1.0))
        .max_h(percentage(1.0))
        .min_w(px(0.0))
        .min_h(px(0.0))
        .bg(style::glass_dialog_fill_or_solid())
        .adaptive_rounded(shape::DIALOG, shape::MOBILE_DIALOG)
        .border_curve(BorderCurve::Continuous)
        .style_when(style::is_mobile_layout, |s| {
            s.w_full()
                .max_h(percentage(0.92))
                .rounded_t(px(shape::MOBILE_SHEET))
                .rounded_b(px(0.0))
                .border_curve(BorderCurve::Continuous)
                .border_b(px(0.0))
                .border_l(px(0.0))
                .border_r(px(0.0))
                .pb(move || {
                    if keyboard_height().0 > 0.0 {
                        px(space::MD)
                    } else {
                        px(safe_area().bottom.0.max(space::MOBILE_PAGE_X))
                    }
                })
        })
        .style_when(
            || style::is_mobile_layout() && style::is_android(),
            |s| s.border_curve(BorderCurve::Circular),
        )
        .shadow(style::popover_shadows())
        .style_when(dark, |s| s.shadow(style::popover_shadows_for(true)))
        .style_when(vibrant, |s| {
            s.glass_effect(nsh_core::GlassEffect::Regular)
                .glass_tint_color(style::glass_overlay_tint(
                    style::GlassOverlayToken::DialogTint,
                ))
                .backdrop_blur(px(24.0))
                .shadow(style::glass_popover_shadows())
        })
        .style_when(
            move || vibrant_shadow() && dark(),
            |s| s.shadow(style::glass_popover_shadows_for(true)),
        )
        .overflow_hidden();
    if !reduce_motion() {
        surface = surface.bind_motion(&enter);
    }
    if mobile {
        surface = surface.child(
            view()
                .flex_none()
                .w_full()
                .pt(px(space::SM))
                .pb(px(space::XXS))
                .items_center()
                .justify_center()
                .child(
                    view()
                        .w(px(dimension::MOBILE_SHEET_HANDLE_WIDTH))
                        .h(px(dimension::MOBILE_SHEET_HANDLE_HEIGHT))
                        .rounded_full()
                        .bg(style::line_border())
                        .accessibility_elements_hidden(true),
                ),
        );
    }
    surface
}

pub fn marker(icon: &str) -> View {
    marker_with_tone(icon, None)
}

fn marker_with_tone(icon: &str, tone: Option<ColorRole>) -> View {
    let glyph = style::adaptive_icon(icon, dimension::ICON, dimension::MOBILE_ICON_MD)
        .style_when(
            {
                let spinning = icon == "loader-circle";
                move || spinning && style::animations_active()
            },
            |s| s.animate_spin(),
        )
        .accessibility_elements_hidden(true);
    let glyph = match tone {
        Some(tone) => glyph.text_color(style::color(tone)),
        None => glyph,
    };
    view()
        .flex_none()
        .size(px(dimension::DIALOG_CLOSE))
        .style_when(style::is_touch_layout, |s| {
            s.size(px(dimension::MOBILE_CLOSE_CIRCLE))
        })
        .items_center()
        .justify_center()
        .adaptive_rounded(shape::CONTROL, shape::MOBILE_CONTROL)
        .child(glyph)
}

pub fn heading(icon: &str, title: impl Fn() -> String + 'static) -> View {
    view()
        .flex_row()
        .min_w(px(0.0))
        .items_center()
        .gap(px(space::MD))
        .child(marker(icon))
        .child(
            text(title)
                .min_w(px(0.0))
                .modern_type(typography::HEADING)
                .style_when(style::is_touch_layout, |s| {
                    s.modern_type(typography::MOBILE_BAR_TITLE)
                })
                .font_weight(weight::STRONG)
                .text_color(style::color(ColorRole::Text)),
        )
}

pub fn close_button() -> ButtonElement {
    icon_button(ButtonTone::Ghost, ButtonSize::Dense, "close")
        .size(px(dimension::DIALOG_CLOSE))
        .style_when(style::is_touch_layout, |s| {
            s.size(px(dimension::MOBILE_CLOSE_CIRCLE))
                .rounded_full()
                .bg(style::wash_surface())
        })
        .hit_slop(nsh_core::EdgeInsets {
            top: px(4.0),
            right: px(4.0),
            bottom: px(4.0),
            left: px(4.0),
        })
}

pub fn actions() -> View {
    view()
        .flex_row()
        .justify_end()
        .flex_wrap()
        .gap(px(space::SM))
        .style_when(style::is_touch_layout, |s| {
            s.gap(px(space::MOBILE_TOOLBAR_GAP))
        })
}

pub fn action(icon: &str, tone: DialogAction) -> ButtonElement {
    reactive_button(move || tone.into(), ButtonSize::Default)
        .h(px(dimension::DIALOG_ACTION))
        .style_when(style::is_touch_layout, |s| {
            s.h(px(dimension::MOBILE_DIALOG_ACTION))
                .min_w(|| px(style::mobile_touch_target()))
                .px(px(space::LG))
                .rounded(px(shape::MOBILE_DIALOG_ACTION))
                .border_curve(BorderCurve::Continuous)
                .modern_type(typography::MOBILE_SEGMENT)
        })
        .style_when(
            || style::is_touch_layout() && style::is_android(),
            |s| s.border_curve(BorderCurve::Circular),
        )
        .px(px(space::MD))
        .modern_type(typography::TAB)
        .font_weight(weight::MEDIUM)
        .child(
            style::adaptive_icon(icon, dimension::ICON, dimension::MOBILE_ICON_MD)
                .accessibility_elements_hidden(true),
        )
}

pub fn text_action(tone: impl Fn() -> DialogAction + Copy + 'static) -> ButtonElement {
    reactive_button(move || tone().into(), ButtonSize::Default)
        .h(px(dimension::DIALOG_ACTION))
        .style_when(style::is_touch_layout, |s| {
            s.h(px(dimension::MOBILE_DIALOG_ACTION))
                .min_w(|| px(style::mobile_touch_target()))
                .px(px(space::LG))
                .rounded(px(shape::MOBILE_DIALOG_ACTION))
                .border_curve(BorderCurve::Continuous)
                .modern_type(typography::MOBILE_SEGMENT)
        })
        .style_when(
            || style::is_touch_layout() && style::is_android(),
            |s| s.border_curve(BorderCurve::Circular),
        )
        .px(px(space::MD))
        .modern_type(typography::TAB)
        .font_weight(weight::MEDIUM)
}

fn notice_surface() -> View {
    view()
        .p(px(space::MD))
        .bg(style::surface_tint())
        .adaptive_rounded(shape::CARD, shape::MOBILE_CARD)
}

/// Icon + copy callout inside a dialog.
pub fn notice(icon: &str, copy: impl Fn() -> String + 'static, tone: ColorRole) -> View {
    notice_surface()
        .flex_row()
        .items_center()
        .gap(px(space::MD))
        .child(marker_with_tone(icon, Some(tone)))
        .child(
            text(copy)
                .flex_1()
                .min_w(px(0.0))
                .modern_type(typography::UI)
                .text_color(style::color(tone)),
        )
}

/// Copy-only callout for dialogs whose heading already carries the status icon.
pub fn notice_text(copy: impl Fn() -> String + 'static, tone: ColorRole) -> View {
    notice_surface().child(
        text(copy)
            .min_w(px(0.0))
            .modern_type(typography::UI)
            .text_color(style::color(tone)),
    )
}

/// Standard destructive/action confirmation dialog shell with occlusion lease, scrim dismiss,
/// initial focus on Cancel, icon heading, notice banner, optional status line, and action row.
#[allow(clippy::too_many_arguments)]
pub fn confirm_dialog(
    layer: i32,
    test_id: &'static str,
    icon_name: &'static str,
    title: impl Fn() -> String + Copy + 'static,
    message: impl Fn() -> String + 'static,
    cancel_label: impl Fn() -> String + Copy + 'static,
    confirm_label: impl Fn() -> String + Copy + 'static,
    confirm_test_id: Option<&'static str>,
    pending: impl Fn() -> bool + Copy + 'static,
    status_line: Option<AnyElement>,
    on_cancel: impl Fn() + 'static,
    on_confirm: impl Fn() + 'static,
) -> impl IntoElement {
    let on_cancel = Rc::new(on_cancel);
    let backdrop_cancel = on_cancel.clone();
    let back_cancel = on_cancel.clone();
    on_back_press(move || {
        if !pending() {
            back_cancel();
        }
        true
    });
    let cancel_ref = element_ref();
    let focused = Cell::new(false);
    let mut card_view = card(460.0)
        .p(px(dimension::DIALOG_INSET))
        .gap(px(space::MD))
        .on_layout(move |_: &Bounds<Points>| {
            if !focused.replace(true) {
                cancel_ref.focus();
            }
        })
        .child(heading(icon_name, title))
        .child(notice_text(message, ColorRole::Danger));

    if let Some(status_line) = status_line {
        card_view = card_view.child(status_line);
    }

    let mut confirm_btn = text_action(|| DialogAction::Danger)
        .disabled(pending)
        .accessibility_label(move || Some(confirm_label().into()))
        .on_press(on_confirm)
        .child(text(confirm_label));
    if let Some(id) = confirm_test_id {
        confirm_btn = confirm_btn.test_id(id);
    }

    card_view = card_view.child(
        actions()
            .child(
                text_action(|| DialogAction::Neutral)
                    .element_ref(&cancel_ref)
                    .disabled(pending)
                    .accessibility_label(move || Some(cancel_label().into()))
                    .on_press(move || on_cancel())
                    .child(text(cancel_label)),
            )
            .child(confirm_btn),
    );

    overlay(layer)
        .test_id(test_id)
        .label(move || SharedString::from(title()))
        .child(when(|| true, crate::occlusion::modal))
        .child(backdrop().on_press(move || {
            if !pending() {
                backdrop_cancel();
            }
        }))
        .child(card_view)
}
