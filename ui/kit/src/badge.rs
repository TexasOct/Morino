//! Unified badges, pills, chips, status dots, and host identity dots.

use crate::style::{
    self, ColorRole, ModernStyled, RoleColor, dimension, shape, space, typography, weight,
};
use nsh_core::prelude::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BadgeTone {
    Neutral,
    Accent,
    Success,
    Warning,
    Danger,
}

fn tone_bg(tone: BadgeTone) -> AdaptiveColor {
    match tone {
        BadgeTone::Neutral => style::surface_tint(),
        BadgeTone::Accent => style::selection_surface().into(),
        BadgeTone::Success => style::color(ColorRole::SuccessSurface).into(),
        BadgeTone::Warning => style::color(ColorRole::Overlay).into(),
        BadgeTone::Danger => style::color(ColorRole::DangerSurface).into(),
    }
}

fn tone_border(tone: BadgeTone) -> AdaptiveColor {
    match tone {
        BadgeTone::Neutral => style::surface_border(),
        BadgeTone::Accent => style::selection_border().into(),
        BadgeTone::Success => style::tint(ColorRole::Success, 0.28).into(),
        BadgeTone::Warning => style::tint(ColorRole::Warning, 0.28).into(),
        BadgeTone::Danger => style::tint(ColorRole::Danger, 0.25).into(),
    }
}

pub(crate) fn tone_ink(tone: BadgeTone) -> RoleColor {
    match tone {
        BadgeTone::Neutral => style::color(ColorRole::Muted),
        BadgeTone::Accent => style::color(ColorRole::Accent),
        BadgeTone::Success => style::color(ColorRole::Success),
        BadgeTone::Warning => style::color(ColorRole::Warning),
        BadgeTone::Danger => style::color(ColorRole::Danger),
    }
}

/// Compact rounded tag/chip surface for labels, branches, and key-value chips.
pub fn chip(tone: BadgeTone) -> View {
    view()
        .flex_row()
        .items_center()
        .flex_none()
        .gap(px(space::XXS))
        .px(px(space::XS))
        .py(px(space::XXS))
        .rounded(px(shape::CONTROL))
        .bg(tone_bg(tone))
        .border(px(dimension::BORDER))
        .border_color(tone_border(tone))
        .text_color(tone_ink(tone))
}

fn context_chip_with_tone(
    icon_name: &str,
    test_id: &'static str,
    label: impl Fn() -> String + 'static,
    title: impl Fn() -> String + 'static,
    tone: ColorRole,
    accent: bool,
) -> View {
    view()
        .test_id(test_id)
        .flex_row()
        .flex_none()
        .items_center()
        .h(px(22.0))
        .px(px(6.0))
        .gap(px(space::XXS))
        .rounded(px(shape::TAB_CLOSE))
        .bg(move || -> AdaptiveColor {
            if accent {
                style::selection_surface().into()
            } else {
                style::wash_surface()
            }
        })
        .border(px(dimension::BORDER))
        .border_color(move || -> AdaptiveColor {
            if accent {
                style::selection_border().into()
            } else {
                style::line_border()
            }
        })
        .label(move || SharedString::from(title()))
        .child(
            style::icon(icon_name)
                .size(px(12.0))
                .text_color(style::color(tone))
                .flex_none(),
        )
        .child(
            text(label)
                .truncate()
                .min_w(px(0.0))
                .modern_type(typography::WORKSPACE_METADATA)
                .text_color(style::color(tone)),
        )
}

/// One-line workspace context chip placed on a pane header (for example a
/// branch name or linked worktree). Shared by features so the 22 pt chrome
/// keeps one recipe across Sessions, Terminal and Git.
pub fn context_chip(
    icon_name: &str,
    test_id: &'static str,
    label: impl Fn() -> String + 'static,
    title: impl Fn() -> String + 'static,
) -> View {
    context_chip_with_tone(icon_name, test_id, label, title, ColorRole::Muted, false)
}

/// Accent-tinted variant of [`context_chip`] for linked worktrees or active workspace context.
pub fn context_chip_accent(
    icon_name: &str,
    test_id: &'static str,
    label: impl Fn() -> String + 'static,
    title: impl Fn() -> String + 'static,
) -> View {
    context_chip_with_tone(icon_name, test_id, label, title, ColorRole::Link, true)
}

/// Borderless tinted reference badge with leading semantic icon (`git-branch`, `cloud`, `tag`).
pub fn ref_pill(
    icon_name: &'static str,
    label: impl Fn() -> String + 'static,
    role: impl Fn() -> ColorRole + Copy + 'static,
) -> View {
    view()
        .flex_row()
        .items_center()
        .flex_none()
        .h(px(20.0))
        .px(px(6.0))
        .gap(px(4.0))
        .rounded(px(shape::CODE))
        .bg(move || style::tint(role(), 0.16))
        .text_color(move || style::color(role()))
        .child(
            style::icon(icon_name)
                .size(px(12.0))
                .flex_none()
                .text_color(move || style::color(role()))
                .accessibility_elements_hidden(true),
        )
        .child(
            text(label)
                .modern_type(typography::SECONDARY)
                .font_weight(weight::STRONG)
                .tabular_nums()
                .truncate(),
        )
}

fn author_initials(name: &str) -> String {
    let mut out = String::new();
    for word in name.split_whitespace().take(2) {
        if let Some(ch) = word.chars().next() {
            for upper in ch.to_uppercase() {
                out.push(upper);
            }
        }
    }
    if out.is_empty() {
        out.push('?');
    }
    out
}

fn author_role(name: &str) -> ColorRole {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.trim().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    style::git_lane(hash as usize)
}

/// Compact circular initials avatar tinted deterministically by author name.
pub fn initials_avatar(name: impl Fn() -> String + Copy + 'static, size: f32) -> View {
    let role = move || author_role(&name());
    let font_size = (size * 0.46).max(9.0);
    view()
        .flex_row()
        .items_center()
        .justify_center()
        .flex_none()
        .w(px(size))
        .h(px(size))
        .rounded_full()
        .bg(move || style::tint(role(), 0.22))
        .child(
            text(move || author_initials(&name()))
                .text_size(px(font_size))
                .line_height(px(size))
                .font_weight(weight::STRONG)
                .text_color(move || style::color(role()))
                .accessibility_elements_hidden(true),
        )
}

/// A chip whose surface, border and ink carry a caller's identity colour,
/// such as a Git branch lane or a workspace accent. Layout matches `chip`.
pub fn lane_chip(role: impl Fn() -> ColorRole + Copy + 'static) -> View {
    view()
        .flex_row()
        .items_center()
        .flex_none()
        .gap(px(space::XXS))
        .px(px(space::XS))
        .py(px(space::XXS))
        .rounded(px(shape::CONTROL))
        .bg(move || style::tint(role(), 0.14))
        .border(px(dimension::BORDER))
        .border_color(move || style::tint(role(), 0.36))
        .text_color(move || style::color(role()))
}

/// Small colour dot that marks an identity inside a chip or list row.
pub fn dot(role: impl Fn() -> ColorRole + Copy + 'static) -> View {
    view()
        .flex_none()
        .size(px(dimension::STATUS_DOT))
        .rounded_full()
        .bg(move || style::color(role()))
}

/// Full-pill status badge (e.g. working indicator, floating feedback pills, branch tags).
pub fn pill(tone: BadgeTone) -> View {
    view()
        .flex_row()
        .items_center()
        .flex_none()
        .gap(px(space::XS))
        .px(px(space::MD))
        .py(px(space::XS))
        .rounded_full()
        .bg(tone_bg(tone))
        .border(px(dimension::BORDER))
        .border_color(tone_border(tone))
        .text_color(tone_ink(tone))
}

/// Small numeric count badge (e.g. archive group count).
pub fn count_badge(count: impl Fn() -> String + 'static) -> View {
    view()
        .flex_row()
        .items_center()
        .justify_center()
        .flex_none()
        .h(px(dimension::ICON))
        .px(px(space::XS + 1.0))
        .rounded(px(shape::KEYCAP))
        .bg(style::surface_tint())
        .child(
            text(count)
                .modern_type(typography::SECONDARY)
                .tabular_nums()
                .text_color(style::color(ColorRole::Quiet)),
        )
}

/// Circular icon badge used in status confirmations and selected cards.
pub fn icon_circle(icon_name: &str, tone: BadgeTone, size: f32, icon_size: f32) -> View {
    view()
        .flex_row()
        .items_center()
        .justify_center()
        .flex_none()
        .w(px(size))
        .h(px(size))
        .rounded_full()
        .bg(tone_bg(tone))
        .child(
            style::icon(icon_name)
                .w(px(icon_size))
                .h(px(icon_size))
                .text_color(tone_ink(tone))
                .accessibility_elements_hidden(true),
        )
}

/// Binary online/offline connection status dot.
pub fn connection_dot(online: impl Fn() -> bool + Copy + 'static) -> View {
    view()
        .flex_none()
        .size(px(dimension::STATUS_DOT))
        .rounded_full()
        .bg(move || {
            style::color(if online() {
                ColorRole::Success
            } else {
                ColorRole::Muted
            })
        })
}

/// Unified host identity indicator dot (filled when active, hollow ring when inactive).
pub fn host_dot(
    index: impl Fn() -> usize + Copy + 'static,
    active: impl Fn() -> bool + Copy + 'static,
) -> View {
    view()
        .flex_none()
        .size(px(dimension::STATUS_DOT))
        .rounded_full()
        .border(px(1.25))
        .border_color(move || style::host_dot_color(index()))
        .bg(move || {
            if active() {
                style::host_dot_color(index())
            } else {
                AdaptiveColor::TRANSPARENT
            }
        })
}
