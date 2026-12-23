//! Shared visual styles for native Markdown; never rewrites the document.
use nsh_base::text_view::{PartStyle, TextViewStyles};
use nsh_core::{element::StyleRefinement, prelude::*};
use octarium_ui_kit::style::{
    self, ColorRole, ModernStyled, dimension, shape, space,
    surface::{BADGE, INLINE_CODE_FILL},
    typography, weight,
};

fn part(style: StyleRefinement) -> Option<PartStyle> {
    Some(nsh_core::element::Style::from(style).into())
}

/// Native parts shared by conversation Markdown and file previews.
pub fn reading_styles() -> TextViewStyles {
    reading_styles_with(style::ui_type)
}

/// File previews keep document typography independent of the UI override.
pub fn file_reading_styles() -> TextViewStyles {
    reading_styles_with(style::file_type)
}

fn reading_styles_with<F: Fn() -> style::TypeRole + Copy + 'static>(
    type_for: impl Fn(style::TypeRole) -> F,
) -> TextViewStyles {
    let base = StyleRefinement::default;
    let typed = |role| {
        let metrics = type_for(role);
        base()
            .text_size(move || px(metrics().size))
            .line_height(move || px(metrics().line_height))
    };
    let typed_adaptive = |desktop: style::TypeRole, mobile: style::TypeRole| {
        let d = type_for(desktop);
        let m = type_for(mobile);
        base()
            .text_size(move || {
                px(if style::is_mobile_layout() {
                    m().size
                } else {
                    d().size
                })
            })
            .line_height(move || {
                px(if style::is_mobile_layout() {
                    m().line_height
                } else {
                    d().line_height
                })
            })
    };
    TextViewStyles {
        root: part(
            typed(typography::BODY)
                .w_full()
                .min_w(px(0.0))
                .text_color(style::color(ColorRole::Body))
                .gap(px(0.0)),
        ),
        heading: part(
            base()
                .font_weight(weight::STRONG)
                .text_color(style::color(ColorRole::ReadingHeading)),
        ),
        paragraph: part(base().mb(px(space::SM))),
        heading1: part(
            typed(typography::READING_H1)
                .letter_spacing(px(typography::READING_H1_TRACKING))
                .mb(px(space::XXS)),
        ),
        heading2: part(
            typed(typography::READING_H2)
                .letter_spacing(px(typography::READING_H2_TRACKING))
                .mt(px(space::LG))
                .mb(px(space::XXS)),
        ),
        heading3: part(
            typed(typography::READING_H3)
                .mt(px(dimension::READING_HEADING_TOP))
                .mb(px(dimension::READING_HEADING_BOTTOM)),
        ),
        heading4: part(
            typed(typography::READING_H3)
                .mt(px(dimension::READING_HEADING_TOP))
                .mb(px(dimension::READING_HEADING_BOTTOM)),
        ),
        heading5: part(typed(typography::BODY).mt(px(space::XS))),
        heading6: part(
            typed(typography::BODY)
                .mt(px(space::XS))
                .text_color(style::color(ColorRole::Muted)),
        ),
        strong: part(
            base()
                .font_weight(weight::STRONG)
                .text_color(style::color(ColorRole::Text)),
        ),
        code: part(
            typed_adaptive(typography::INLINE_CODE, typography::MOBILE_INLINE_CODE)
                .text_color(style::color(ColorRole::InlineCode))
                .bg(style::neutral(INLINE_CODE_FILL))
                .px(px(dimension::INLINE_CODE_X))
                .py(px(dimension::INLINE_CODE_Y))
                .rounded(px(shape::INLINE)),
        ),
        link: part(base().text_color(style::color(ColorRole::Link)).underline()),
        blockquote: part(
            base()
                .ps(px(space::MD))
                .py(px(space::XS))
                .text_color(style::color(ColorRole::Body)),
        ),
        // NSH applies Blockquote to alerts too. Keep their severity tint and frame.
        alert: part(
            base()
                .ps(px(space::LG))
                .text_color(style::color(ColorRole::Body)),
        ),
        // Leave room around the block frame without changing text spacing.
        code_block: part(
            base()
                .w_full()
                .min_w(px(0.0))
                .my(px(space::SM))
                .modern_card(),
        ),
        code_block_scroll: part(base().w_full().min_w(px(0.0))),
        code_block_code: part(
            typed_adaptive(typography::CODE, typography::MOBILE_CODE)
                .text_color(style::color(ColorRole::Body))
                .px(px(space::MD))
                .py(px(space::SM)),
        ),
        // Keep the native column sizing, alignment and horizontal scroller.
        table: part(
            typed_adaptive(typography::BODY, typography::MOBILE_BODY)
                .w_full()
                .min_w(px(0.0))
                .my(px(space::SM)),
        ),
        // Constrain the viewport, not the intrinsic grid tracks. The grid
        // remains scrollable out to the final column at split-pane widths.
        table_scroll: part(base().w_full().min_w(px(0.0))),
        // Give the entire grid one outline; use only horizontal rules inside.
        table_grid: part(
            base()
                .rounded(px(shape::MEDIA))
                .overflow_hidden()
                .border(px(dimension::BORDER))
                .border_color(style::surface_border()),
        ),
        table_head: part(base().bg(style::neutral(BADGE))),
        table_cell: part(
            base()
                .border_r(px(0.0))
                .border_b_color(style::surface_border())
                .px(px(dimension::READING_INSET_X))
                .py(px(space::XS)),
        ),
        table_header_cell: part(
            typed_adaptive(typography::BODY, typography::MOBILE_BODY)
                .font_weight(weight::STRONG)
                .text_color(style::color(ColorRole::Text)),
        ),
        list_marker: part(base().text_color(style::color(ColorRole::SecondaryControl))),
        rule: part(base().border_color(style::color(ColorRole::SoftBorder))),
        ..Default::default()
    }
}
