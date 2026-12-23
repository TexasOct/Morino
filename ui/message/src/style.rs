//! Message-stream layout metrics, typography, shapes, motions, and view recipes.
//!
//! Shared semantic colors, base scales, and generic controls live in
//! [`octarium_ui_kit`]; this module owns only message/tool-row tokens and
//! compositions shared by [`crate::view`] and `octarium-ui-sessions`.

use nsh_base::ButtonElement;
use nsh_core::prelude::*;
use octarium_ui_kit::style::{
    self, ColorRole, ModernStyled,
    dimension::{BORDER, COMPACT_ICON, MOBILE_ICON_SM},
    shape::{CODE, MOBILE_CARD},
    space,
    typography::MOBILE_META,
};

pub mod surface {
    pub const TOOL_HOVER: [f32; 2] = [0.055, 0.06];
    pub const TOOL_HOVER_EDGE: [f32; 2] = [0.105, 0.13];
}

pub mod shape {
    pub const MESSAGE: f32 = 24.0;
    pub const MOBILE_MESSAGE: f32 = 18.0;
    /// The trailing corner that gives a right-aligned user bubble its direction.
    pub const MESSAGE_TAIL: f32 = 6.0;
    pub const TOOL_GROUP: f32 = 8.0;
    pub const MOBILE_TOOL_GROUP: f32 = 12.0;
}

pub mod weight {
    use nsh_core::element::FontWeight;

    pub const USER_MESSAGE: FontWeight = FontWeight(480);
}

pub mod typography {
    use octarium_ui_kit::style::TypeRole;

    pub const USER_MESSAGE: TypeRole = TypeRole::new(13.5, 21.6);
    pub const MOBILE_USER_MESSAGE: TypeRole = TypeRole::new(15.0, 23.0);
    pub const REPLY_ACTION: TypeRole = TypeRole::new(12.0, 16.0);
    pub const TOOL: TypeRole = TypeRole::new(12.75, 19.7625);
    pub const TOOL_COMMAND: TypeRole = TypeRole::new(12.0, 18.6);
    pub const TOOL_META: TypeRole = TypeRole::new(10.95, 16.9725);
}

pub mod dimension {

    use octarium_ui_kit::style::dimension::COMPACT_CONTROL_HEIGHT;
    pub const USER_MESSAGE_FRACTION: f32 = 0.70;
    /// User message bubble max width ratio on mobile phones.
    pub const MOBILE_USER_MESSAGE_FRACTION: f32 = 0.84;
    pub const TURN_GAP: f32 = 19.0;
    pub const MOBILE_TURN_GAP: f32 = 14.0;
    pub const REPLY_GAP: f32 = 11.0;
    pub const MOBILE_REPLY_GAP: f32 = 8.0;
    /// Sent transcript media: fixed square preview, wrapped by its message.
    pub const TRANSCRIPT_MEDIA_TILE: f32 = 64.0;
    pub const TRANSCRIPT_MEDIA_POPUP_WIDTH: f32 = 260.0;
    pub const TRANSCRIPT_MEDIA_POPUP_HEIGHT: f32 = 320.0;
    pub const MESSAGE_COPY_TOP: f32 = 8.0;
    pub const MESSAGE_BUBBLE_X: f32 = 20.0;
    pub const MESSAGE_BUBBLE_Y: f32 = 12.0;
    pub const MOBILE_USER_MESSAGE_INSET_X: f32 = 14.0;
    pub const MOBILE_USER_MESSAGE_INSET_Y: f32 = 10.0;
    pub const USER_MESSAGE_INSET_X: f32 = MESSAGE_BUBBLE_X;
    pub const USER_MESSAGE_INSET_Y: f32 = MESSAGE_BUBBLE_Y;
    pub const USER_MESSAGE_METADATA_HEIGHT: f32 = COMPACT_CONTROL_HEIGHT;
    pub const USER_MESSAGE_METADATA_GAP: f32 = 4.5;
    pub const USER_PREVIEW_LINES: usize = 8;
    pub const TOOL_ROW_INSET_X: f32 = 7.5;
    pub const TOOL_ROW_INSET_Y: f32 = 6.3;
    pub const TOOL_ROW_GAP: f32 = 8.25;
    pub const TOOL_GROUP_CHILD_INSET_START: f32 = 10.0;
    pub const TOOL_GROUP_CHILD_INSET_END: f32 = 6.0;
    pub const MOBILE_TOOL_GROUP_CHILD_INSET_START: f32 = 6.0;
    pub const MOBILE_TOOL_GROUP_CHILD_INSET_END: f32 = 4.0;
    pub const TOOL_ICON: f32 = 13.5;
    /// Reserves a stable trailing elapsed-time column (including minute values).
    pub const TOOL_DURATION_MIN: f32 = 54.0;
    pub const ACTIVITY_ICON: f32 = 15.0;
    pub const TOOL_ROW_MIN: f32 = 35.0;
    /// A single expanded tool detail grows to this ceiling, then scrolls.
    pub const TOOL_GROUP_MAX: f32 = 480.0;
}

pub mod motion {
    pub const MESSAGE_ENTER_MS: f32 = 320.0;
    pub const MESSAGE_EMERGE_MS: f32 = 250.0;
    pub const DISCLOSURE_COLLAPSE_MS: f32 = 220.0;
    pub const STREAM_FADE_MS: f32 = 280.0;
}

/// Preserve the inset code-box border in transcript messages.
pub fn style_code_box(
    style: nsh_core::element::StyleRefinement,
) -> nsh_core::element::StyleRefinement {
    style
        .modern_inset()
        .border(px(BORDER))
        .border_color(style::color(ColorRole::SoftBorder))
        .adaptive_rounded(CODE, MOBILE_CARD)
}

/// Quiet reply copy button that briefly morphs to a green checkmark on copy.
pub fn reply_copy_button(on_copy: impl Fn() -> bool + 'static) -> ButtonElement {
    style::copy_feedback_button(
        style::quiet_button()
            .justify_start()
            .h(px(typography::REPLY_ACTION.line_height))
            .gap(px(space::XS))
            .modern_type(typography::REPLY_ACTION)
            .text_color(style::color(ColorRole::ReplyAction))
            .hover(|s| {
                s.bg(AdaptiveColor::TRANSPARENT)
                    .text_color(style::color(ColorRole::ReplyActionHover))
            })
            .focus_visible(|s| {
                s.bg(style::focus_surface())
                    .text_color(style::color(ColorRole::Text))
            })
            .style_when(style::is_touch_layout, |s| {
                s.min_w(|| px(style::mobile_touch_target()))
                    .min_h(|| px(style::mobile_touch_target()))
                    .modern_type(MOBILE_META)
                    .gap(px(space::XS + 2.0))
            }),
        COMPACT_ICON,
        MOBILE_ICON_SM,
        None,
        on_copy,
    )
}
