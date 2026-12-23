//! Closed-loop layout dimensions and shared UI recipes for Host Management.
//! Colors, typography, radii, and motion come exclusively from `octarium_ui_kit`.

use nsh_base::ButtonElement;
use nsh_core::prelude::*;
use octarium_ui_kit::{
    badge::count_badge,
    button::{ButtonSize, ButtonTone, icon_button, reactive_button, with_availability},
    style::{self, ColorRole, ModernStyled, dimension, motion, shape, space, typography, weight},
};
use octarium_ui_surface::frame::dialog::{self, Action};

/// Desktop Master–Detail Host Manager dimensions (aligned with prototype).
pub(super) const DESKTOP_WORKBENCH_WIDTH: f32 = 760.0;
pub(super) const DESKTOP_WORKBENCH_HEIGHT: f32 = 560.0;
pub(super) const DESKTOP_RAIL_WIDTH: f32 = 224.0;
pub(super) const SUBDIALOG_WIDTH: f32 = 420.0;
pub(super) const SUBDIALOG_NARROW_WIDTH: f32 = 368.0;

pub(super) const COMPACT_ROW_HEIGHT: f32 = 38.0;
pub(super) const NEARBY_ROW_HEIGHT: f32 = 44.0;
pub(super) const DETAIL_HEADER_HEIGHT: f32 = 40.0;
pub(super) const RAIL_MENU_TRIGGER_SIZE: f32 = 24.0;
pub(super) const DESKTOP_ACTION_HEIGHT: f32 = 30.0;
pub(super) const MOBILE_ACTION_HEIGHT: f32 = 36.0;
pub(super) const DESKTOP_SMALL_ACTION_HEIGHT: f32 = 26.0;
pub(super) const MOBILE_SMALL_ACTION_HEIGHT: f32 = 30.0;
pub(super) const MOBILE_SHEET_CIRCLE: f32 = 32.0;

pub(super) const PAIR_CODE_DIGIT_WIDTH: f32 = 30.0;
pub(super) const PAIR_CODE_DIGIT_HEIGHT: f32 = 40.0;
pub(super) const PAIR_CODE_FONT_SIZE: f32 = 20.0;
pub(super) const PAIR_CODE_LINE_HEIGHT: f32 = 26.0;

pub(super) const OTP_SLOT_WIDTH: f32 = 38.0;
pub(super) const OTP_SLOT_HEIGHT: f32 = 46.0;
pub(super) const MOBILE_OTP_SLOT_WIDTH: f32 = 42.0;
pub(super) const MOBILE_OTP_SLOT_HEIGHT: f32 = 50.0;
pub(super) const OTP_FONT_SIZE: f32 = 21.0;
pub(super) const MOBILE_OTP_FONT_SIZE: f32 = 22.0;
pub(super) const OTP_CARET_HEIGHT: f32 = 22.0;

/// Borderless grouped card surface with concentric inner padding and row gap.
pub(super) fn group_surface() -> View {
    view()
        .flex_col()
        .w_full()
        .min_w(px(0.0))
        .p(px(space::XS))
        .gap(px(2.0))
        .adaptive_rounded(shape::CARD, shape::MOBILE_CARD)
        .bg(style::surface_tint())
        .overflow_hidden()
}

/// Quiet section heading row with optional reactive count badge.
pub(super) fn section_head(
    title: impl Fn() -> String + 'static,
    count: Option<Memo<Option<usize>>>,
) -> View {
    let mut left = view()
        .flex_row()
        .items_center()
        .min_w(px(0.0))
        .gap(px(space::SM))
        .child(
            text(title)
                .modern_type(typography::SECONDARY)
                .style_when(style::is_touch_layout, |s| {
                    s.modern_type(typography::MOBILE_META)
                })
                .font_weight(weight::STRONG)
                .text_color(style::color(ColorRole::Muted)),
        );
    if let Some(count) = count {
        left = left.child(when(
            move || count.get().is_some(),
            move || count_badge(move || count.get().unwrap_or(0).to_string()),
        ));
    }
    view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(space::SM))
        .px(px(space::XXS))
        .child(left)
}

/// Secondary sub-page title row with optional reactive count badge and trailing action.
pub(super) fn subpage_head(
    title: impl Fn() -> String + 'static,
    count: Option<Memo<Option<usize>>>,
    trailing: Option<AnyElement>,
) -> View {
    let mut left = view()
        .flex_row()
        .items_center()
        .min_w(px(0.0))
        .gap(px(space::SM - 1.0))
        .child(
            text(title)
                .modern_type(typography::HEADING)
                .style_when(style::is_touch_layout, |s| {
                    s.modern_type(typography::MOBILE_BAR_TITLE)
                })
                .font_weight(weight::STRONG)
                .text_color(style::color(ColorRole::Text))
                .truncate(),
        );
    if let Some(count) = count {
        left = left.child(when(
            move || count.get().is_some(),
            move || count_badge(move || count.get().unwrap_or(0).to_string()),
        ));
    }
    let mut row = view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(space::SM))
        .min_h(px(28.0))
        .child(left);
    if let Some(trailing) = trailing {
        row = row.child(trailing);
    }
    row
}

/// Borderless flat hero container for Host Detail.
pub(super) fn flat_hero() -> View {
    view()
        .flex_col()
        .w_full()
        .min_w(px(0.0))
        .gap(px(space::SM))
        .pt(px(space::XXS))
        .pb(px(space::XS))
        .style_when(style::is_touch_layout, |s| {
            s.gap(px(space::MOBILE_SECTION_GAP))
        })
}

/// Compact inline semantic status pill (dot + label).
pub(super) fn status_pill(
    online: impl Fn() -> bool + Copy + 'static,
    warning: impl Fn() -> bool + Copy + 'static,
    label: impl Fn() -> String + 'static,
) -> View {
    let dot_role = move || {
        if online() {
            ColorRole::Success
        } else if warning() {
            ColorRole::Warning
        } else {
            ColorRole::Muted
        }
    };
    let bg_color = move || -> AdaptiveColor {
        if online() {
            style::color(ColorRole::SuccessSurface).into()
        } else if warning() {
            style::tint(ColorRole::Warning, 0.14).into()
        } else {
            style::wash_surface()
        }
    };
    view()
        .flex_row()
        .flex_none()
        .items_center()
        .h(px(20.0))
        .px(px(space::SM - 1.0))
        .gap(px(space::XS + 1.0))
        .rounded_full()
        .bg(bg_color)
        .child(
            view()
                .flex_none()
                .size(px(dimension::STATUS_DOT - 1.0))
                .rounded_full()
                .bg(move || style::color(dot_role()))
                .accessibility_elements_hidden(true),
        )
        .child(
            text(label)
                .modern_type(typography::SECONDARY)
                .font_weight(weight::MEDIUM)
                .text_color(move || style::color(dot_role())),
        )
}

/// Apple HIG borderless capsule action button with leading icon.
pub(super) fn pill_action(icon: &str, tone: Action) -> ButtonElement {
    dialog::action(icon, tone)
        .h(px(DESKTOP_ACTION_HEIGHT))
        .px(px(13.0))
        .rounded_full()
        .style_when(style::is_touch_layout, |s| {
            s.h(px(MOBILE_ACTION_HEIGHT))
                .px(px(15.0))
                .rounded_full()
                .modern_type(typography::MOBILE_SEGMENT)
        })
        .hit_slop(nsh_core::EdgeInsets {
            top: px(4.0),
            right: px(2.0),
            bottom: px(4.0),
            left: px(2.0),
        })
}

/// Apple HIG borderless capsule text action button (reactive tone).
pub(super) fn pill_text_action(tone: impl Fn() -> Action + Copy + 'static) -> ButtonElement {
    dialog::text_action(tone)
        .h(px(DESKTOP_ACTION_HEIGHT))
        .px(px(13.0))
        .rounded_full()
        .style_when(style::is_touch_layout, |s| {
            s.h(px(MOBILE_ACTION_HEIGHT))
                .px(px(15.0))
                .rounded_full()
                .modern_type(typography::MOBILE_SEGMENT)
        })
        .hit_slop(nsh_core::EdgeInsets {
            top: px(4.0),
            right: px(2.0),
            bottom: px(4.0),
            left: px(2.0),
        })
}

/// Apple HIG compact tinted capsule button (used for secondary-prominent actions such as Add project).
pub(super) fn tinted_pill_action(icon: &str) -> ButtonElement {
    reactive_button(|| ButtonTone::AccentSoft, ButtonSize::Compact)
        .h(px(DESKTOP_SMALL_ACTION_HEIGHT))
        .px(px(10.0))
        .gap(px(space::XS))
        .rounded_full()
        .style_when(style::is_touch_layout, |s| {
            s.h(px(MOBILE_SMALL_ACTION_HEIGHT))
                .px(px(11.0))
                .rounded_full()
                .modern_type(typography::MOBILE_META)
        })
        .hit_slop(nsh_core::EdgeInsets {
            top: px(7.0),
            right: px(4.0),
            bottom: px(7.0),
            left: px(4.0),
        })
        .child(
            style::adaptive_icon(icon, dimension::COMPACT_ICON, dimension::MOBILE_ICON_XS)
                .accessibility_elements_hidden(true),
        )
}

/// Circular header back/navigation button (desktop ghost circle, mobile soft wash disc).
pub(super) fn circle_nav_button(
    icon_name: &str,
    label: impl Fn() -> String + 'static,
    blocked: impl Fn() -> bool + Copy + 'static,
    unavailable: Memo<bool>,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    with_availability(
        style::press_feedback(
            nsh_base::button()
                .size(px(28.0))
                .items_center()
                .justify_center()
                .rounded_full()
                .text_color(style::color(ColorRole::Muted))
                .hover(|s| {
                    s.bg(style::wash_surface())
                        .text_color(style::color(ColorRole::Text))
                })
                .style_when(style::is_touch_layout, |s| {
                    s.size(px(MOBILE_SHEET_CIRCLE))
                        .bg(style::wash_surface())
                        .text_color(style::color(ColorRole::Text))
                })
                .hit_slop(nsh_core::EdgeInsets {
                    top: px(6.0),
                    right: px(6.0),
                    bottom: px(6.0),
                    left: px(6.0),
                })
                .accessibility_label(move || Some(label().into()))
                .disabled(blocked)
                .on_press(on_press)
                .child(style::adaptive_icon(
                    icon_name,
                    dimension::ICON,
                    dimension::MOBILE_ICON_MD,
                )),
            motion::ICON_PRESS_SCALE,
        ),
        unavailable,
    )
}

/// Circular modal/sheet dismiss button matching Apple sheet conventions.
pub(super) fn circle_close_button() -> ButtonElement {
    dialog::close_button()
        .rounded_full()
        .style_when(style::is_touch_layout, |s| {
            s.size(px(MOBILE_SHEET_CIRCLE))
                .rounded_full()
                .bg(style::wash_surface())
                .text_color(style::color(ColorRole::Text))
        })
        .hit_slop(nsh_core::EdgeInsets {
            top: px(6.0),
            right: px(6.0),
            bottom: px(6.0),
            left: px(6.0),
        })
}

/// Compact circular icon button inside grouped list rows (rename, archive, restore).
pub(super) fn inline_row_icon_button(
    icon_name: &str,
    label: impl Fn() -> String + 'static,
    test_id: &'static str,
    blocked: impl Fn() -> bool + Copy + 'static,
    unavailable: Memo<bool>,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    with_availability(
        icon_button(ButtonTone::Ghost, ButtonSize::Dense, icon_name)
            .test_id(test_id)
            .size(px(24.0))
            .rounded_full()
            .style_when(style::is_touch_layout, |s| {
                s.size(px(MOBILE_SMALL_ACTION_HEIGHT)).rounded_full()
            })
            .hit_slop(nsh_core::EdgeInsets {
                top: px(7.0),
                right: px(3.0),
                bottom: px(7.0),
                left: px(3.0),
            })
            .accessibility_label(move || Some(label().into()))
            .disabled(blocked)
            .on_press(on_press),
        unavailable,
    )
}

/// Quiet circular `unlink` revoke icon button (expands to a solid danger capsule when confirming self-revoke).
pub(super) fn quiet_revoke_button(
    confirming: impl Fn() -> bool + Copy + 'static,
    blocked: impl Fn() -> bool + Copy + 'static,
    unavailable: Memo<bool>,
    label: impl Fn() -> String + Clone + 'static,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    let aria = label.clone();
    with_availability(
        reactive_button(
            move || {
                if confirming() {
                    ButtonTone::Danger
                } else {
                    ButtonTone::Ghost
                }
            },
            ButtonSize::Compact,
        )
        .test_id("pair-device-revoke")
        .rounded_full()
        .h(px(24.0))
        .style_when(move || !confirming(), |s| s.w(px(24.0)).px(px(0.0)))
        .style_when(confirming, |s| s.px(px(space::SM)).gap(px(space::XS)))
        .style_when(style::is_touch_layout, |s| {
            s.h(px(MOBILE_SMALL_ACTION_HEIGHT)).rounded_full()
        })
        .style_when(
            move || style::is_touch_layout() && !confirming(),
            |s| s.w(px(MOBILE_SMALL_ACTION_HEIGHT)).px(px(0.0)),
        )
        .hit_slop(nsh_core::EdgeInsets {
            top: px(7.0),
            right: px(7.0),
            bottom: px(7.0),
            left: px(7.0),
        })
        .hover(move |s| {
            if confirming() {
                s.opacity(0.9)
            } else {
                s.bg(style::color(ColorRole::DangerSurface))
                    .text_color(style::color(ColorRole::Danger))
            }
        })
        .accessibility_label(move || Some(aria().into()))
        .disabled(blocked)
        .on_press(on_press)
        .child(
            style::adaptive_icon("unlink", dimension::COMPACT_ICON, dimension::MOBILE_ICON_XS)
                .flex_none()
                .accessibility_elements_hidden(true),
        )
        .child(when(confirming, move || {
            text(label.clone())
                .modern_type(typography::SECONDARY)
                .font_weight(weight::STRONG)
        })),
        unavailable,
    )
}

/// Compact circular ellipsis trigger for rail row and detail overflow menus.
pub(super) fn overflow_menu_trigger(
    size: f32,
    tone: ButtonTone,
    label: impl Fn() -> String + 'static,
    blocked: impl Fn() -> bool + Copy + 'static,
    unavailable: Memo<bool>,
) -> ButtonElement {
    with_availability(
        icon_button(tone, ButtonSize::Dense, "ellipsis")
            .size(px(size))
            .rounded_full()
            .style_when(style::is_touch_layout, |s| {
                s.size(px(MOBILE_ACTION_HEIGHT)).rounded_full()
            })
            .hit_slop(nsh_core::EdgeInsets {
                top: px(4.0),
                right: px(4.0),
                bottom: px(4.0),
                left: px(4.0),
            })
            .accessibility_label(move || Some(label().into()))
            .disabled(blocked),
        unavailable,
    )
}
