//! OSC 52 terminal clipboard writer with tmux passthrough support.
use std::io::{self, Write};

use base64::{Engine as _, engine::general_purpose::STANDARD};

/// Write `text` to the terminal clipboard using OSC 52.
///
/// Wraps the sequence in a tmux DCS passthrough envelope when running inside
/// tmux so remote SSH sessions copy directly to the local host clipboard.
pub(crate) fn write_osc52(out: &mut impl Write, text: &str, in_tmux: bool) -> io::Result<()> {
    let encoded = STANDARD.encode(text.as_bytes());
    if in_tmux {
        write!(out, "\x1bPtmux;\x1b\x1b]52;c;{encoded}\x07\x1b\\")?;
    } else {
        write!(out, "\x1b]52;c;{encoded}\x07")?;
    }
    out.flush()
}

/// Detect whether the current terminal session is inside tmux.
pub(crate) fn in_tmux() -> bool {
    std::env::var_os("TMUX").is_some_and(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::write_osc52;

    #[test]
    fn encodes_standard_and_tmux_osc52_sequences() {
        let mut buf = Vec::new();
        write_osc52(&mut buf, "morino-pair://v1?abc", false).unwrap();
        assert_eq!(
            String::from_utf8(buf).unwrap(),
            "\x1b]52;c;bW9yaW5vLXBhaXI6Ly92MT9hYmM=\x07"
        );

        let mut tmux_buf = Vec::new();
        write_osc52(&mut tmux_buf, "morino-pair://v1?abc", true).unwrap();
        assert_eq!(
            String::from_utf8(tmux_buf).unwrap(),
            "\x1bPtmux;\x1b\x1b]52;c;bW9yaW5vLXBhaXI6Ly92MT9hYmM=\x07\x1b\\"
        );
    }
}
