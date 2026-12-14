//! Per-message overrides for technical payloads and local file links.
use nsh_base::text_view::{PartStyle, TextViewStyles};
use nsh_core::{element::StyleRefinement, prelude::*};
use octarium_ui_kit::style::{self, ColorRole, ModernStyled, space, typography};
use octarium_ui_text::markdown::reading_styles;

fn part(style: StyleRefinement) -> Option<PartStyle> {
    Some(nsh_core::element::Style::from(style).into())
}

/// Technical group payloads share their row's single inset. This is local to
/// that reading participant, never a global Markdown/code typography override.
pub(super) fn styles_in_context(compact: bool) -> TextViewStyles {
    let mut styles = reading_styles();
    if compact {
        let base = StyleRefinement::default;
        styles.root = part(
            base()
                .w_full()
                .min_w(px(0.0))
                .modern_type(typography::TOOL_COMMAND)
                .text_color(style::color(ColorRole::Body))
                .gap(px(space::XS)),
        );
        let heading = || part(base().modern_type(typography::TOOL).m(px(0.0)));
        styles.heading1 = heading();
        styles.heading2 = heading();
        styles.heading3 = heading();
        styles.heading4 = heading();
        styles.heading5 = heading();
        styles.heading6 = heading();
        styles.blockquote = part(
            base()
                .ps(px(space::SM))
                .text_color(style::color(ColorRole::Muted)),
        );
        // The native code block binds its theme fill; a bound transparent
        // override wins too (a static transparent part would not clear it).
        styles.code = part(
            base()
                .modern_type(typography::TOOL_COMMAND)
                .bg(|| AdaptiveColor::TRANSPARENT),
        );
        styles.code_block = part(
            base()
                .w_full()
                .min_w(px(0.0))
                .bg(|| AdaptiveColor::TRANSPARENT)
                .border(px(0.0))
                .rounded(px(0.0)),
        );
        // Leave code_block_scroll untouched: long code still scrolls locally.
        styles.code_block_code = part(
            base()
                .modern_type(typography::TOOL_COMMAND)
                .text_color(style::color(ColorRole::Body))
                .p(px(0.0)),
        );
    }
    styles
}

mod file_links;
pub(super) use file_links::{link_files, plain_file_links};
