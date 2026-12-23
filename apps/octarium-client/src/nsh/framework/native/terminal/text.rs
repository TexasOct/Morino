//! Text input decoding for the native grid.
//!
//! Key names and IME composition ranges are AppKit facts: nothing here owns a
//! view, an engine fact or a terminal protocol decision.

use objc2::runtime::AnyObject;
use objc2_foundation::{NSAttributedString, NSRange, NSString};
use octarium_ui_terminal::view::protocol::MAX_TEXT;

/// AppKit selection offsets are UTF-16 positions, not an input-size limit.
/// An unspecified or out-of-date selection falls back inside the marked text.
pub(super) fn composition_selection(text: &str, selected: NSRange) -> Option<NSRange> {
    if text.len() > MAX_TEXT {
        return None;
    }
    let length = text.encode_utf16().count();
    let location = selected.location.min(length);
    Some(NSRange::new(
        location,
        selected.length.min(length - location),
    ))
}

pub(super) fn named_key(code: u16) -> Option<&'static str> {
    Some(match code {
        123 => "ArrowLeft",
        124 => "ArrowRight",
        125 => "ArrowDown",
        126 => "ArrowUp",
        36 | 76 => "Enter",
        48 => "Tab",
        51 => "Backspace",
        53 => "Escape",
        117 => "Delete",
        115 => "Home",
        119 => "End",
        116 => "PageUp",
        121 => "PageDown",
        122 => "F1",
        120 => "F2",
        99 => "F3",
        118 => "F4",
        96 => "F5",
        97 => "F6",
        98 => "F7",
        100 => "F8",
        101 => "F9",
        109 => "F10",
        103 => "F11",
        111 => "F12",
        _ => return None,
    })
}

pub(super) fn native_string(value: &AnyObject) -> Option<String> {
    if let Some(text) = value.downcast_ref::<NSString>() {
        Some(text.to_string())
    } else {
        value
            .downcast_ref::<NSAttributedString>()
            .map(|text| text.string().to_string())
    }
}
