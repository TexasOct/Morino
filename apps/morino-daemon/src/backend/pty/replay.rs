//! Bounded VT protocol checkpoint at the *evicted* edge of the byte window.
//! This is not a screen emulator: drawing and scrollback still belong to clients.
use std::collections::BTreeMap;

use vte::{Params, Parser, Perform};

const PENDING_BYTES: usize = 512;
// Only persistent input/screen modes, never transient synchronized-output mode.
const MODES: &[u16] = &[
    1, 6, 7, 12, 25, 1000, 1002, 1003, 1004, 1005, 1006, 1007, 1042, 1049, 2004, 2031,
];

#[derive(Default)]
pub(super) struct Replay {
    parser: Parser,
    state: Protocol,
}
#[derive(Default)]
struct Protocol {
    modes: BTreeMap<u16, bool>,
    title: Option<String>,
    pending: Vec<u8>,
    osc: bool,
    dcs: bool,
}

pub(super) fn sanitize_title(raw: &str) -> String {
    morino_domain::workspace::sanitize_osc_title(raw)
}
impl Replay {
    pub(super) fn evict(&mut self, bytes: &[u8]) {
        // Preserve an incomplete sequence crossing the cut. vte's std OSC
        // buffer is unbounded, so once its prefix is full, skip payload only;
        // still feed every terminator/cancellation and keep the parser state.
        for &byte in bytes {
            if self.state.pending.len() == PENDING_BYTES
                && self.state.osc
                && !matches!(byte, 0x07 | 0x18 | 0x1a | 0x1b)
            {
                continue;
            }
            if byte == 0x1b {
                // ESC terminates OSC/DCS and starts a new escape sequence.
                // Callbacks may clear pending, so save ESC after advancing.
                self.parser.advance(&mut self.state, &[byte]);
                self.state.osc = false;
                self.state.dcs = false;
                self.state.pending.clear();
                self.state.pending.push(byte);
                continue;
            }
            if byte == b']' && self.state.pending == b"\x1b" {
                self.state.osc = true;
            }
            // Executed C0 and ignored DEL cannot consume the bounded header:
            // arbitrary runs of them leave Escape/CSI/DCS parsing unchanged.
            let significant = self.state.osc || !(byte < 0x20 || byte == 0x7f);
            if significant {
                let numeric_header = !self.state.dcs
                    && (self.state.pending.starts_with(b"\x1b[")
                        || self.state.pending.starts_with(b"\x1bP"));
                if numeric_header && byte.is_ascii_digit() {
                    // VTE saturates parameters at u16. Normalize each numeric
                    // run so leading zeroes/long numbers cannot hide its tail.
                    let start = self
                        .state
                        .pending
                        .iter()
                        .rposition(|b| !b.is_ascii_digit())
                        .map_or(0, |index| index + 1);
                    let number = self.state.pending[start..]
                        .iter()
                        .chain(std::iter::once(&byte))
                        .fold(0u16, |n, digit| {
                            n.saturating_mul(10).saturating_add((digit - b'0') as u16)
                        });
                    if self.state.pending.len() < PENDING_BYTES {
                        self.state.pending.truncate(start);
                        self.state
                            .pending
                            .extend_from_slice(number.to_string().as_bytes());
                    }
                } else if (self.state.pending.is_empty() && (0xc2..=0xf4).contains(&byte))
                    || (!self.state.pending.is_empty() && self.state.pending.len() < PENDING_BYTES)
                {
                    self.state.pending.push(byte);
                }
            }
            self.parser.advance(&mut self.state, &[byte]);
        }
    }
    pub(super) fn seed_prelude(&mut self, prelude: &[u8]) {
        if !prelude.is_empty() {
            self.evict(prelude);
        }
    }
    pub(super) fn prelude(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        for (&mode, &enabled) in &self.state.modes {
            bytes.extend_from_slice(
                format!("\x1b[?{mode}{}", if enabled { 'h' } else { 'l' }).as_bytes(),
            );
        }
        if let Some(title) = &self.state.title {
            bytes.extend_from_slice(b"\x1b]2;");
            bytes.extend_from_slice(title.as_bytes());
            bytes.extend_from_slice(b"\x1b\\");
        }
        // A bounded OSC/DCS prefix keeps the resumed parser inside the string
        // until its actual terminator, without retaining the evicted payload.
        bytes.extend_from_slice(&self.state.pending);
        debug_assert!(bytes.len() <= morino_wire::pty::PTY_REPLAY_PRELUDE_BYTES);
        bytes
    }
}
impl Perform for Protocol {
    fn print(&mut self, _: char) {
        self.pending.clear();
    }
    fn execute(&mut self, byte: u8) {
        if matches!(byte, 0x18 | 0x1a) {
            self.osc = false;
            self.dcs = false;
            self.pending.clear();
        }
    }
    fn osc_dispatch(&mut self, params: &[&[u8]], _: bool) {
        self.osc = false;
        self.pending.clear();
        if params.len() >= 2 && matches!(params[0], b"0" | b"2") {
            let raw = params[1..]
                .iter()
                .map(|part| match std::str::from_utf8(part) {
                    Ok(valid) => valid,
                    Err(err) => {
                        // A byte-bounded evicted OSC may cut a trailing multibyte scalar.
                        std::str::from_utf8(&part[..err.valid_up_to()]).unwrap_or_default()
                    }
                })
                .collect::<Vec<_>>()
                .join(";");
            let sanitized = sanitize_title(&raw);
            self.title = (!sanitized.is_empty()).then_some(sanitized);
        }
    }
    fn hook(&mut self, _: &Params, _: &[u8], _: bool, _: char) {
        self.dcs = true;
    }
    fn unhook(&mut self) {
        self.dcs = false;
        self.pending.clear();
    }
    fn esc_dispatch(&mut self, intermediates: &[u8], _: bool, byte: u8) {
        if intermediates.is_empty() && byte == b'c' {
            self.modes.clear();
            self.title = None;
        }
        self.pending.clear();
    }
    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], ignore: bool, action: char) {
        self.pending.clear();
        if ignore || intermediates != b"?" || !matches!(action, 'h' | 'l') {
            return;
        }
        let enabled = action == 'h';
        for param in params {
            let Some(mode) = param.first() else { continue };
            if !MODES.contains(mode) {
                continue;
            }
            // Match VT mouse tracking/encoding exclusivity. Replaying sorted
            // enables without clearing the old choice would change routing.
            if enabled {
                let exclusive: &[u16] = match mode {
                    1000 | 1002 | 1003 => &[1000, 1002, 1003],
                    1005 | 1006 => &[1005, 1006],
                    _ => &[],
                };
                for &other in exclusive {
                    self.modes.insert(other, false);
                }
            }
            self.modes.insert(*mode, enabled);
        }
    }
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::{
        Term,
        event::VoidListener,
        term::{Config, TermMode, test::TermSize},
        vte::ansi::Processor,
    };

    use super::*;

    fn modes(chunks: &[&[u8]]) -> TermMode {
        let mut term = Term::new(Config::default(), &TermSize::new(80, 24), VoidListener);
        let mut parser: Processor = Processor::new();
        for bytes in chunks {
            parser.advance(&mut term, bytes);
        }
        *term.mode()
    }

    #[test]
    fn checkpoint_is_at_the_evicted_edge_not_the_live_head() {
        let mut replay = Replay::default();
        replay.evict(b"\x1b[?1002h\x1b[?1006h\x1b[?2004h");
        let prelude = replay.prelude();
        assert!(modes(&[&prelude]).contains(TermMode::MOUSE_DRAG | TermMode::SGR_MOUSE));
        // The retained tail can unset modes: it must win over the checkpoint.
        let tail = b"\x1b[?1002l\x1b[?1006l\x1b[?2004l";
        assert!(
            !modes(&[&prelude, tail])
                .intersects(TermMode::MOUSE_MODE | TermMode::SGR_MOUSE | TermMode::BRACKETED_PASTE)
        );
    }

    #[test]
    fn arbitrary_cuts_preserve_split_modes_and_exclusive_tracking() {
        let stream = b"\x1b[?1003h\x1b[?1002h\x1b[?1005h\x1b[?1006h\x1b[?25l\x1b[?1h\x1b[?2004h";
        let expected = modes(&[stream]);
        for cut in 0..=stream.len() {
            let mut replay = Replay::default();
            for chunk in stream[..cut].chunks(3) {
                replay.evict(chunk);
            }
            assert_eq!(
                modes(&[&replay.prelude(), &stream[cut..]]),
                expected,
                "cut {cut}"
            );
        }
    }

    #[test]
    fn reset_and_mouse_disable_do_not_resurrect_old_modes() {
        for tail in [b"\x1b[?1002l\x1b[?1006l".as_slice(), b"\x1bc"] {
            let mut replay = Replay::default();
            replay.evict(b"\x1b[?1002h\x1b[?1006h");
            replay.evict(tail);
            assert!(
                !modes(&[&replay.prelude()]).intersects(TermMode::MOUSE_MODE | TermMode::SGR_MOUSE)
            );
        }
    }

    #[test]
    fn long_csi_prefixes_keep_significant_parameters_at_every_cut() {
        for padding in [vec![0; 600], vec![b'0'; 600], vec![0x7f; 600]] {
            let stream = [b"\x1b[?".as_slice(), &padding, b"1002h"].concat();
            let expected = modes(&[&stream]);
            assert!(expected.contains(TermMode::MOUSE_DRAG));
            for cut in 0..=stream.len() {
                let mut replay = Replay::default();
                replay.evict(&stream[..cut]);
                assert_eq!(
                    modes(&[&replay.prelude(), &stream[cut..]]),
                    expected,
                    "cut {cut}"
                );
            }
        }
    }

    #[test]
    fn subparameters_match_the_client_mode_interpretation() {
        for stream in [b"\x1b[?1002:0h".as_slice(), b"\x1b[?1002h\x1b[?1002:0l"] {
            let mut replay = Replay::default();
            replay.evict(stream);
            assert_eq!(modes(&[&replay.prelude()]), modes(&[stream]));
        }
    }

    #[test]
    fn osc_with_ignored_escape_bytes_is_still_bounded() {
        let mut replay = Replay::default();
        replay.evict(b"\x1b\x7f\x00]0;");
        replay.evict(&vec![b'x'; 16 * 1024]);
        assert!(replay.state.osc, "DEL and C0 do not cancel OSC entry");
        assert_eq!(replay.state.pending.len(), PENDING_BYTES);
        replay.evict(b"\x18\x1b[?1002h");
        assert!(!replay.state.osc);
        assert!(modes(&[&replay.prelude()]).contains(TermMode::MOUSE_DRAG));
    }

    #[test]
    fn long_control_strings_are_bounded_and_cannot_supply_mouse_modes() {
        let mut replay = Replay::default();
        replay.evict(b"\x1b]0;");
        replay.evict(&vec![b'x'; 16 * 1024]);
        assert!(replay.prelude().len() <= morino_wire::pty::PTY_REPLAY_PRELUDE_BYTES);
        // Mode-looking OSC payload is not a real mode switch.
        replay.evict(b"[?1002h[?1006h\x07");
        assert!(!modes(&[&replay.prelude()]).intersects(TermMode::MOUSE_MODE));
        replay.evict(b"\x1b[?1002h\x1b[?1006h");
        assert!(modes(&[&replay.prelude()]).contains(TermMode::MOUSE_DRAG | TermMode::SGR_MOUSE));
    }

    #[test]
    fn evicted_osc_0_and_2_titles_survive_prelude_and_respect_resets() {
        use std::sync::{Arc, Mutex};

        use alacritty_terminal::event::{Event, EventListener};

        #[derive(Clone, Default)]
        struct TitleListener(Arc<Mutex<String>>);

        impl EventListener for TitleListener {
            fn send_event(&self, event: Event) {
                match event {
                    Event::Title(title) => *self.0.lock().unwrap() = title,
                    Event::ResetTitle => self.0.lock().unwrap().clear(),
                    _ => {}
                }
            }
        }

        let parse_title = |chunks: &[&[u8]]| -> String {
            let listener = TitleListener::default();
            let mut term = Term::new(Config::default(), &TermSize::new(80, 24), listener.clone());
            let mut parser: Processor = Processor::new();
            for bytes in chunks {
                parser.advance(&mut term, bytes);
            }
            listener.0.lock().unwrap().clone()
        };

        let mut replay = Replay::default();
        replay.evict(b"\x1b]0;user@host: ~/project\x07");
        assert_eq!(parse_title(&[&replay.prelude()]), "user@host: ~/project");

        // ST-terminated OSC 2 replaces OSC 0 and preserves semicolons.
        replay.evict(b"\x1b]2;a;b;c\x1b\\");
        assert_eq!(parse_title(&[&replay.prelude()]), "a;b;c");

        // Retained tail overrides the evicted checkpoint.
        assert_eq!(
            parse_title(&[&replay.prelude(), b"\x1b]0;live-tail\x07"]),
            "live-tail"
        );

        // Empty title clears the checkpoint.
        replay.evict(b"\x1b]0;\x07");
        assert_eq!(parse_title(&[&replay.prelude()]), "");

        // Full reset (RIS) clears the checkpoint too.
        replay.evict(b"\x1b]2;before-reset\x07\x1bc");
        assert_eq!(parse_title(&[&replay.prelude()]), "");

        // Oversized title stays strictly within PTY_REPLAY_PRELUDE_BYTES.
        let huge = format!("\x1b]2;{}\x07", "界".repeat(300));
        replay.evict(huge.as_bytes());
        let prelude = replay.prelude();
        assert!(prelude.len() <= morino_wire::pty::PTY_REPLAY_PRELUDE_BYTES);
        let parsed = parse_title(&[&prelude]);
        assert!(
            !parsed.is_empty() && parsed.len() <= morino_domain::workspace::MAX_OSC_TITLE_BYTES
        );
    }

    #[test]
    fn evicted_mode_2031_is_preserved_in_prelude_and_cleared_on_disable() {
        let mut replay = Replay::default();
        replay.evict(b"\x1b[?2031h");
        assert!(
            replay
                .prelude()
                .windows(8)
                .any(|window| window == b"\x1b[?2031h")
        );
        replay.evict(b"\x1b[?2031l");
        assert!(
            !replay
                .prelude()
                .windows(8)
                .any(|window| window == b"\x1b[?2031h")
        );
        assert!(
            replay
                .prelude()
                .windows(8)
                .any(|window| window == b"\x1b[?2031l")
        );
    }
}
