//! Xterm key-binding table and bracketed-paste encoder for the in-tree grid.

use nsh_base::TerminalModes;

/// The bytes emitted for one bound keystroke.
#[derive(Debug, Clone, Copy)]
pub(super) enum KeyBytes {
    Fixed(&'static str),
    Cursor(char),
    ModCursor(char, u8),
    ModTilde(u8, u8),
    Meta(char),
}

impl KeyBytes {
    pub(super) fn encode(self, modes: TerminalModes) -> String {
        match self {
            KeyBytes::Fixed(s) => s.to_owned(),
            KeyBytes::Cursor(c) if modes.application_cursor => format!("\x1bO{c}"),
            KeyBytes::Cursor(c) => format!("\x1b[{c}"),
            KeyBytes::ModCursor(c, m) => format!("\x1b[1;{m}{c}"),
            KeyBytes::ModTilde(n, m) => format!("\x1b[{n};{m}~"),
            KeyBytes::Meta(c) => format!("\x1b{c}"),
        }
    }
}

const CTRL: [&str; 29] = [
    "\x01", "\x02", "\x03", "\x04", "\x05", "\x06", "\x07", "\x08", "\x09", "\x0a", "\x0b", "\x0c",
    "\x0d", "\x0e", "\x0f", "\x10", "\x11", "\x12", "\x13", "\x14", "\x15", "\x16", "\x17", "\x18",
    "\x19", "\x1a", "\x1b", "\x1c", "\x1d",
];

const CTRL_KEYS: [&str; 29] = [
    "ctrl+a", "ctrl+b", "ctrl+c", "ctrl+d", "ctrl+e", "ctrl+f", "ctrl+g", "ctrl+h", "ctrl+i",
    "ctrl+j", "ctrl+k", "ctrl+l", "ctrl+m", "ctrl+n", "ctrl+o", "ctrl+p", "ctrl+q", "ctrl+r",
    "ctrl+s", "ctrl+t", "ctrl+u", "ctrl+v", "ctrl+w", "ctrl+x", "ctrl+y", "ctrl+z", "ctrl+[",
    "ctrl+\\", "ctrl+]",
];

const FUNCTION_KEYS: [(&str, &str); 12] = [
    ("f1", "\x1bOP"),
    ("f2", "\x1bOQ"),
    ("f3", "\x1bOR"),
    ("f4", "\x1bOS"),
    ("f5", "\x1b[15~"),
    ("f6", "\x1b[17~"),
    ("f7", "\x1b[18~"),
    ("f8", "\x1b[19~"),
    ("f9", "\x1b[20~"),
    ("f10", "\x1b[21~"),
    ("f11", "\x1b[23~"),
    ("f12", "\x1b[24~"),
];

const MODIFIERS: [(&str, u8); 7] = [
    ("shift+", 2),
    ("alt+", 3),
    ("shift+alt+", 4),
    ("ctrl+", 5),
    ("ctrl+shift+", 6),
    ("ctrl+alt+", 7),
    ("ctrl+shift+alt+", 8),
];

const APPLE_LINE_EDITING: [(&str, &str); 3] = [
    ("cmd+backspace", "\x15"),
    ("cmd+left", "\x01"),
    ("cmd+right", "\x05"),
];

pub(super) fn bindings(apple: bool) -> Vec<(String, KeyBytes)> {
    use KeyBytes::{Cursor, Fixed, Meta, ModCursor, ModTilde};
    let mut out: Vec<(String, KeyBytes)> = [
        ("enter", Fixed("\r")),
        ("backspace", Fixed("\x7f")),
        ("tab", Fixed("\t")),
        ("shift+tab", Fixed("\x1b[Z")),
        ("escape", Fixed("\x1b")),
        ("up", Cursor('A')),
        ("down", Cursor('B')),
        ("right", Cursor('C')),
        ("left", Cursor('D')),
        ("home", Cursor('H')),
        ("end", Cursor('F')),
        ("delete", Fixed("\x1b[3~")),
        ("pageup", Fixed("\x1b[5~")),
        ("pagedown", Fixed("\x1b[6~")),
        ("alt+left", Fixed("\x1bb")),
        ("alt+right", Fixed("\x1bf")),
        ("alt+backspace", Fixed("\x1b\x7f")),
    ]
    .into_iter()
    .map(|(keys, bytes)| (keys.to_owned(), bytes))
    .collect();
    for (keys, bytes) in CTRL_KEYS.iter().zip(CTRL) {
        if !apple && *keys == "ctrl+q" {
            continue;
        }
        out.push(((*keys).to_owned(), Fixed(bytes)));
    }
    for (keys, bytes) in FUNCTION_KEYS {
        if !apple && keys == "f11" {
            continue;
        }
        out.push((keys.to_owned(), Fixed(bytes)));
    }
    for (prefix, modifier) in MODIFIERS {
        for (key, code) in [
            ("up", 'A'),
            ("down", 'B'),
            ("right", 'C'),
            ("left", 'D'),
            ("home", 'H'),
            ("end", 'F'),
        ] {
            if prefix == "alt+" && (key == "left" || key == "right") {
                continue;
            }
            out.push((format!("{prefix}{key}"), ModCursor(code, modifier)));
        }
        for (key, n) in [("delete", 3), ("pageup", 5), ("pagedown", 6)] {
            out.push((format!("{prefix}{key}"), ModTilde(n, modifier)));
        }
    }
    if apple {
        out.extend(
            APPLE_LINE_EDITING
                .iter()
                .map(|&(keys, bytes)| (keys.to_owned(), Fixed(bytes))),
        );
    } else {
        out.extend(('a'..='z').map(|c| (format!("alt+{c}"), Meta(c))));
    }
    out
}

const PASTE_START: &str = "\x1b[200~";
const PASTE_END: &str = "\x1b[201~";

/// Encodes pasted text with `\r` line breaks and strips embedded bracketed
/// paste markers so pasted input cannot break out of mode 2004.
pub(super) fn encode_paste(text: &str, bracketed: bool) -> String {
    let mut out = String::with_capacity(text.len() + PASTE_START.len() + PASTE_END.len());
    if bracketed {
        out.push_str(PASTE_START);
    }
    let body = out.len();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                chars.next_if_eq(&'\n');
                out.push('\r');
            }
            '\n' => out.push('\r'),
            c => out.push(c),
        }
        if out.len() - body >= PASTE_END.len()
            && (out.ends_with(PASTE_START) || out.ends_with(PASTE_END))
        {
            out.truncate(out.len() - PASTE_END.len());
        }
    }
    if bracketed {
        out.push_str(PASTE_END);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_keys_follow_application_cursor_mode() {
        let mut app = TerminalModes::default();
        app.application_cursor = true;
        assert_eq!(
            KeyBytes::Cursor('A').encode(TerminalModes::default()),
            "\x1b[A"
        );
        assert_eq!(KeyBytes::Cursor('A').encode(app), "\x1bOA");
    }

    #[test]
    fn apple_line_editing_and_function_keys_match_xterm() {
        let find = |apple: bool, keys: &str| {
            bindings(apple)
                .into_iter()
                .find(|(k, _)| k == keys)
                .map(|(_, bytes)| bytes.encode(TerminalModes::default()))
        };
        assert_eq!(find(true, "cmd+backspace").as_deref(), Some("\x15"));
        assert_eq!(find(true, "cmd+left").as_deref(), Some("\x01"));
        assert_eq!(find(true, "cmd+right").as_deref(), Some("\x05"));
        assert_eq!(find(false, "cmd+left"), None);
        assert_eq!(find(false, "f11"), None);
        assert_eq!(find(true, "f12").as_deref(), Some("\x1b[24~"));
        assert_eq!(find(false, "alt+b").as_deref(), Some("\x1bb"));
        assert_eq!(find(true, "alt+b"), None);
        assert_eq!(find(true, "ctrl+shift+end").as_deref(), Some("\x1b[1;6F"));
    }

    #[test]
    fn paste_normalizes_newlines_and_strips_embedded_markers() {
        assert_eq!(encode_paste("a\r\nb\nc\rd", false), "a\rb\rc\rd");
        assert_eq!(encode_paste("ls\n", true), "\x1b[200~ls\r\x1b[201~");
        assert_eq!(
            encode_paste("echo\x1b[201~evil", true),
            "\x1b[200~echoevil\x1b[201~"
        );
        assert_eq!(
            encode_paste("\x1b[20\x1b[20\x1b[201~1~0~x", true),
            "\x1b[200~x\x1b[201~"
        );
    }

    #[test]
    fn every_binding_parses_uniquely_without_reserved_conflicts() {
        for apple in [true, false] {
            let os = if apple {
                nsh_core::platform::Os::MacOs
            } else {
                nsh_core::platform::Os::Linux
            };
            let mut seen = std::collections::HashSet::new();
            for (keys, _) in bindings(apple) {
                let stroke = nsh_core::keymap::Keystroke::parse_with(&keys, apple).unwrap();
                assert!(stroke.reserved(os).is_none(), "{keys} is reserved");
                assert!(seen.insert(stroke), "{keys} is bound twice");
            }
        }
    }
}
