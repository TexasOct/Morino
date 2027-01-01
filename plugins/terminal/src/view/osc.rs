//! Parsers and bounded state for terminal OSC 7/9/9;4/9;9/22/99/133/777 extensions.

use std::collections::VecDeque;

use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};
use nsh_core::Cursor;

const MAX_KITTY_IN_FLIGHT: usize = 16;
const MAX_NOTIFICATION_FIELD_BYTES: usize = 4096;
const MAX_NOTIFICATION_ID_BYTES: usize = 64;
const MAX_POINTER_DEPTH: usize = 16;

/// Progress state advertised by `OSC 9;4;<state>[;<progress>]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalProgress {
    Normal(u8),
    Error(Option<u8>),
    Indeterminate,
    Paused(Option<u8>),
}

/// Structured desktop notification produced by `OSC 9`, `OSC 777`, or `OSC 99`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TerminalNotification {
    pub(super) id: Option<String>,
    pub(super) title: String,
    pub(super) body: String,
    pub(super) only_when_unfocused: bool,
}

/// Semantic prompt boundary reported by `OSC 133`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ShellMark {
    PromptStart,
    InputStart,
    OutputStart,
    Finished(Option<i32>),
}

/// Parses `OSC 9;4` progress reports.
///
/// Returns `Some(None)` to clear progress, `Some(Some(progress))` to set it,
/// and `None` when `payload` is not a progress sequence.
pub(super) fn parse_progress(payload: &str) -> Option<Option<TerminalProgress>> {
    let rest = if payload == "9;4" {
        "0"
    } else {
        payload.strip_prefix("9;4;")?
    };
    let mut parts = rest.split(';');
    let state = parts.next()?.trim();
    let value = parts
        .next()
        .map(str::trim)
        .filter(|raw| !raw.is_empty())
        .and_then(|raw| raw.parse::<u16>().ok())
        .map(|p| p.min(100) as u8);
    match state {
        "0" => Some(None),
        "1" => Some(Some(TerminalProgress::Normal(value.unwrap_or(0)))),
        "2" => Some(Some(TerminalProgress::Error(value))),
        "3" => Some(Some(TerminalProgress::Indeterminate)),
        "4" => Some(Some(TerminalProgress::Paused(value))),
        _ => None,
    }
}

/// Parses `OSC 7` (`file://host/path`) and `OSC 9;9` (`<path>`) working directories.
pub(super) fn parse_cwd(payload: &str) -> Option<String> {
    if let Some(rest) = payload.strip_prefix("7;file://") {
        let path = rest.split_once('/').map(|(_, path)| format!("/{path}"))?;
        let bytes = path.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut index = 0;
        while index < bytes.len() {
            if bytes[index] == b'%'
                && index + 2 < bytes.len()
                && let Ok(byte) = u8::from_str_radix(&path[index + 1..index + 3], 16)
            {
                out.push(byte);
                index += 3;
                continue;
            }
            out.push(bytes[index]);
            index += 1;
        }
        return Some(String::from_utf8_lossy(&out).into_owned());
    }
    if let Some(rest) = payload.strip_prefix("9;9;") {
        let trimmed = rest.trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed.starts_with('/') || is_windows_abs(trimmed) {
            return Some(trimmed.to_owned());
        }
    }
    None
}

fn is_windows_abs(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
}

/// Parses `OSC 133` prompt/command marks (`A`, `B`, `C`, `D[;<code>]`).
pub(super) fn parse_shell_mark(payload: &str) -> Option<ShellMark> {
    let rest = payload.strip_prefix("133;")?;
    let mut parts = rest.split(';');
    match parts.next()? {
        "A" => Some(ShellMark::PromptStart),
        "B" => Some(ShellMark::InputStart),
        "C" => Some(ShellMark::OutputStart),
        "D" => Some(ShellMark::Finished(
            parts.next().and_then(|c| c.parse().ok()),
        )),
        _ => None,
    }
}

/// Parses legacy `OSC 9` and `OSC 777;notify` alerts while rejecting `OSC 9;4` and `OSC 9;9`.
pub(super) fn parse_legacy_notification(payload: &str) -> Option<TerminalNotification> {
    if payload == "9;4"
        || payload.starts_with("9;4;")
        || payload == "9;9"
        || payload.starts_with("9;9;")
    {
        return None;
    }
    if let Some(body) = payload.strip_prefix("9;") {
        let body = bounded_str(body.trim(), MAX_NOTIFICATION_FIELD_BYTES);
        return (!body.is_empty()).then(|| TerminalNotification {
            id: None,
            title: "Terminal".to_owned(),
            body,
            only_when_unfocused: true,
        });
    }
    if let Some(rest) = payload.strip_prefix("777;notify;") {
        let mut parts = rest.splitn(2, ';');
        let title = bounded_str(
            parts.next().unwrap_or_default().trim(),
            MAX_NOTIFICATION_FIELD_BYTES,
        );
        let body = bounded_str(
            parts.next().unwrap_or_default().trim(),
            MAX_NOTIFICATION_FIELD_BYTES,
        );
        return (!title.is_empty() || !body.is_empty()).then(|| TerminalNotification {
            id: None,
            title: if title.is_empty() {
                "Terminal".to_owned()
            } else {
                title
            },
            body,
            only_when_unfocused: true,
        });
    }
    None
}

fn bounded_str(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    input[..end].to_owned()
}

fn append_bounded(target: &mut String, chunk: &str, max_bytes: usize) {
    if target.len() >= max_bytes || chunk.is_empty() {
        return;
    }
    let remaining = max_bytes - target.len();
    let piece = bounded_str(chunk, remaining);
    target.push_str(&piece);
}

fn sanitize_id(raw: &str) -> Option<String> {
    let sanitized: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .take(MAX_NOTIFICATION_ID_BYTES)
        .collect();
    (!sanitized.is_empty()).then_some(sanitized)
}

#[derive(Default)]
struct PartialNotification {
    id: Option<String>,
    title: String,
    body: String,
    only_when_unfocused: bool,
}

/// Bounded assembler for Kitty `OSC 99;<meta>;<payload>` notifications.
#[derive(Default)]
pub(super) struct KittyNotifications {
    in_flight: VecDeque<(Option<String>, PartialNotification)>,
}

impl KittyNotifications {
    pub(super) fn reset(&mut self) {
        self.in_flight.clear();
    }

    pub(super) fn feed(&mut self, payload: &str) -> Option<TerminalNotification> {
        let rest = payload.strip_prefix("99;")?;
        let (meta, raw_data) = rest.split_once(';')?;
        let mut id: Option<String> = None;
        let mut done = true;
        let mut part = "title";
        let mut base64 = false;
        let mut only_when_unfocused = true;
        for entry in meta.split(':').filter(|s| !s.is_empty()) {
            let Some((key, value)) = entry.split_once('=') else {
                continue;
            };
            match key {
                "i" => id = sanitize_id(value),
                "d" => done = value != "0",
                "p" => part = value,
                "e" => base64 = value == "1",
                "o" => {
                    only_when_unfocused = match value {
                        "always" => false,
                        "unfocused" | "invisible" => true,
                        _ => true,
                    };
                }
                "u" => {}
                _ => {}
            }
        }
        if part == "close" {
            self.in_flight.retain(|(entry_id, _)| *entry_id != id);
            return None;
        }
        let decoded = if base64 {
            if raw_data.len() > MAX_NOTIFICATION_FIELD_BYTES * 2 {
                return None;
            }
            let bytes = STANDARD
                .decode(raw_data.as_bytes())
                .or_else(|_| STANDARD_NO_PAD.decode(raw_data.as_bytes()))
                .ok()?;
            String::from_utf8_lossy(&bytes).into_owned()
        } else {
            raw_data.to_owned()
        };

        let existing_index = self.in_flight.iter().position(|(entry_id, _)| {
            if id.is_some() {
                *entry_id == id
            } else {
                entry_id.is_none()
            }
        });
        let mut partial = if let Some(idx) = existing_index {
            self.in_flight.remove(idx).expect("checked index").1
        } else {
            PartialNotification {
                id: id.clone(),
                only_when_unfocused,
                ..PartialNotification::default()
            }
        };
        partial.only_when_unfocused = only_when_unfocused;
        match part {
            "body" => append_bounded(&mut partial.body, &decoded, MAX_NOTIFICATION_FIELD_BYTES),
            "title" => append_bounded(&mut partial.title, &decoded, MAX_NOTIFICATION_FIELD_BYTES),
            _ => {}
        }

        if !done {
            if self.in_flight.len() >= MAX_KITTY_IN_FLIGHT {
                self.in_flight.pop_front();
            }
            self.in_flight.push_back((id, partial));
            return None;
        }

        let title = partial.title.trim().to_owned();
        let body = partial.body.trim().to_owned();
        if title.is_empty() && body.is_empty() {
            return None;
        }
        Some(TerminalNotification {
            id: partial.id,
            title: if title.is_empty() {
                "Terminal".to_owned()
            } else {
                title
            },
            body,
            only_when_unfocused: partial.only_when_unfocused,
        })
    }
}

/// Bounded stack for `OSC 22` mouse pointer shape overrides.
#[derive(Default)]
pub(super) struct PointerStack {
    stack: Vec<Cursor>,
}

impl PointerStack {
    pub(super) fn reset(&mut self) {
        self.stack.clear();
    }

    pub(super) fn apply(&mut self, payload: &str) -> Option<Cursor> {
        let spec = payload.strip_prefix("22;")?;
        if spec.is_empty() {
            self.stack.clear();
            return Some(Cursor::Auto);
        }
        if let Some(rest) = spec.strip_prefix('>') {
            let current = self.current();
            if self.stack.len() < MAX_POINTER_DEPTH {
                self.stack.push(current);
            }
            if !rest.is_empty()
                && let Some(cursor) = parse_cursor_list(rest)
            {
                if let Some(top) = self.stack.last_mut() {
                    *top = cursor;
                } else {
                    self.stack.push(cursor);
                }
            }
            return Some(self.current());
        }
        if spec == "<" {
            self.stack.pop();
            return Some(self.current());
        }
        let cursor = parse_cursor_list(spec)?;
        if let Some(top) = self.stack.last_mut() {
            *top = cursor;
        } else {
            self.stack.push(cursor);
        }
        Some(self.current())
    }

    fn current(&self) -> Cursor {
        self.stack.last().copied().unwrap_or(Cursor::Auto)
    }
}

fn parse_cursor_list(spec: &str) -> Option<Cursor> {
    spec.split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .find_map(parse_cursor_name)
}

fn parse_cursor_name(name: &str) -> Option<Cursor> {
    let lower = name.to_ascii_lowercase();
    if let Some(cursor) = Cursor::parse(&lower) {
        return Some(cursor);
    }
    Some(match lower.as_str() {
        "hand" | "hand2" => Cursor::Pointer,
        "xterm" | "ibeam" => Cursor::Text,
        "left_ptr" | "arrow" => Cursor::Default,
        "sb_h_double_arrow" => Cursor::EwResize,
        "sb_v_double_arrow" => Cursor::NsResize,
        "watch" => Cursor::Wait,
        "cross" | "tcross" => Cursor::Crosshair,
        "fleur" => Cursor::Move,
        "pirate" => Cursor::NotAllowed,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osc_9_4_progress_parses_all_states_and_clamps() {
        assert_eq!(parse_progress("9;4"), Some(None));
        assert_eq!(parse_progress("9;4;0"), Some(None));
        assert_eq!(
            parse_progress("9;4;1;42"),
            Some(Some(TerminalProgress::Normal(42)))
        );
        assert_eq!(
            parse_progress("9;4;1;250"),
            Some(Some(TerminalProgress::Normal(100)))
        );
        assert_eq!(
            parse_progress("9;4;2;80"),
            Some(Some(TerminalProgress::Error(Some(80))))
        );
        assert_eq!(
            parse_progress("9;4;2"),
            Some(Some(TerminalProgress::Error(None)))
        );
        assert_eq!(
            parse_progress("9;4;3"),
            Some(Some(TerminalProgress::Indeterminate))
        );
        assert_eq!(
            parse_progress("9;4;4;33"),
            Some(Some(TerminalProgress::Paused(Some(33))))
        );
        assert_eq!(parse_progress("9;4;9;10"), None);
        assert_eq!(parse_progress("9;hello"), None);
    }

    #[test]
    fn legacy_notifications_reject_progress_and_cwd_sequences() {
        assert_eq!(parse_legacy_notification("9;4"), None);
        assert_eq!(parse_legacy_notification("9;4;1;50"), None);
        assert_eq!(parse_legacy_notification("9;4;0"), None);
        assert_eq!(parse_legacy_notification("9;9"), None);
        assert_eq!(parse_legacy_notification("9;9;/tmp/project"), None);
        assert_eq!(
            parse_legacy_notification("9;build done"),
            Some(TerminalNotification {
                id: None,
                title: "Terminal".to_owned(),
                body: "build done".to_owned(),
                only_when_unfocused: true,
            })
        );
        assert_eq!(
            parse_legacy_notification("777;notify;Build;done;ok"),
            Some(TerminalNotification {
                id: None,
                title: "Build".to_owned(),
                body: "done;ok".to_owned(),
                only_when_unfocused: true,
            })
        );
    }

    #[test]
    fn cwd_parses_osc7_and_osc9_9() {
        assert_eq!(
            parse_cwd("7;file://host/Users/texas/My%20Project").as_deref(),
            Some("/Users/texas/My Project")
        );
        assert_eq!(parse_cwd("7;file://host/").as_deref(), Some("/"));
        assert_eq!(
            parse_cwd("9;9;/Users/texas/repo").as_deref(),
            Some("/Users/texas/repo")
        );
        assert_eq!(parse_cwd("9;9;C:\\repo").as_deref(), Some("C:\\repo"));
        assert_eq!(parse_cwd("9;9;"), None);
        assert_eq!(parse_cwd("9;9;relative/path"), None);
        assert_eq!(parse_cwd("9;not a cwd"), None);
    }

    #[test]
    fn shell_marks_cover_a_b_c_d() {
        assert_eq!(parse_shell_mark("133;A"), Some(ShellMark::PromptStart));
        assert_eq!(parse_shell_mark("133;B"), Some(ShellMark::InputStart));
        assert_eq!(parse_shell_mark("133;C"), Some(ShellMark::OutputStart));
        assert_eq!(
            parse_shell_mark("133;D;2"),
            Some(ShellMark::Finished(Some(2)))
        );
        assert_eq!(parse_shell_mark("133;D"), Some(ShellMark::Finished(None)));
        assert_eq!(parse_shell_mark("7;file:///x"), None);
    }

    #[test]
    fn kitty_osc99_assembles_chunks_base64_and_focus_policy() {
        let mut kitty = KittyNotifications::default();
        assert_eq!(kitty.feed("99;i=job1:d=0:p=title;Build"), None);
        assert_eq!(kitty.feed("99;i=job1:d=0:p=body:e=1;b2s"), None);
        let ready = kitty
            .feed("99;i=job1:d=1:p=body:o=always;!")
            .expect("completed notification");
        assert_eq!(
            ready,
            TerminalNotification {
                id: Some("job1".to_owned()),
                title: "Build".to_owned(),
                body: "ok!".to_owned(),
                only_when_unfocused: false,
            }
        );

        // Close removes an in-flight partial notification without emitting.
        assert_eq!(kitty.feed("99;i=tmp:d=0:p=title;Wait"), None);
        assert_eq!(kitty.feed("99;i=tmp:p=close;"), None);
        assert_eq!(kitty.feed("99;i=tmp:d=1:p=body;"), None);
    }

    #[test]
    fn kitty_osc99_bounds_in_flight_entries() {
        let mut kitty = KittyNotifications::default();
        for i in 0..(MAX_KITTY_IN_FLIGHT + 4) {
            assert_eq!(kitty.feed(&format!("99;i=n{i}:d=0:p=title;t{i}")), None);
        }
        assert_eq!(kitty.in_flight.len(), MAX_KITTY_IN_FLIGHT);
    }

    #[test]
    fn pointer_stack_handles_push_pop_fallbacks_aliases_and_reset() {
        let mut stack = PointerStack::default();
        assert_eq!(stack.apply("22;pointer"), Some(Cursor::Pointer));
        assert_eq!(stack.apply("22;>unknown,hand2"), Some(Cursor::Pointer));
        assert_eq!(stack.apply("22;>ew-resize"), Some(Cursor::EwResize));
        assert_eq!(stack.apply("22;<"), Some(Cursor::Pointer));
        assert_eq!(stack.apply("22;<"), Some(Cursor::Pointer));
        assert_eq!(stack.apply("22;<"), Some(Cursor::Auto));
        assert_eq!(stack.apply("22;sb_v_double_arrow"), Some(Cursor::NsResize));
        assert_eq!(stack.apply("22;"), Some(Cursor::Auto));
        assert_eq!(stack.apply("22;bogus"), None);
    }
}
