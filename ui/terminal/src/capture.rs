//! Streaming consumer for terminal image protocols.
//!
//! Sixel (`DCS q`), kitty graphics (`APC G`) and iTerm2 inline images
//! (`OSC 1337;File=`) are sequences the VT parser would otherwise push into the
//! grid as text, which is what a reader sees as garbage. This scanner consumes
//! exactly those sequences, counts them by protocol and forwards every other
//! byte unchanged, in order, across chunk boundaries.
//!
//! Recognized image payloads are retained, bounded, for the image store; every
//! other payload is still dropped after its introducer is known. Painting is
//! not part of this module.
use crate::perf::{Counter, count};

/// Bytes an introducer may need before the protocol is known. The longest is
/// iTerm2's `1337;File=`.
const PREFIX: usize = 32;
/// The largest image sequence payload retained for decoding.
const MAX_IMAGE: usize = 8 * 1024 * 1024;

/// One retained image sequence, still encoded as its protocol sent it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ImageKind {
    Iterm2,
    Kitty,
    Sixel,
}

#[derive(Debug)]
pub(crate) struct RawImage {
    pub(crate) kind: ImageKind,
    pub(crate) payload: Vec<u8>,
}
const ESC: u8 = 0x1B;
const BEL: u8 = 0x07;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// `ESC ]` — operating system command.
    Osc,
    /// `ESC P` — device control string (sixel, ReGIS).
    Dcs,
    /// `ESC _` — application program command (kitty graphics).
    Apc,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    /// The prefix has not yet identified the sequence.
    Unknown,
    /// Not an image protocol: forward every byte, including what was buffered.
    Forward,
    /// A recognized image protocol: drop the payload and count it once.
    Consume,
}

#[derive(Debug)]
struct Sequence {
    kind: Kind,
    /// The introducer bytes, forwarded when the sequence is not an image.
    open: [u8; 2],
    prefix: Vec<u8>,
    route: Route,
    /// Undecided or forwarded bytes, in order. Never holds a payload.
    buffered: Vec<u8>,
    /// The introducer was forwarded already, so finishing must not repeat it.
    opened: bool,
    /// Last byte was ESC; the next byte decides whether the string ended.
    escaped: bool,
    /// The payload of a recognized image sequence, bounded by [`MAX_IMAGE`].
    payload: Vec<u8>,
    /// The payload outgrew the bound and is dropped whole.
    overflow: bool,
}

impl Sequence {
    fn new(kind: Kind) -> Self {
        let introducer = match kind {
            Kind::Osc => b']',
            Kind::Dcs => b'P',
            Kind::Apc => b'_',
        };
        Self {
            kind,
            open: [ESC, introducer],
            prefix: Vec::new(),
            route: Route::Unknown,
            buffered: Vec::new(),
            opened: false,
            escaped: false,
            payload: Vec::new(),
            overflow: false,
        }
    }

    /// Classify as soon as the introducer is complete. Deciding early keeps the
    /// buffered prefix small even for a megabyte payload.
    fn classify(&mut self) {
        if self.route != Route::Unknown {
            return;
        }
        let decided = match self.kind {
            Kind::Osc => {
                const FILE: &[u8] = b"1337;File=";
                if FILE.starts_with(&self.prefix) {
                    if self.prefix.len() < FILE.len() {
                        return;
                    }
                    true
                } else {
                    false
                }
            }
            // `G` is kitty graphics; other APC commands are not images.
            Kind::Apc => self.prefix.first().is_some_and(|byte| *byte == b'G'),
            // `q` is sixel. ReGIS (`p`, `$`) is not an image here.
            Kind::Dcs => self.prefix.first().is_some_and(|byte| *byte == b'q'),
        };
        // The caller settles the introducer and prefix with their real length;
        // classification itself never drops bytes.
        self.route = if decided {
            Route::Consume
        } else {
            Route::Forward
        };
    }

    fn counter(&self) -> Counter {
        match self.kind {
            Kind::Osc => Counter::ImageIterm2,
            Kind::Apc => Counter::ImageKitty,
            Kind::Dcs => Counter::ImageSixel,
        }
    }
}

/// `None` is ground: no sequence in progress.
#[derive(Debug)]
enum State {
    /// After ESC, before the byte that names a sequence.
    Escape,
    Sequence(Sequence),
}

/// One scanner per observation. A discontinuous byte stream starts a new one.
#[derive(Debug, Default)]
pub(crate) struct Capture {
    state: Option<State>,
    /// Image payloads finished since the last [`Capture::take_images`].
    images: Vec<RawImage>,
    /// Bytes settled by the call in progress: forwarded to the parser or
    /// deliberately consumed. Bytes held for an unfinished sequence are not
    /// settled yet, so stream credit can never run ahead of the parser.
    settled: u64,
    /// Bytes this scanner has accepted, and how many of those it has settled.
    /// The difference is what an unfinished sequence still holds.
    accepted: u64,
    settled_total: u64,
}

impl Capture {
    pub(crate) fn new() -> Self {
        Self {
            state: None,
            images: Vec::new(),
            settled: 0,
            accepted: 0,
            settled_total: 0,
        }
    }

    /// The image sequences completed since the last call.
    pub(crate) fn take_images(&mut self) -> Vec<RawImage> {
        std::mem::take(&mut self.images)
    }

    fn retain(sequence: &mut Sequence, byte: u8) {
        if sequence.overflow {
            return;
        }
        if sequence.payload.len() + 1 > MAX_IMAGE {
            sequence.overflow = true;
            sequence.payload.clear();
            return;
        }
        sequence.payload.push(byte);
    }

    /// Split one chunk into bytes the parser must see and bytes this scanner
    /// consumes. `forward` is called in order; calls never interleave bytes.
    ///
    /// Returns how many bytes are now settled. A caller credits stream progress
    /// with this number, never with the chunk length: a sequence still open at
    /// the chunk boundary is credited when it is finally flushed, so the
    /// emulator's byte credit stays monotonic against its own parser.
    pub(crate) fn feed(&mut self, chunk: &[u8], forward: &mut impl FnMut(&[u8])) -> u64 {
        self.settled = 0;
        self.accepted = self.accepted.saturating_add(chunk.len() as u64);
        if self.state.is_none() {
            match chunk.iter().position(|byte| *byte == ESC) {
                None => {
                    if !chunk.is_empty() {
                        forward(chunk);
                        self.settle(chunk.len());
                    }
                    return self.settled;
                }
                Some(0) => self.state = Some(State::Escape),
                Some(index) => {
                    forward(&chunk[..index]);
                    self.settle(index);
                    self.state = Some(State::Escape);
                    self.rest(&chunk[index + 1..], forward);
                    return self.settled;
                }
            }
            self.rest(&chunk[1..], forward);
            return self.settled;
        }
        self.rest(chunk, forward);
        self.settled
    }

    /// Bytes read but not yet given to the parser or consumed. A caller keeps
    /// this much stream credit unapplied until the sequence is flushed.
    pub(crate) fn held(&self) -> u64 {
        self.accepted.saturating_sub(self.settled_total)
    }

    fn settle(&mut self, bytes: usize) {
        let bytes = bytes as u64;
        self.settled = self.settled.saturating_add(bytes);
        self.settled_total = self.settled_total.saturating_add(bytes);
    }

    fn rest(&mut self, chunk: &[u8], forward: &mut impl FnMut(&[u8])) {
        for byte in chunk {
            self.byte(*byte, forward);
        }
    }

    fn byte(&mut self, byte: u8, forward: &mut impl FnMut(&[u8])) {
        match self.state.take() {
            None if byte == ESC => self.state = Some(State::Escape),
            None => {
                forward(&[byte]);
                self.settle(1);
            }
            Some(State::Escape) => match byte {
                b']' => self.state = Some(State::Sequence(Sequence::new(Kind::Osc))),
                b'P' => self.state = Some(State::Sequence(Sequence::new(Kind::Dcs))),
                b'_' => self.state = Some(State::Sequence(Sequence::new(Kind::Apc))),
                // A two-byte escape is forwarded whole, never split.
                other => {
                    forward(&[ESC, other]);
                    self.settle(2);
                }
            },
            Some(State::Sequence(mut sequence)) => {
                if self.sequence(&mut sequence, byte, forward) {
                    self.state = Some(State::Sequence(sequence));
                }
            }
        }
    }

    /// Returns whether the sequence continues.
    fn sequence(
        &mut self,
        sequence: &mut Sequence,
        byte: u8,
        forward: &mut impl FnMut(&[u8]),
    ) -> bool {
        if sequence.escaped {
            sequence.escaped = false;
            if byte == b'\\' {
                self.finish(sequence, &[ESC, b'\\'], forward);
                return false;
            }
            // An ESC that did not end the string is content after all.
            match sequence.route {
                Route::Forward => {
                    forward(&[ESC]);
                    self.settle(1);
                }
                Route::Consume => {
                    Self::retain(sequence, ESC);
                    self.settle(1);
                }
                Route::Unknown => {
                    if sequence.prefix.len() < PREFIX {
                        sequence.prefix.push(ESC);
                    }
                    sequence.buffered.push(ESC);
                }
            }
        }
        if byte == ESC {
            sequence.escaped = true;
            return true;
        }
        if byte == BEL && sequence.kind == Kind::Osc {
            self.finish(sequence, &[BEL], forward);
            return false;
        }
        match sequence.route {
            Route::Unknown => {
                if sequence.prefix.len() < PREFIX {
                    sequence.prefix.push(byte);
                }
                sequence.buffered.push(byte);
                sequence.classify();
                match sequence.route {
                    Route::Forward => {
                        sequence.opened = true;
                        let opened = sequence.open;
                        let buffer = std::mem::take(&mut sequence.buffered);
                        forward(&opened);
                        forward(&buffer);
                        self.settle(2 + buffer.len());
                    }
                    // The introducer is dropped; the payload starts here.
                    Route::Consume => {
                        let settled = 2 + sequence.buffered.len();
                        let payload = std::mem::take(&mut sequence.buffered);
                        sequence.payload = payload;
                        sequence.overflow = false;
                        self.settle(settled);
                    }
                    Route::Unknown => {}
                }
            }
            Route::Forward => {
                forward(&[byte]);
                self.settle(1);
            }
            // A recognized image protocol: keep its payload, bounded.
            Route::Consume => {
                Self::retain(sequence, byte);
                self.settle(1);
            }
        }
        true
    }

    /// End one sequence: forward its buffered bytes and terminator, or count a
    /// consumed image protocol exactly once.
    fn finish(
        &mut self,
        sequence: &mut Sequence,
        terminator: &[u8],
        forward: &mut impl FnMut(&[u8]),
    ) {
        self.state = None;
        match sequence.route {
            Route::Forward => {
                let mut settled = terminator.len();
                if !sequence.opened {
                    forward(&sequence.open);
                    settled += 2;
                }
                let buffer = std::mem::take(&mut sequence.buffered);
                settled += buffer.len();
                if !buffer.is_empty() {
                    forward(&buffer);
                }
                forward(terminator);
                self.settle(settled);
            }
            // An unknown unterminated prefix was not an image either: keep it.
            Route::Unknown => {
                let mut buffer = std::mem::take(&mut sequence.buffered);
                buffer.extend_from_slice(terminator);
                let settled = 2 + buffer.len();
                forward(&sequence.open);
                forward(&buffer);
                self.settle(settled);
            }
            Route::Consume => {
                self.settle(terminator.len());
                count(sequence.counter());
                if !sequence.overflow && !sequence.payload.is_empty() {
                    let kind = match sequence.kind {
                        Kind::Osc => ImageKind::Iterm2,
                        Kind::Apc => ImageKind::Kitty,
                        Kind::Dcs => ImageKind::Sixel,
                    };
                    self.images.push(RawImage {
                        kind,
                        payload: std::mem::take(&mut sequence.payload),
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feed one stream in arbitrary chunk boundaries and collect what the parser
    /// would have received.
    fn scan(chunks: &[&[u8]]) -> Vec<u8> {
        let mut capture = Capture::new();
        let mut seen = Vec::new();
        for chunk in chunks {
            capture.feed(chunk, &mut |bytes| seen.extend_from_slice(bytes));
        }
        seen
    }

    #[test]
    fn plain_text_is_forwarded_byte_for_byte() {
        assert_eq!(scan(&[b"hello\r\n"]), b"hello\r\n");
        assert_eq!(scan(&[b"hel", b"lo"]), b"hello");
        assert_eq!(scan(&[]), b"");
    }

    #[test]
    fn ordinary_escapes_are_forwarded_whole() {
        assert_eq!(scan(&[b"\x1b[1;2H"]), b"\x1b[1;2H");
        // Split between ESC and its final byte: the pair must not be reordered.
        assert_eq!(scan(&[b"\x1b", b"[1;2H"]), b"\x1b[1;2H");
        // OSC 8 hyperlink (BEL terminated) is not an image and stays untouched.
        let link = b"\x1b]8;;file:///a\x07text\x1b]8;;\x07";
        assert_eq!(scan(&[link]), link.to_vec());
        // An unterminated OSC at the end of the stream is still not swallowed.
        assert_eq!(scan(&[b"\x1b]0;title"]), b"\x1b]0;title");
    }

    #[test]
    fn iterm2_images_are_consumed_and_never_reach_the_parser() {
        let image = b"\x1b]1337;File=name=aGk=;inline=1:aGVsbG8=\x07";
        assert_eq!(scan(&[image]), b"");
        // The introducer may arrive over several chunks.
        assert_eq!(
            scan(&[b"\x1b]1337;Fi", b"le=inline=1:aGk=\x1b", b"\\"]),
            b""
        );
        // Text after a consumed image continues normally.
        assert_eq!(scan(&[image, b"after"]), b"after");
    }

    #[test]
    fn kitty_and_sixel_images_are_consumed() {
        let kitty = b"\x1b_Gf=100,a=T;AAAA\x1b\\";
        assert_eq!(scan(&[kitty]), b"");
        assert_eq!(scan(&[b"\x1b_Gf=100,", b"a=T;AAAA\x1b\\"]), b"");
        let sixel = b"\x1bPq#0;2;0;0;0#0~~@@\x1b\\";
        assert_eq!(scan(&[sixel]), b"");
    }

    #[test]
    fn other_apc_and_dcs_commands_keep_their_bytes() {
        // Not kitty graphics: another APC command.
        let apc = b"\x1b_NotImage\x1b\\";
        assert_eq!(scan(&[apc]), apc.to_vec());
        // ReGIS, not sixel.
        let regis = b"\x1bPpS(0,0)\x1b\\";
        assert_eq!(scan(&[regis]), regis.to_vec());
    }

    #[test]
    fn a_new_stream_after_a_gap_starts_from_ground() {
        // The observation replaces the scanner with the parser on a gap, so a
        // partial sequence can never swallow the replay prelude.
        let mut capture = Capture::new();
        let mut seen = Vec::new();
        capture.feed(b"\x1b]1337;File=inline=1:aG", &mut |bytes| {
            seen.extend_from_slice(bytes)
        });
        let mut capture = Capture::new();
        capture.feed(b"plain", &mut |bytes| seen.extend_from_slice(bytes));
        assert_eq!(seen, b"plain");
    }

    #[test]
    fn osc52_clipboard_sequences_are_not_consumed_here() {
        // The VT parser owns OSC 52 (it turns it into ClipboardStore/Load), so the
        // image scanner must forward it byte for byte.
        let store = b"\x1b]52;c;aGVsbG8=\x07";
        assert_eq!(scan(&[store]), store.to_vec());
        let load = b"\x1b]52;c;\x1b\\";
        assert_eq!(scan(&[load]), load.to_vec());
    }

    /// Feed a stream in fixed-size chunks and return how many bytes each call
    /// settled, plus the final held count.
    fn settle_sizes(stream: &[u8], chunk: usize) -> (Vec<u64>, u64) {
        let mut capture = Capture::new();
        let mut sizes = Vec::new();
        for chunk in stream.chunks(chunk) {
            let settled = capture.feed(chunk, &mut |_| {});
            sizes.push(settled);
        }
        (sizes, capture.held())
    }

    #[test]
    fn every_byte_is_settled_exactly_once_across_any_chunk_boundary() {
        let stream: &[u8] = b"plain\x1b[1;2H\x1b]8;;file:///x\x07text\x1b]8;;\x07\
\x1b]1337;File=inline=1:aGk=\x07\x1b_Gf=100;AAAA\x1b\\\x1bPq~~@@\x1b\\done";
        for chunk in [1, 2, 3, 5, 7, 4096] {
            let (sizes, held) = settle_sizes(stream, chunk);
            assert_eq!(held, 0, "chunk {chunk} leaves nothing held");
            assert_eq!(
                sizes.iter().sum::<u64>(),
                stream.len() as u64,
                "chunk {chunk} settles each byte once"
            );
        }
    }

    #[test]
    fn an_open_sequence_holds_exactly_its_own_bytes() {
        let mut capture = Capture::new();
        // Plain text settles immediately; the escape and the partial introducer do not.
        let settled = capture.feed(b"abc\x1b]1337;Fi", &mut |_| {});
        assert_eq!(settled, 3);
        assert_eq!(capture.held(), 9);
        // Completing the image credits this call's bytes *and* the held backlog:
        // credit for the introducer belongs to the call that finally settles it.
        let settled = capture.feed(b"le=inline=1:aGk=\x07", &mut |_| {});
        assert_eq!(settled, 9 + 17);
        assert_eq!(capture.held(), 0);
    }
}
