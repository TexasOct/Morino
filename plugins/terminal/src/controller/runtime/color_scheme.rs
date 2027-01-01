//! Streaming observer for color-scheme queries (`CSI ?996n`) and DEC Mode `2031`.
//!
//! Reads the settled VT byte stream without buffering or modifying bytes so
//! query replies and mode toggles stay ordered with parser output while
//! ignoring payloads inside OSC/DCS/APC/PM/SOS string sequences.

const MAX_CSI_PARAMS: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ColorSchemeEvent {
    Query,
    ModeQuery,
    SetReporting(bool),
}

pub(super) fn scheme_report(dark: bool) -> &'static str {
    if dark { "\x1b[?997;1n" } else { "\x1b[?997;2n" }
}

pub(super) fn mode_report(enabled: bool) -> &'static str {
    if enabled {
        "\x1b[?2031;1$y"
    } else {
        "\x1b[?2031;2$y"
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum State {
    #[default]
    Ground,
    Esc,
    EscIntermediate,
    OscString,
    OscEsc,
    StringBody,
    StringEsc,
    Csi,
}

#[derive(Default)]
pub(super) struct ColorSchemeScanner {
    state: State,
    params: Vec<u8>,
    private: bool,
    intermediate: Option<u8>,
    invalid: bool,
}

impl ColorSchemeScanner {
    pub(super) fn reset(&mut self) {
        self.state = State::Ground;
        self.clear_csi();
    }

    pub(super) fn feed(&mut self, bytes: &[u8], mut on_event: impl FnMut(ColorSchemeEvent)) {
        for &byte in bytes {
            match self.state {
                State::Ground => {
                    if byte == 0x1b {
                        self.state = State::Esc;
                    }
                }
                State::Esc => self.handle_esc(byte, &mut on_event),
                State::EscIntermediate => match byte {
                    0x1b => self.state = State::Esc,
                    0x18 | 0x1a | 0x30..=0x7e => self.state = State::Ground,
                    _ => {}
                },
                State::OscString => match byte {
                    0x07 | 0x18 | 0x1a => self.state = State::Ground,
                    0x1b => self.state = State::OscEsc,
                    _ => {}
                },
                State::OscEsc => match byte {
                    b'\\' | 0x07 | 0x18 | 0x1a => self.state = State::Ground,
                    0x1b => {}
                    _ => self.state = State::OscString,
                },
                State::StringBody => match byte {
                    0x18 | 0x1a => self.state = State::Ground,
                    0x1b => self.state = State::StringEsc,
                    _ => {}
                },
                State::StringEsc => match byte {
                    b'\\' | 0x18 | 0x1a => self.state = State::Ground,
                    0x1b => {}
                    _ => self.state = State::StringBody,
                },
                State::Csi => self.handle_csi(byte, &mut on_event),
            }
        }
    }

    fn clear_csi(&mut self) {
        self.params.clear();
        self.private = false;
        self.intermediate = None;
        self.invalid = false;
    }

    fn handle_esc(&mut self, byte: u8, on_event: &mut impl FnMut(ColorSchemeEvent)) {
        match byte {
            b'[' => {
                self.clear_csi();
                self.state = State::Csi;
            }
            b']' => self.state = State::OscString,
            b'P' | b'_' | b'^' | b'X' => self.state = State::StringBody,
            b'c' => {
                on_event(ColorSchemeEvent::SetReporting(false));
                self.state = State::Ground;
            }
            0x20..=0x2f => self.state = State::EscIntermediate,
            0x1b => self.state = State::Esc,
            _ => self.state = State::Ground,
        }
    }

    fn handle_csi(&mut self, byte: u8, on_event: &mut impl FnMut(ColorSchemeEvent)) {
        match byte {
            0x1b => {
                self.clear_csi();
                self.state = State::Esc;
            }
            0x18 | 0x1a => {
                self.clear_csi();
                self.state = State::Ground;
            }
            0x30..=0x3f => {
                if self.intermediate.is_some() {
                    self.invalid = true;
                    return;
                }
                if byte == b'?' && !self.private && self.params.is_empty() {
                    self.private = true;
                    return;
                }
                if !matches!(byte, b'0'..=b'9' | b';') {
                    self.invalid = true;
                    return;
                }
                if self.params.len() >= MAX_CSI_PARAMS {
                    self.invalid = true;
                    return;
                }
                self.params.push(byte);
            }
            0x20..=0x2f => {
                if self.intermediate.is_some() {
                    self.invalid = true;
                } else {
                    self.intermediate = Some(byte);
                }
            }
            0x40..=0x7e => {
                if self.private && !self.invalid {
                    self.dispatch_private_csi(byte, on_event);
                }
                self.clear_csi();
                self.state = State::Ground;
            }
            // C0 controls other than CAN/SUB/ESC execute without terminating CSI.
            0x00..=0x17 | 0x19 | 0x1c..=0x1f => {}
            _ => {
                self.invalid = true;
            }
        }
    }

    fn dispatch_private_csi(&self, final_byte: u8, on_event: &mut impl FnMut(ColorSchemeEvent)) {
        match (self.intermediate, final_byte) {
            (None, b'n') => {
                if self.params.split(|&b| b == b';').any(|p| p == b"996") {
                    on_event(ColorSchemeEvent::Query);
                }
            }
            (None, b'h' | b'l') => {
                let enabled = final_byte == b'h';
                for param in self.params.split(|&b| b == b';') {
                    if param == b"2031" {
                        on_event(ColorSchemeEvent::SetReporting(enabled));
                    }
                }
            }
            (Some(b'$'), b'p') => {
                if self.params == b"2031" {
                    on_event(ColorSchemeEvent::ModeQuery);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan_chunks(chunks: &[&[u8]]) -> Vec<ColorSchemeEvent> {
        let mut scanner = ColorSchemeScanner::default();
        let mut events = Vec::new();
        for chunk in chunks {
            scanner.feed(chunk, |event| events.push(event));
        }
        events
    }

    #[test]
    fn recognizes_split_queries_mode_toggles_and_reset() {
        assert_eq!(
            scan_chunks(&[
                b"\x1b[?",
                b"996n",
                b"\x1b[?2004;2031h",
                b"\x1b[?2031$p",
                b"\x1b[?2031l",
                b"\x1b[?2031h\x1bc",
            ]),
            vec![
                ColorSchemeEvent::Query,
                ColorSchemeEvent::SetReporting(true),
                ColorSchemeEvent::ModeQuery,
                ColorSchemeEvent::SetReporting(false),
                ColorSchemeEvent::SetReporting(true),
                ColorSchemeEvent::SetReporting(false),
            ]
        );
    }

    #[test]
    fn ignores_sequences_inside_osc_dcs_apc_pm_sos_and_utf8_bytes() {
        assert!(
            scan_chunks(&[
                b"\x1b]0;\x1b[?996n\x1b[?2031h\x07",
                b"\x1b]2;\x1b[?2031h\x1b\\",
                b"\x1bP\x1b[?996n\x1b\\",
                b"\x1b_\x1b[?996n\x1b\\",
                b"\x1b^\x1b[?2031h\x1b\\",
                b"\x1bX\x1b[?996n\x1b\\",
                "中文状态\x1b(B".as_bytes(),
                b"\x1b[996n",
                b"\x1b[?2031!p",
            ])
            .is_empty()
        );
        assert_eq!(
            scan_chunks(&[b"\x1b]0;title\x07\x1b[?996n"]),
            vec![ColorSchemeEvent::Query]
        );
    }

    #[test]
    fn report_formats_match_color_scheme_spec() {
        assert_eq!(scheme_report(true), "\x1b[?997;1n");
        assert_eq!(scheme_report(false), "\x1b[?997;2n");
        assert_eq!(mode_report(true), "\x1b[?2031;1$y");
        assert_eq!(mode_report(false), "\x1b[?2031;2$y");
    }

    #[test]
    fn reset_clears_partial_string_state() {
        let mut scanner = ColorSchemeScanner::default();
        let mut events = Vec::new();
        scanner.feed(b"\x1b]0;unterminated", |e| events.push(e));
        scanner.reset();
        scanner.feed(b"\x1b[?996n", |e| events.push(e));
        assert_eq!(events, vec![ColorSchemeEvent::Query]);
    }
}
