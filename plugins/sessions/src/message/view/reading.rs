//! Per-message overrides for technical payloads and local file links.
use morino_ui_kit::style::{self, ColorRole, ModernStyled, space, typography};
use morino_ui_text::markdown::reading_styles;
use nsh_base::text_view::{PartStyle, TextViewStyles};
use nsh_core::{element::StyleRefinement, prelude::*};

use crate::message::style::typography::{MOBILE_USER_MESSAGE, TOOL, TOOL_COMMAND};

fn part(style: StyleRefinement) -> Option<PartStyle> {
    Some(nsh_core::element::Style::from(style).into())
}

/// Technical group payloads share their row's single inset, while user message
/// bubbles use the compact user message role (`USER_MESSAGE`).
pub(super) fn styles_in_context(compact: bool, user_bubble: bool) -> TextViewStyles {
    let mut styles = reading_styles();
    if compact {
        let base = StyleRefinement::default;
        styles.root = part(
            base()
                .w_full()
                .min_w(px(0.0))
                .modern_type(TOOL_COMMAND)
                .text_color(style::color(ColorRole::Body))
                .gap(px(space::XS)),
        );
        let heading = || part(base().modern_type(TOOL).m(px(0.0)));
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
                .modern_type(TOOL_COMMAND)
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
                .modern_type(TOOL_COMMAND)
                .text_color(style::color(ColorRole::Body))
                .p(px(0.0)),
        );
    } else if user_bubble {
        let desktop = style::ui_type(crate::message::style::typography::USER_MESSAGE);
        let mobile = style::ui_type(MOBILE_USER_MESSAGE);
        styles.root = part(
            StyleRefinement::default()
                .w_full()
                .min_w(px(0.0))
                .text_size(move || {
                    px(if style::is_mobile_layout() {
                        mobile().size
                    } else {
                        desktop().size
                    })
                })
                .line_height(move || {
                    px(if style::is_mobile_layout() {
                        mobile().line_height
                    } else {
                        desktop().line_height
                    })
                })
                .font_weight(crate::message::style::weight::USER_MESSAGE)
                .text_color(style::color(ColorRole::Text))
                .gap(px(0.0)),
        );
    } else {
        let desktop = style::ui_type(typography::BODY);
        let mobile = style::ui_type(typography::MOBILE_BODY);
        styles.root = part(
            StyleRefinement::default()
                .w_full()
                .min_w(px(0.0))
                .text_size(move || {
                    px(if style::is_mobile_layout() {
                        mobile().size
                    } else {
                        desktop().size
                    })
                })
                .line_height(move || {
                    px(if style::is_mobile_layout() {
                        mobile().line_height
                    } else {
                        desktop().line_height
                    })
                })
                .text_color(style::color(ColorRole::Body))
                .gap(px(0.0)),
        );
    }
    styles
}

pub(in crate::message::view) mod file_links;
