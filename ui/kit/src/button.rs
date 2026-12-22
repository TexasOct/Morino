//! Unified button, icon-button, disclosure, and tile-trigger primitives.

use crate::style::{
    self, ColorRole, ModernStyled, TypeRole, dimension, motion, shape, space, state, surface,
    typography,
};
use nsh_base::{ButtonElement, button as raw_button};
use nsh_core::{element::Svg, prelude::*};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ButtonTone {
    Primary,
    Secondary,
    Surface,
    AccentSoft,
    SuccessSoft,
    Danger,
    DangerSoft,
    Ghost,
    Glass,
    ElevatedRound,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ButtonSize {
    Compact,
    Dense,
    Medium,
    #[default]
    Default,
    Touch,
}

impl ButtonSize {
    pub const fn height(self) -> f32 {
        match self {
            Self::Compact => dimension::COMPACT_CONTROL_HEIGHT,
            Self::Dense => dimension::DENSE_CONTROL_HEIGHT,
            Self::Medium => dimension::SIDEBAR_FOOTER_BUTTON,
            Self::Default => dimension::CONTROL_HEIGHT,
            Self::Touch => dimension::TOUCH_TARGET,
        }
    }

    const fn padding_x(self) -> f32 {
        match self {
            Self::Compact => space::SM,
            Self::Dense => 9.0,
            Self::Medium | Self::Touch => space::MD,
            Self::Default => space::SM,
        }
    }

    const fn gap(self) -> f32 {
        match self {
            Self::Compact | Self::Default => space::XS,
            Self::Dense => space::XS,
            Self::Medium => 6.0,
            Self::Touch => space::SM,
        }
    }

    const fn icon_size(self) -> f32 {
        match self {
            Self::Compact => dimension::COMPACT_ICON,
            Self::Dense => dimension::COMPACT_ICON,
            Self::Medium | Self::Default | Self::Touch => dimension::ICON,
        }
    }

    const fn typography(self) -> TypeRole {
        match self {
            Self::Compact => typography::SECONDARY,
            Self::Dense => typography::SETTINGS_NOTE,
            Self::Medium => typography::TAB,
            Self::Default | Self::Touch => typography::UI,
        }
    }
}

/// Apply the standard keyboard focus-visible outline.
pub(crate) fn focus_ring(element: ButtonElement) -> ButtonElement {
    element.focus_visible(|s| {
        s.outline(px(dimension::FOCUS_RING))
            .outline_color(style::color(ColorRole::Focus))
    })
}

/// Apply the standard disabled-opacity variant and availability tracking.
///
/// Pass only real unavailability (`unavailable`), never transient IME or
/// navigation guards (`blocked` / `composing`), so controls never dim during
/// IME composition.
pub fn with_availability(btn: ButtonElement, unavailable: Memo<bool>) -> ButtonElement {
    let opacity = computed(move || style::availability_opacity(unavailable.get(), 1.0));
    btn.opacity(move || opacity.get())
        .disabled_style(|s| s.opacity(move || opacity.get()))
}

/// Gate a button with both real unavailability (which dims it) and a transient
/// guard such as IME composition or navigation lock (which disables input
/// without dimming).
pub fn with_guarded_availability(
    btn: ButtonElement,
    unavailable: Memo<bool>,
    guarded: Memo<bool>,
) -> ButtonElement {
    with_availability(
        btn.disabled(move || unavailable.get() || guarded.get()),
        unavailable,
    )
}

/// A compact decorative product icon hidden from accessibility tree duplication.
pub fn compact_icon(name: &str) -> Svg {
    style::icon(name)
        .size(px(dimension::COMPACT_ICON))
        .accessibility_elements_hidden(true)
}

fn tone_bg(tone: ButtonTone, hover: bool) -> AdaptiveColor {
    match tone {
        ButtonTone::Primary if hover => style::color(ColorRole::AccentHover).into(),
        ButtonTone::Primary => style::color(ColorRole::Accent).into(),
        ButtonTone::Secondary if hover => style::hover_surface(),
        ButtonTone::Secondary => style::surface_tint(),
        ButtonTone::Surface if hover => style::hover_surface(),
        ButtonTone::Surface => style::color(ColorRole::Pane).into(),
        ButtonTone::AccentSoft => style::selection_surface().into(),
        ButtonTone::SuccessSoft => {
            style::tint(ColorRole::Success, if hover { 0.22 } else { 0.14 }).into()
        }
        ButtonTone::Danger => style::color(ColorRole::Danger).into(),
        ButtonTone::DangerSoft => style::tint(
            ColorRole::DangerWash,
            if hover {
                surface::DANGER_HOVER
            } else {
                surface::DANGER_FILL
            },
        )
        .into(),
        ButtonTone::Ghost if hover => style::hover_surface(),
        ButtonTone::Ghost => AdaptiveColor::TRANSPARENT,
        ButtonTone::Glass if hover => style::neutral(surface::ACTION_HOVER),
        ButtonTone::Glass => style::neutral(surface::GLASS_FILL),
        ButtonTone::ElevatedRound if hover => style::wash_surface(),
        ButtonTone::ElevatedRound => AdaptiveColor::TRANSPARENT,
    }
}

fn tone_border(tone: ButtonTone, hover: bool) -> AdaptiveColor {
    match tone {
        ButtonTone::Secondary => style::surface_border(),
        ButtonTone::Surface if hover => style::color(ColorRole::Muted).into(),
        ButtonTone::Surface => style::color(ColorRole::SoftBorder).into(),
        ButtonTone::AccentSoft if hover => style::color(ColorRole::Accent).into(),
        ButtonTone::AccentSoft => style::selection_border().into(),
        ButtonTone::SuccessSoft if hover => style::color(ColorRole::Success).into(),
        ButtonTone::SuccessSoft => style::tint(ColorRole::Success, 0.4).into(),
        ButtonTone::DangerSoft => style::tint(ColorRole::DangerWash, surface::DANGER_EDGE).into(),
        ButtonTone::Glass => style::neutral(surface::GLASS_EDGE),
        ButtonTone::Primary
        | ButtonTone::Danger
        | ButtonTone::Ghost
        | ButtonTone::ElevatedRound => AdaptiveColor::TRANSPARENT,
    }
}

fn tone_ink(tone: ButtonTone, hover: bool) -> style::RoleColor {
    match tone {
        ButtonTone::Primary => style::color(ColorRole::OnAccent),
        ButtonTone::Secondary if hover => style::color(ColorRole::Text),
        ButtonTone::Secondary => style::color(ColorRole::Body),
        ButtonTone::Surface if hover => style::color(ColorRole::Text),
        ButtonTone::Surface => style::color(ColorRole::Muted),
        ButtonTone::AccentSoft | ButtonTone::ElevatedRound => style::color(ColorRole::Accent),
        ButtonTone::SuccessSoft => style::color(ColorRole::Success),
        ButtonTone::Danger => style::color(ColorRole::OnDanger),
        ButtonTone::DangerSoft => style::color(ColorRole::Danger),
        ButtonTone::Ghost | ButtonTone::Glass if hover => style::color(ColorRole::Text),
        ButtonTone::Ghost | ButtonTone::Glass => style::color(ColorRole::Muted),
    }
}

/// Apply tone colors, borders, and interaction states to any `ButtonElement`.
pub(crate) fn apply_reactive_tone(
    btn: ButtonElement,
    tone: impl Fn() -> ButtonTone + Copy + 'static,
) -> ButtonElement {
    style::press_feedback(
        focus_ring(btn)
            .border(px(dimension::BORDER))
            .bg(move || tone_bg(tone(), false))
            .border_color(move || tone_border(tone(), false))
            .text_color(move || tone_ink(tone(), false))
            .hover(move |s| {
                let s = s
                    .bg(move || tone_bg(tone(), true))
                    .border_color(move || tone_border(tone(), true))
                    .text_color(move || tone_ink(tone(), true));
                match tone() {
                    ButtonTone::Danger => s.opacity(0.88),
                    _ => s,
                }
            })
            .active(move |s| match tone() {
                ButtonTone::Primary => s
                    .bg(style::color(ColorRole::Accent))
                    .brightness(state::SEND_PRESSED_BRIGHTNESS),
                ButtonTone::Danger => s.opacity(0.76),
                ButtonTone::DangerSoft => s.opacity(state::DIALOG_PRESSED_OPACITY),
                ButtonTone::Glass => s.bg(style::neutral(surface::GLASS_ACTIVE)),
                ButtonTone::ElevatedRound => s.bg(style::color(ColorRole::Raised)),
                ButtonTone::Secondary
                | ButtonTone::Surface
                | ButtonTone::AccentSoft
                | ButtonTone::SuccessSoft
                | ButtonTone::Ghost => s.bg(style::raised_surface()),
            })
            .selected_style(move |s| match tone() {
                ButtonTone::Glass => s
                    .bg(style::neutral(surface::GLASS_ACTIVE))
                    .text_color(style::color(ColorRole::Text)),
                ButtonTone::AccentSoft => s
                    .bg(style::selection_surface())
                    .border_color(style::color(ColorRole::Accent))
                    .text_color(style::color(ColorRole::Accent)),
                _ => s
                    .bg(style::raised_surface())
                    .text_color(style::color(ColorRole::Text)),
            })
            .disabled_style(move |s| match tone() {
                ButtonTone::AccentSoft => s
                    .bg(AdaptiveColor::TRANSPARENT)
                    .border_color(style::color(ColorRole::SoftBorder))
                    .text_color(style::color(ColorRole::Quiet))
                    .opacity(state::DISABLED_OPACITY),
                _ => s.opacity(state::DISABLED_OPACITY),
            }),
        motion::PRESS_SCALE,
    )
}

/// Apply static tone colors and interaction states to any `ButtonElement`.
pub(crate) fn apply_tone(btn: ButtonElement, tone: ButtonTone) -> ButtonElement {
    apply_tone_with_scale(btn, tone, motion::PRESS_SCALE)
}

fn apply_tone_with_scale(btn: ButtonElement, tone: ButtonTone, press_scale: f32) -> ButtonElement {
    let base = focus_ring(btn)
        .border(px(dimension::BORDER))
        .bg(tone_bg(tone, false))
        .border_color(tone_border(tone, false))
        .text_color(tone_ink(tone, false));

    let base = match tone {
        ButtonTone::ElevatedRound => base.modern_popover().adaptive_rounded_full(),
        _ => base,
    };

    let base = match tone {
        ButtonTone::Danger => base.hover(|s| s.opacity(0.88)).active(|s| s.opacity(0.76)),
        ButtonTone::DangerSoft => base
            .hover(|s| {
                s.bg(tone_bg(ButtonTone::DangerSoft, true))
                    .text_color(tone_ink(ButtonTone::DangerSoft, true))
            })
            .active(|s| s.opacity(state::DIALOG_PRESSED_OPACITY)),
        ButtonTone::Primary => base
            .hover(|s| {
                s.bg(tone_bg(ButtonTone::Primary, true))
                    .text_color(tone_ink(ButtonTone::Primary, true))
            })
            .active(|s| {
                s.bg(style::color(ColorRole::Accent))
                    .brightness(state::SEND_PRESSED_BRIGHTNESS)
            }),
        ButtonTone::Glass => base
            .hover(|s| {
                s.bg(tone_bg(ButtonTone::Glass, true))
                    .text_color(tone_ink(ButtonTone::Glass, true))
            })
            .active(|s| s.bg(style::neutral(surface::GLASS_ACTIVE))),
        ButtonTone::ElevatedRound => base
            .hover(|s| s.bg(style::wash_surface()))
            .active(|s| s.bg(style::color(ColorRole::Raised))),
        _ => base
            .hover(move |s| {
                s.bg(tone_bg(tone, true))
                    .border_color(tone_border(tone, true))
                    .text_color(tone_ink(tone, true))
            })
            .active(|s| s.bg(style::raised_surface())),
    };

    let base = match tone {
        ButtonTone::Glass => base.selected_style(|s| {
            s.bg(style::neutral(surface::GLASS_ACTIVE))
                .text_color(style::color(ColorRole::Text))
        }),
        ButtonTone::AccentSoft => base.selected_style(|s| {
            s.bg(style::selection_surface())
                .border_color(style::color(ColorRole::Accent))
                .text_color(style::color(ColorRole::Accent))
        }),
        _ => base.selected_style(|s| {
            s.bg(style::raised_surface())
                .text_color(style::color(ColorRole::Text))
        }),
    };

    let base = match tone {
        ButtonTone::AccentSoft => base.disabled_style(|s| {
            s.bg(AdaptiveColor::TRANSPARENT)
                .border_color(style::color(ColorRole::SoftBorder))
                .text_color(style::color(ColorRole::Quiet))
                .opacity(state::DISABLED_OPACITY)
        }),
        _ => base.disabled_style(|s| s.opacity(state::DISABLED_OPACITY)),
    };
    style::press_feedback(base, press_scale)
}

/// Standard button frame with unified tone, sizing, and interaction states.
pub fn button(tone: ButtonTone, size: ButtonSize) -> ButtonElement {
    let base = raw_button()
        .flex_row()
        .items_center()
        .justify_center()
        .flex_none()
        .min_h(px(size.height()))
        .px(px(size.padding_x()))
        .gap(px(size.gap()))
        .adaptive_rounded(shape::CONTROL, shape::MOBILE_CONTROL)
        .modern_type(size.typography());
    apply_tone(base, tone)
}

/// Pill-shaped button variant for top-bar primary actions and status chips.
pub fn pill_button(tone: ButtonTone, size: ButtonSize) -> ButtonElement {
    button(tone, size).adaptive_rounded_full()
}

/// Button with a reactive tone selector (e.g. confirm dialogs switching between Primary/Danger).
pub fn reactive_button(
    tone: impl Fn() -> ButtonTone + Copy + 'static,
    size: ButtonSize,
) -> ButtonElement {
    let base = raw_button()
        .flex_row()
        .items_center()
        .justify_center()
        .flex_none()
        .h(px(size.height()))
        .px(px(size.padding_x()))
        .gap(px(size.gap()))
        .adaptive_rounded(shape::CONTROL, shape::MOBILE_CONTROL)
        .modern_type(size.typography());
    apply_reactive_tone(base, tone)
}

/// Button with a leading product icon.
pub fn labeled_button(tone: ButtonTone, size: ButtonSize, icon_name: &str) -> ButtonElement {
    let icon_px = size.icon_size();
    button(tone, size).child(
        style::icon(icon_name)
            .w(px(icon_px))
            .h(px(icon_px))
            .accessibility_elements_hidden(true),
    )
}

/// Compact inline/card action button that keeps a refined visual cap inside a
/// `MOBILE_TOUCH` transparent hit target on touch layouts.
pub fn compact_action_button(
    tone: ButtonTone,
    icon_name: &str,
    label: impl Fn() -> String + 'static,
) -> ButtonElement {
    let cap = view()
        .flex_row()
        .items_center()
        .justify_center()
        .flex_none()
        .max_w(percentage(1.0))
        .min_w(px(0.0))
        .min_h(px(ButtonSize::Dense.height()))
        .px(px(ButtonSize::Dense.padding_x()))
        .gap(px(ButtonSize::Dense.gap()))
        .style_when(style::is_touch_layout, |s| {
            s.min_h(px(dimension::MOBILE_COMPACT_ACTION))
                .py(px(space::XS))
                .px(px(space::MD))
                .gap(px(dimension::COMPOSER_PICKER_GAP))
        })
        .adaptive_rounded(shape::COMPOSER_CONTROL, shape::MOBILE_COMPOSER_CONTROL)
        .border(px(dimension::BORDER))
        .bg(tone_bg(tone, false))
        .border_color(tone_border(tone, false))
        .text_color(tone_ink(tone, false))
        .hover(move |s| {
            let s = s
                .bg(tone_bg(tone, true))
                .border_color(tone_border(tone, true))
                .text_color(tone_ink(tone, true));
            match tone {
                ButtonTone::Danger => s.opacity(0.88),
                _ => s,
            }
        })
        .style_when(
            || !reduce_motion(),
            |s| s.transition().duration(motion::FEEDBACK_MS).ease_out(),
        )
        .child(
            style::adaptive_icon(icon_name, dimension::COMPACT_ICON, dimension::MOBILE_ICON_SM)
                .flex_none()
                .accessibility_elements_hidden(true),
        )
        .child(
            text(label)
                .min_w(px(0.0))
                .modern_type(typography::SECONDARY)
                .style_when(style::is_touch_layout, |s| {
                    s.modern_type(typography::MOBILE_SEGMENT)
                        .font_weight(style::weight::MEDIUM)
                }),
        );

    style::press_feedback(
        focus_ring(raw_button())
            .flex_row()
            .items_center()
            .justify_center()
            .flex_none()
            .max_w(percentage(1.0))
            .min_w(px(0.0))
            .min_h(px(ButtonSize::Dense.height()))
            .style_when(style::is_touch_layout, |s| {
                s.min_h(|| px(style::mobile_touch_target()))
                    .min_w(|| px(style::mobile_touch_target()))
            })
            .adaptive_rounded(shape::COMPOSER_CONTROL, shape::MOBILE_COMPOSER_CONTROL)
            .bg(AdaptiveColor::TRANSPARENT)
            .hover(|s| s.bg(AdaptiveColor::TRANSPARENT))
            .active(move |s| match tone {
                ButtonTone::Primary => s
                    .bg(AdaptiveColor::TRANSPARENT)
                    .brightness(state::SEND_PRESSED_BRIGHTNESS),
                ButtonTone::Danger => s.bg(AdaptiveColor::TRANSPARENT).opacity(0.76),
                _ => s
                    .bg(AdaptiveColor::TRANSPARENT)
                    .opacity(state::DIALOG_PRESSED_OPACITY),
            })
            .disabled_style(|s| {
                s.bg(AdaptiveColor::TRANSPARENT)
                    .opacity(state::DISABLED_OPACITY)
            })
            .child(cap),
        motion::PRESS_SCALE,
    )
}

/// Square icon-only button with consistent hit target, focus ring, and disabled state.
pub fn icon_button(tone: ButtonTone, size: ButtonSize, icon_name: &str) -> ButtonElement {
    let box_size = size.height();
    let icon_px = size.icon_size();
    let base = raw_button()
        .flex_row()
        .items_center()
        .justify_center()
        .flex_none()
        .w(px(box_size))
        .h(px(box_size))
        .adaptive_rounded(shape::CONTROL, shape::MOBILE_CONTROL);
    apply_tone_with_scale(base, tone, motion::ICON_PRESS_SCALE).child(
        style::icon(icon_name)
            .w(px(icon_px))
            .h(px(icon_px))
            .accessibility_elements_hidden(true),
    )
}

/// Borderless compact toolbar icon button (24px default, or custom square size).
pub fn toolbar_icon_button(icon_name: &str, size: f32) -> ButtonElement {
    let base = raw_button()
        .flex_row()
        .items_center()
        .justify_center()
        .flex_none()
        .w(px(size))
        .h(px(size))
        .style_when(style::is_touch_layout, |s| {
            s.w(|| px(style::mobile_touch_target()))
                .h(|| px(style::mobile_touch_target()))
        })
        .adaptive_rounded(shape::CONTROL, shape::MOBILE_CONTROL);
    apply_tone_with_scale(base, ButtonTone::Ghost, motion::ICON_PRESS_SCALE).child(
        style::adaptive_icon(icon_name, dimension::COMPACT_ICON, dimension::MOBILE_ICON_MD)
            .accessibility_elements_hidden(true),
    )
}

/// Touch-target button for compact/mobile surfaces (e.g. touch key bars).
pub fn touch_button() -> ButtonElement {
    button(ButtonTone::Ghost, ButtonSize::Touch)
        .min_w(px(dimension::TOUCH_TARGET))
        .px(px(0.0))
}

/// Compact inline disclosure toggle button with rotating or stateful chevron + label.
pub fn disclosure_toggle(
    expanded: impl Fn() -> bool + Copy + 'static,
    label: impl Fn() -> String + 'static,
    on_toggle: impl Fn() + 'static,
) -> ButtonElement {
    button(ButtonTone::Ghost, ButtonSize::Compact)
        .px(px(space::XS))
        .gap(px(space::XS))
        .style_when(style::is_touch_layout, |s| {
            s.min_h(|| px(style::mobile_touch_target()))
                .px(px(space::SM))
                .modern_type(typography::MOBILE_SEGMENT)
        })
        .text_color(style::color(ColorRole::Muted))
        .on_press(on_toggle)
        .child(
            style::adaptive_icon(
                "chevron-right",
                dimension::COMPACT_ICON,
                dimension::MOBILE_ICON_XS,
            )
            .rotate(move || deg(if expanded() { 90.0 } else { 0.0 }))
            .style_when(
                || !reduce_motion(),
                |s| s.transition().duration(motion::FEEDBACK_MS).ease_out(),
            )
            .accessibility_elements_hidden(true),
        )
        .child(text(label))
}

/// Compact inline disclosure toggle with `AccessibilityState::expanded` semantics on a `View` host.
pub fn disclosure_view(
    expanded: impl Fn() -> bool + Copy + 'static,
    label: impl Fn() -> String + Copy + 'static,
    on_toggle: impl Fn() + 'static,
) -> View {
    style::press_feedback(
        view()
            .role(AccessibilityRole::Button)
            .focusable(true)
            .flex_row()
            .items_center()
            .justify_center()
            .flex_none()
            .h(px(dimension::COMPACT_CONTROL_HEIGHT))
            .px(px(space::XS))
            .gap(px(space::XS))
            .style_when(style::is_touch_layout, |s| {
                s.h(auto())
                    .min_h(|| px(style::mobile_touch_target()))
                    .px(px(space::SM))
                    .modern_type(typography::MOBILE_SEGMENT)
            })
            .adaptive_rounded(shape::CONTROL, shape::MOBILE_CONTROL)
            .text_color(style::color(ColorRole::Muted))
            .hover(|s| {
                s.bg(style::hover_surface())
                    .text_color(style::color(ColorRole::Text))
            })
            .active(|s| s.bg(style::raised_surface()))
            .focus_visible(|s| {
                s.outline(px(dimension::FOCUS_RING))
                    .outline_color(style::color(ColorRole::Focus))
            })
            .disabled_style(|s| s.opacity(state::DISABLED_OPACITY))
            .accessibility_state(move || nsh_core::AccessibilityState {
                expanded: Some(expanded()),
                ..Default::default()
            })
            .optional_label(move || Some(label().into()))
            .on_press(on_toggle)
            .child(
                style::adaptive_icon(
                    "chevron-right",
                    dimension::COMPACT_ICON,
                    dimension::MOBILE_ICON_XS,
                )
                .rotate(move || deg(if expanded() { 90.0 } else { 0.0 }))
                .style_when(
                    || !reduce_motion(),
                    |s| s.transition().duration(motion::FEEDBACK_MS).ease_out(),
                )
                .accessibility_elements_hidden(true),
            )
            .child(text(label)),
        motion::PRESS_SCALE,
    )
}

/// Interactive square/rectangular tile trigger for attachments and media thumbnails.
pub fn tile_button(size: f32) -> ButtonElement {
    style::press_feedback(
        focus_ring(raw_button())
            .flex_col()
            .items_center()
            .justify_center()
            .flex_none()
            .w(px(size))
            .h(px(size))
            .adaptive_rounded(shape::MEDIA, shape::MOBILE_MEDIA)
            .bg(style::color(ColorRole::Inset))
            .border(px(dimension::BORDER))
            .border_color(style::line_border())
            .overflow_hidden()
            .hover(|s| s.bg(style::wash_surface()))
            .active(|s| s.bg(style::color(ColorRole::Raised)))
            .disabled_style(|s| s.opacity(state::DISABLED_OPACITY)),
        motion::PRESS_SCALE,
    )
}
