//! Branch identity colours and the chips that carry them.
//!
//! A branch keeps one tint for as long as its full ref is unchanged: the same
//! colour marks its rail, its commit chips, its topology card and its header.
//! The palette is the shared Git lane family, so branch marks read as part of
//! the same product rather than a separate colour system.
use nsh_core::prelude::*;
use octarium_ui_kit::style::{self, ColorRole, ModernStyled, space, typography};

/// FNV-1a over the full ref: identity, never the row position in the graph.
pub fn branch_role(reference: &str) -> ColorRole {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in reference.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    style::git_lane(hash as usize)
}

/// Branch chip: identity dot, tinted surface and the branch name.
pub fn branch_chip(
    label: impl Fn() -> String + 'static,
    role: impl Fn() -> ColorRole + Copy + 'static,
) -> View {
    octarium_ui_kit::badge::lane_chip(role)
        .child(octarium_ui_kit::badge::dot(role))
        .child(
            text(label)
                .modern_type(typography::SECONDARY)
                .tabular_nums()
                .truncate(),
        )
}

/// Status chip for a derivation state; the tone carries the meaning.
pub fn status_chip(
    label: impl Fn() -> String + 'static,
    tone: octarium_ui_kit::badge::BadgeTone,
) -> View {
    octarium_ui_kit::badge::chip(tone)
        .child(text(label).modern_type(typography::SECONDARY).truncate())
}

/// Pressable branch filter chip for the graph header.
pub fn branch_filter_chip(
    label: impl Fn() -> String + 'static,
    role: impl Fn() -> ColorRole + Copy + 'static,
    selected: impl Fn() -> bool + Copy + 'static,
) -> nsh_base::ButtonElement {
    octarium_ui_kit::button::button(
        octarium_ui_kit::button::ButtonTone::Ghost,
        octarium_ui_kit::button::ButtonSize::Compact,
    )
    .flex_none()
    .gap(px(space::XS))
    .px(px(space::SM))
    .rounded_full()
    .bg(move || style::tint(role(), if selected() { 0.20 } else { 0.10 }))
    .border(px(style::dimension::BORDER))
    .border_color(move || {
        if selected() {
            style::color(role())
        } else {
            style::tint(role(), 0.30)
        }
    })
    .text_color(move || style::color(role()))
    .child(octarium_ui_kit::badge::dot(role))
    .child(
        text(label)
            .modern_type(typography::SECONDARY)
            .tabular_nums()
            .truncate(),
    )
}
