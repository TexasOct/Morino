//! Branch identity colours and the chips that carry them.
//!
//! A branch keeps one tint for as long as its full ref is unchanged: the same
//! colour marks its rail, its commit chips, its topology card and its header.
//! The palette is the shared Git lane family, so branch marks read as part of
//! the same product rather than a separate colour system.
use nsh_core::prelude::*;
use octarium_ui_kit::style::{self, ColorRole, ModernStyled, typography};

/// FNV-1a over the full ref: identity, never the row position in the graph.
pub fn branch_role(reference: &str) -> ColorRole {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in reference.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    style::git_lane(hash as usize)
}

/// Borderless semantic ref pill (`git-branch`, `cloud`, `tag`) tinted by identity role.
pub fn ref_pill(
    icon: &'static str,
    label: impl Fn() -> String + 'static,
    role: impl Fn() -> ColorRole + Copy + 'static,
) -> View {
    octarium_ui_kit::badge::ref_pill(icon, label, role)
}

/// Branch chip: semantic branch icon, tinted surface and the branch name.
pub fn branch_chip(
    label: impl Fn() -> String + 'static,
    role: impl Fn() -> ColorRole + Copy + 'static,
) -> View {
    ref_pill("git-branch", label, role)
}

/// Status chip for a derivation state; the tone carries the meaning.
pub fn status_chip(
    label: impl Fn() -> String + 'static,
    tone: octarium_ui_kit::badge::BadgeTone,
) -> View {
    octarium_ui_kit::badge::chip(tone)
        .child(text(label).modern_type(typography::SECONDARY).truncate())
}
