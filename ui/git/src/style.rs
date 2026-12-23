//! Git-specific layout metrics, typography, surface alphas, and view recipes.
//!
//! Shared semantic colors, base scales, and generic controls live in
//! [`octarium_ui_kit`]; this module owns only Git-exclusive tokens and helpers.

use nsh_core::prelude::*;
use octarium_ui_kit::style::{
    self, ColorRole, ModernStyled,
    dimension::{BORDER, MOBILE_TREE_DEPTH},
    shape::CODE,
    typography::SECONDARY,
    weight,
};

pub(crate) mod surface {
    pub(crate) const DIFF_ADD_FILL_ALPHA: f32 = 0.11;
    pub(crate) const DIFF_HEADER_FILL_ALPHA: f32 = 0.12;
    pub(crate) const DIFF_INLINE_HIGHLIGHT_ALPHA: f32 = 0.24;
}

pub(crate) mod shape {
    pub(crate) const BRANCH: f32 = 6.0;
}

pub(crate) mod typography {
    use octarium_ui_kit::style::TypeRole;

    #[allow(dead_code)]
    pub(crate) const BRANCH: TypeRole = TypeRole::new(11.5, 15.0);
}

pub(crate) mod dimension {
    use octarium_ui_kit::style::dimension::{BORDER, FILE_TREE_DEPTH};
    pub(crate) const GIT_DETAIL_STACK_AT: f32 = 460.0;
    pub(crate) const GIT_TOOLBAR_ICON: f32 = 14.0;
    /// Keep at least this much room for the file identity before wrapping actions.
    pub(crate) const GIT_PATCH_IDENTITY_MIN: f32 = 132.0;
    pub(crate) const GIT_FILES_RAIL_MIN: f32 = 144.0;
    pub(crate) const GIT_FILES_RAIL_MAX: f32 = 210.0;
    pub(crate) const GIT_FILES_STACK_HEIGHT: f32 = 128.0;
    pub(crate) const GIT_SIDEBAR_SELECTOR_WIDTH: f32 = 216.0;
    pub(crate) const GIT_GRAPH_FILTER_POPUP: f32 = 204.0;
    pub(crate) const GIT_STAT_GAP: f32 = 6.0;
    pub(crate) const GIT_TREE_DEPTH: f32 = FILE_TREE_DEPTH;
    pub(crate) const GIT_TREE_GUIDE_X: f32 = GIT_TREE_DEPTH - BORDER;
    pub(crate) const DIFF_ROW_HEIGHT: f32 = 22.0;
    pub(crate) const DIFF_LINE_NUMBER_WIDTH: f32 = 40.0;
    pub(crate) const DIFF_PREVIEW_HEIGHT: f32 = 200.0;
    pub(crate) const DIFF_INSPECTOR_HEIGHT: f32 = 420.0;
}

/// Exactly one semantic indentation slot per ancestor. A slot's trailing
/// hairline joins across adjacent rows, including an expanded empty row.
/// This is decoration only: it owns neither focus nor business identity.
pub(crate) fn git_tree_guides(depth: usize) -> View {
    // Guide n runs under the icon in the ancestor at depth n. The guide
    // sits inside the indent, without moving the current row's hit target.
    view()
        .flex_row()
        .h_full()
        .flex_none()
        .children((0..depth).map(|_| {
            view()
                .relative()
                .w(px(dimension::GIT_TREE_DEPTH))
                .style_when(style::is_touch_layout, |s| s.w(px(MOBILE_TREE_DEPTH)))
                .h_full()
                .flex_none()
                .child(
                    view()
                        .absolute()
                        .top(px(0.0))
                        .bottom(px(0.0))
                        .left(px(dimension::GIT_TREE_GUIDE_X))
                        .style_when(style::is_touch_layout, |s| {
                            s.left(px(MOBILE_TREE_DEPTH - BORDER))
                        })
                        .w(px(BORDER))
                        .bg(style::line_border())
                        .pointer_events(PointerEvents::None),
                )
        }))
}

/// Borderless tinted reference badge with leading semantic icon (`git-branch`, `cloud`, `tag`).
pub(crate) fn ref_pill(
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
        .rounded(px(CODE))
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
                .modern_type(SECONDARY)
                .font_weight(weight::STRONG)
                .tabular_nums()
                .truncate(),
        )
}

#[cfg(test)]
mod tests {
    use super::dimension;

    #[test]
    fn git_tree_depth_matches_shared_file_tree_depth() {
        assert_eq!(
            dimension::GIT_TREE_DEPTH,
            octarium_ui_kit::style::dimension::FILE_TREE_DEPTH
        );
        assert_eq!(dimension::GIT_TREE_DEPTH, 14.0);
    }
}
