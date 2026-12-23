//! Live OSC framing. Replay keeps its own VT checkpoint and never invokes this parser.

const MAX_OSC_BYTES: usize = 4096;
const STATUS_QUERY: &[u8] = b"7501;?";
const RESUME_PREFIX: &[u8] = b"\x1b]7577;";
pub(super) const STATUS_REPLY: &[u8] = b"\x1b]7501;?\x1b\\";

#[derive(Default)]
enum State {
    #[default]
    Ground,
    Escape,
    Osc,
    OscEscape,
    String,
    StringEscape,
}

pub(super) enum Event<'a> {
    StatusQuery,
    StatusReport(&'a [u8]),
    ResumeReport(&'a [u8]),
    WindowTitle(&'a [u8]),
    ShellPrompt,
    Reset,
}

#[derive(Default)]
pub(super) struct LiveOsc {
    state: State,
    body: Vec<u8>,
    oversized: bool,
    prefix: usize,
    hidden: bool,
}

impl LiveOsc {
    pub(super) fn feed(
        &mut self,
        bytes: &[u8],
        output: &mut Vec<u8>,
        mut on_event: impl FnMut(Event<'_>),
    ) {
        use State::*;
        for &byte in bytes {
            self.publish_byte(byte, output);
            self.state = match (&self.state, byte) {
                (Ground | Escape, 0x1b) => Escape,
                (Escape, b']') => {
                    self.body.clear();
                    self.oversized = false;
                    Osc
                }
                (Escape, b'P' | b'X' | b'^' | b'_') => String,
                (Escape | OscEscape, b'c') => {
                    on_event(Event::Reset);
                    Ground
                }
                (Osc, 0x07) | (OscEscape, b'\\') => {
                    let terminator_len = if byte == 0x07 { 1 } else { 2 };
                    if !self.oversized && self.body.len() + 2 + terminator_len <= MAX_OSC_BYTES {
                        if self.body == STATUS_QUERY {
                            on_event(Event::StatusQuery);
                        } else if let Some(body) = self.body.strip_prefix(b"7501;") {
                            on_event(Event::StatusReport(body));
                        } else if let Some(body) = self.body.strip_prefix(b"7577;") {
                            on_event(Event::ResumeReport(body));
                        } else if let Some(body) = self
                            .body
                            .strip_prefix(b"0;")
                            .or_else(|| self.body.strip_prefix(b"2;"))
                        {
                            on_event(Event::WindowTitle(body));
                        } else if self.body == b"133;A" || self.body.starts_with(b"133;A;") {
                            on_event(Event::ShellPrompt);
                        }
                    }
                    Ground
                }
                (Osc | OscEscape | String | StringEscape, 0x18 | 0x1a) => Ground,
                (Osc, 0x1b) => OscEscape,
                (OscEscape, b']') => {
                    self.body.clear();
                    self.oversized = false;
                    Osc
                }
                (OscEscape, b'P' | b'X' | b'^' | b'_') => String,
                (OscEscape, 0x1b) => Escape,
                (Osc, _) => {
                    // Two prefix bytes and at least one terminator byte.
                    if self.body.len() == MAX_OSC_BYTES - 3 {
                        self.oversized = true;
                    } else {
                        self.body.push(byte);
                    }
                    Osc
                }
                (String, 0x1b) => StringEscape,
                (StringEscape, b'\\') => Ground,
                (String | StringEscape, _) => String,
                _ => Ground,
            };
        }
    }

    fn publish_byte(&mut self, byte: u8, output: &mut Vec<u8>) {
        use State::*;
        if self.hidden {
            match (&self.state, byte) {
                (Osc, 0x07 | 0x18 | 0x1a) | (OscEscape, b'\\' | 0x18 | 0x1a) => {
                    self.hidden = false;
                    return;
                }
                (OscEscape, _) => {
                    // ESC that cancels the hidden OSC starts a new VT sequence.
                    self.hidden = false;
                    self.prefix = 1;
                }
                _ => return,
            }
        }
        if self.prefix != 0 && RESUME_PREFIX[self.prefix] == byte {
            self.prefix += 1;
            if self.prefix == RESUME_PREFIX.len() {
                self.hidden = true;
                self.prefix = 0;
            }
            return;
        }
        self.flush_prefix(output);
        if byte == 0x1b && matches!(self.state, Ground | Escape | Osc | OscEscape) {
            self.prefix = 1;
        } else {
            output.push(byte);
        }
    }

    pub(super) fn flush_prefix(&mut self, output: &mut Vec<u8>) {
        output.extend_from_slice(&RESUME_PREFIX[..self.prefix]);
        self.prefix = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_complete_top_level_queries_are_answered() {
        let mut parser = LiveOsc::default();
        let mut output = Vec::new();
        let mut queries = 0;
        for chunk in [
            b"\x1b".as_slice(),
            b"]7501;?\x1b",
            b"\\\x1b]7501;?\x07",
            b"\x1b]7501;?\x18",
            b"\x1b]7501;?\x1b[0m",
            b"\x1bPignored\x1b]7501;?\x07\x1b\\",
        ] {
            parser.feed(chunk, &mut output, |event| {
                queries += usize::from(matches!(event, Event::StatusQuery));
            });
        }
        assert_eq!(queries, 2);
    }

    #[test]
    fn osc_0_and_2_emit_window_titles() {
        let mut parser = LiveOsc::default();
        let mut output = Vec::new();
        let mut titles = Vec::new();
        parser.feed(
            b"\x1b]0;shell-one\x07\x1b]2;vim notes.md\x1b\\\x1b]1;ignored\x07",
            &mut output,
            |event| {
                if let Event::WindowTitle(body) = event {
                    titles.push(String::from_utf8_lossy(body).into_owned());
                }
            },
        );
        assert_eq!(titles, vec!["shell-one", "vim notes.md"]);
    }

    #[test]
    fn resume_frames_are_removed_before_bytes_earn_a_cursor() {
        let mut parser = LiveOsc::default();
        let mut output = Vec::new();
        let mut reports = Vec::new();
        let stream = b"before\x1b]7577;first\x1b\\middle\x1b]7577;second\x07after\x1b[0m";
        for byte in stream {
            parser.feed(std::slice::from_ref(byte), &mut output, |event| {
                if let Event::ResumeReport(body) = event {
                    reports.push(body.to_vec());
                }
            });
        }
        assert_eq!(reports, [b"first".to_vec(), b"second".to_vec()]);
        assert_eq!(output, b"beforemiddleafter\x1b[0m");
    }

    #[test]
    fn limit_counts_both_prefix_and_terminator() {
        let mut parser = LiveOsc::default();
        let mut output = Vec::new();
        let mut reports = 0;
        let mut boundary = b"\x1b]7501;state=working:".to_vec();
        boundary.resize(4095, b'a');
        for suffix in [b"\x1b\\".as_slice(), b"\x07"] {
            parser.feed(&boundary, &mut output, |_| {
                panic!("report must have a terminator")
            });
            parser.feed(suffix, &mut output, |event| {
                reports += usize::from(matches!(event, Event::StatusReport(_)));
            });
        }
        assert_eq!(reports, 1);
    }
}
