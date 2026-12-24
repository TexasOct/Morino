use super::*;

#[test]
fn paste_encoding_matches_newline_rules_without_intermediate_text_buffers() {
    for text in ["", "\r\r\n\n\r", "中文🙂\r\nline\n終\r"] {
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        assert_eq!(
            encode_paste(TermMode::empty(), text),
            normalized.replace('\n', "\r").into_bytes()
        );
        assert_eq!(
            encode_paste(TermMode::BRACKETED_PASTE, text),
            format!("\x1b[200~{normalized}\x1b[201~").into_bytes()
        );
    }
    let text = "输入🙂\r\n".repeat(64 << 10);
    for mode in [TermMode::empty(), TermMode::BRACKETED_PASTE] {
        let encoded = encode_paste(mode, &text);
        assert!(
            encoded.capacity() <= text.len() + 12,
            "one bounded transport buffer"
        );
        assert!(std::str::from_utf8(&encoded).is_ok());
    }
}

#[test]
fn paste_encoding_drops_embedded_paste_markers() {
    assert_eq!(encode_paste(TermMode::empty(), "a\x1b[201~b"), b"ab");
    assert_eq!(
        encode_paste(TermMode::BRACKETED_PASTE, "a\x1b[200~b\x1b[201~c"),
        b"\x1b[200~abc\x1b[201~"
    );
    // Removing one marker can join earlier and later bytes into another.
    assert_eq!(
        encode_paste(TermMode::BRACKETED_PASTE, "\x1b[20\x1b[201~1~x"),
        b"\x1b[200~x\x1b[201~"
    );
}

#[test]
fn terminal_control_keys_are_not_application_actions() {
    let control = Modifiers::new(false, false, true, false);
    let shift = Modifiers::new(true, false, false, false);
    let none = Modifiers::default();
    for (key, modifiers, expected) in [
        (Key::Text("c"), control, b"\x03".as_slice()),
        (Key::Text("d"), control, b"\x04"),
        (Key::Text("z"), control, b"\x1a"),
        (Key::Enter, none, b"\r"),
        (Key::Backspace, none, b"\x7f"),
        (Key::Tab, shift, b"\x1b[Z"),
        (Key::Left, control, b"\x1b[1;5D"),
        (Key::Function(1), control, b"\x1b[1;5P"),
        (Key::Function(12), shift, b"\x1b[24;2~"),
        (
            Key::Text("c"),
            Modifiers::new(false, true, true, false),
            b"\x1b\x03",
        ),
    ] {
        assert_eq!(
            encode_key(TermMode::empty(), key, modifiers, None).as_deref(),
            Some(expected)
        );
    }
    assert_eq!(
        encode_key(TermMode::APP_CURSOR, Key::Up, none, None),
        Some(b"\x1bOA".to_vec())
    );
    assert_eq!(
        encode_key(TermMode::empty(), Key::Text("a"), none, None),
        None
    );
    assert_eq!(
        encode_key(
            TermMode::empty(),
            Key::Enter,
            Modifiers::new(false, false, false, true),
            None
        ),
        None
    );
    assert_eq!(
        encode_key(
            TermMode::empty(),
            Key::Text("a"),
            Modifiers::new(false, true, false, false),
            Some("å")
        ),
        Some("\x1bå".as_bytes().to_vec())
    );
    assert_eq!(encode_paste(TermMode::empty(), "a\r\nb\rc\n"), b"a\rb\rc\r");
    assert_eq!(
        encode_paste(TermMode::BRACKETED_PASTE, "a\r\nb\rc\n"),
        b"\x1b[200~a\nb\nc\n\x1b[201~"
    );
}

#[test]
fn kitty_disambiguate_reports_modified_printable_keys_but_keeps_plain_control() {
    let disambiguate = TermMode::DISAMBIGUATE_ESC_CODES;
    // Alt+A: the escape prefix is replaced by the protocol's own encoding.
    assert_eq!(
        encode_key(
            disambiguate,
            Key::Text("a"),
            Modifiers::new(false, true, false, false),
            Some("a"),
        ),
        Some(b"\x1b[97;3u".to_vec())
    );
    // Ctrl+Shift+A keeps the character's case and the full modifier mask.
    assert_eq!(
        encode_key(
            disambiguate,
            Key::Text("A"),
            Modifiers::new(true, false, true, false),
            Some("A"),
        ),
        Some(b"\x1b[65;6u".to_vec())
    );
    // Plain Control stays legacy so Ctrl+C still interrupts.
    assert_eq!(
        encode_key(
            disambiguate,
            Key::Text("c"),
            Modifiers::new(false, false, true, false),
            Some("c"),
        ),
        Some(vec![0x03])
    );
    // A program that did not enable the mode gets the legacy bytes.
    assert_eq!(
        encode_key(
            TermMode::empty(),
            Key::Text("a"),
            Modifiers::new(false, true, false, false),
            Some("a"),
        ),
        Some(b"\x1ba".to_vec())
    );
}

#[test]
fn kitty_disambiguate_reports_modified_enter_and_escape_only_when_requested() {
    let disambiguate = TermMode::DISAMBIGUATE_ESC_CODES;
    let shift = Modifiers::new(true, false, false, false);
    // An agent CLI that wants Shift+Enter as a newline enables the mode first.
    assert_eq!(
        encode_key(disambiguate, Key::Enter, shift, None),
        Some(b"\x1b[13;2u".to_vec())
    );
    assert_eq!(
        encode_key(
            disambiguate,
            Key::Escape,
            Modifiers::new(false, false, true, false),
            None
        ),
        Some(b"\x1b[27;5u".to_vec())
    );
    // Without the mode nothing changes: Shift+Enter is still Return.
    assert_eq!(
        encode_key(TermMode::empty(), Key::Enter, shift, None),
        Some(b"\r".to_vec())
    );
    // Unmodified keys keep their legacy bytes even in disambiguate mode.
    assert_eq!(
        encode_key(disambiguate, Key::Enter, Modifiers::default(), None),
        Some(b"\r".to_vec())
    );
    // Other keys keep their xterm encoding in the same mode.
    assert_eq!(
        encode_key(disambiguate, Key::Tab, shift, None),
        Some(b"\x1b[Z".to_vec())
    );
}
