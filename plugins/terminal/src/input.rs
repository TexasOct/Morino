//! Terminal wire input independent of toolkit events and runtime execution.
//!
//! Adapters own key routing, text/IME delivery, hit testing, mouse capture, wheel
//! accumulation and transport effects. These functions only produce original
//! terminal bytes using the emulator's requested modes.
use alacritty_terminal::term::TermMode;

/// Logical terminal key. `Text` holds the unmodified key name, not committed IME
/// text; `key_char` in [`encode_key`] is the optional layout-produced character.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key<'a> {
    Up,
    Down,
    Right,
    Left,
    Home,
    End,
    Enter,
    Backspace,
    Escape,
    Tab,
    Delete,
    Insert,
    PageUp,
    PageDown,
    Function(u8),
    Text(&'a str),
}

/// Platform command modifiers remain distinct from terminal Control and Alt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    shift: bool,
    alt: bool,
    control: bool,
    platform: bool,
}

impl Modifiers {
    pub const fn new(shift: bool, alt: bool, control: bool, platform: bool) -> Self {
        Self {
            shift,
            alt,
            control,
            platform,
        }
    }

    pub const fn shift(self) -> bool {
        self.shift
    }
    pub const fn alt(self) -> bool {
        self.alt
    }
    pub const fn control(self) -> bool {
        self.control
    }
    pub const fn platform(self) -> bool {
        self.platform
    }
}

/// Encode a key owned by the terminal, or return `None` for application commands
/// and ordinary text. Cursor, editing and function keys retain xterm modifier
/// parameters; Alt prefixes single-byte terminal keys with Escape.
pub fn encode_key(
    mode: TermMode,
    key: Key<'_>,
    modifiers: Modifiers,
    key_char: Option<&str>,
) -> Option<Vec<u8>> {
    if modifiers.platform {
        return None;
    }
    let modifier = 1
        + u8::from(modifiers.shift)
        + 2 * u8::from(modifiers.alt)
        + 4 * u8::from(modifiers.control);
    // Kitty's disambiguate mode reports modified Enter and Escape as CSI u, which
    // is how a program distinguishes Shift+Enter (a newline request) from Return.
    // Unmodified keys keep their legacy bytes for compatibility.
    if modifier > 1 && mode.contains(TermMode::DISAMBIGUATE_ESC_CODES) {
        let code = match key {
            Key::Enter => Some(13),
            Key::Escape => Some(27),
            _ => None,
        };
        if let Some(code) = code {
            return Some(format!("\x1b[{code};{modifier}u").into_bytes());
        }
    }
    // Kitty's disambiguate mode also reports modified printable keys as CSI u,
    // so a program can tell Ctrl+Shift+A from a plain Control byte. Plain
    // Control stays legacy: Ctrl+C must still interrupt.
    if modifier > 1
        && mode.contains(TermMode::DISAMBIGUATE_ESC_CODES)
        && (modifiers.alt || modifiers.shift)
        && let Key::Text(text) = key
        && let Some(character) = text.chars().next()
        && text.chars().count() == 1
    {
        return Some(format!("\x1b[{};{modifier}u", character as u32).into_bytes());
    }
    let arrow = match key {
        Key::Up => Some('A'),
        Key::Down => Some('B'),
        Key::Right => Some('C'),
        Key::Left => Some('D'),
        Key::Home => Some('H'),
        Key::End => Some('F'),
        _ => None,
    };
    if let Some(arrow) = arrow {
        return Some(
            if modifier > 1 {
                format!("\x1b[1;{modifier}{arrow}")
            } else if mode.contains(TermMode::APP_CURSOR) {
                format!("\x1bO{arrow}")
            } else {
                format!("\x1b[{arrow}")
            }
            .into_bytes(),
        );
    }
    let tilde = match key {
        Key::Insert => Some(2),
        Key::Delete => Some(3),
        Key::PageUp => Some(5),
        Key::PageDown => Some(6),
        Key::Function(5) => Some(15),
        Key::Function(6) => Some(17),
        Key::Function(7) => Some(18),
        Key::Function(8) => Some(19),
        Key::Function(9) => Some(20),
        Key::Function(10) => Some(21),
        Key::Function(11) => Some(23),
        Key::Function(12) => Some(24),
        _ => None,
    };
    if let Some(code) = tilde {
        return Some(
            if modifier > 1 {
                format!("\x1b[{code};{modifier}~")
            } else {
                format!("\x1b[{code}~")
            }
            .into_bytes(),
        );
    }
    if let Key::Function(function @ 1..=4) = key {
        let suffix = char::from(b'P' + function - 1);
        return Some(
            if modifier > 1 {
                format!("\x1b[1;{modifier}{suffix}")
            } else {
                format!("\x1bO{suffix}")
            }
            .into_bytes(),
        );
    }
    let special = match key {
        Key::Enter => Some("\r"),
        Key::Backspace => Some("\x7f"),
        Key::Escape => Some("\x1b"),
        Key::Tab if modifiers.shift => Some("\x1b[Z"),
        Key::Tab => Some("\t"),
        _ => None,
    };
    if let Some(special) = special {
        return Some(if modifiers.alt && !special.starts_with('\x1b') {
            format!("\x1b{special}").into_bytes()
        } else {
            special.as_bytes().to_vec()
        });
    }
    if modifiers.control {
        let Key::Text(text) = key else {
            return None;
        };
        let byte = match text {
            "space" | "@" | "2" => 0,
            "[" | "3" => 27,
            "\\" | "4" => 28,
            "]" | "5" => 29,
            "^" | "6" => 30,
            "_" | "7" => 31,
            "?" | "8" => 127,
            key if key.len() == 1 && key.as_bytes()[0].is_ascii_alphabetic() => {
                key.as_bytes()[0].to_ascii_uppercase() & 0x1f
            }
            _ => return None,
        };
        return Some(if modifiers.alt {
            vec![27, byte]
        } else {
            vec![byte]
        });
    }
    if modifiers.alt {
        let character = key_char.or(match key {
            Key::Text(text) => Some(text),
            _ => None,
        })?;
        if character.chars().count() == 1 {
            return Some(format!("\x1b{character}").into_bytes());
        }
    }
    // Ordinary Unicode text belongs to the native text/IME adapter.
    None
}

/// Normalize clipboard newlines, drop pasted bracketed-paste markers, and apply
/// the terminal's bracketed-paste mode.
///
/// The markers the text holds are dropped: a pasted `ESC [ 201~` must not end
/// the paste early and run what follows as typed commands. They are dropped
/// outside bracketed mode too, where the mode the emulator has read can trail
/// the program's.
pub fn encode_paste(mode: TermMode, text: &str) -> Vec<u8> {
    const PASTE_START: &[u8] = b"\x1b[200~";
    const PASTE_END: &[u8] = b"\x1b[201~";
    let bracketed = mode.contains(TermMode::BRACKETED_PASTE);
    let mut output = Vec::with_capacity(text.len() + if bracketed { 12 } else { 0 });
    if bracketed {
        output.extend_from_slice(PASTE_START);
    }
    let body = output.len();
    // CR/LF are single-byte UTF-8 code points. Normalize directly into the
    // transport buffer instead of allocating whole-text replacement strings.
    let mut bytes = text.bytes().peekable();
    while let Some(byte) = bytes.next() {
        if byte == b'\r' && bytes.peek() == Some(&b'\n') {
            bytes.next();
        }
        output.push(if matches!(byte, b'\r' | b'\n') {
            if bracketed { b'\n' } else { b'\r' }
        } else {
            byte
        });
        // Both markers are the same length. Check after every byte so a marker
        // formed by removing another does not survive.
        if output.len() - body >= PASTE_END.len()
            && (output.ends_with(PASTE_START) || output.ends_with(PASTE_END))
        {
            output.truncate(output.len() - PASTE_END.len());
        }
    }
    if bracketed {
        output.extend_from_slice(PASTE_END);
    }
    output
}

mod mouse;
pub use mouse::{Button, Cell, MouseReport, WheelDirection, encode_mouse, encode_mouse_wheel};

#[cfg(test)]
mod tests;
