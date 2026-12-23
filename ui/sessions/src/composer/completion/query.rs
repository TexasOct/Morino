//! Exact UTF-16 completion token bounds (`/` slash command or `@` workspace
//! file mention) in one unchanged native snapshot.
use octarium_api::files::MAX_WORKSPACE_FILE_SEARCH_QUERY_BYTES;

use super::super::protocol::EditorSnapshot;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    Slash,
    FileMention,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Query {
    pub(super) trigger: Trigger,
    pub(super) start: usize,
    end: usize,
    pub(super) prefix: String,
}

fn byte_at(text: &str, utf16: usize) -> Option<usize> {
    let mut units = 0usize;
    for (byte, scalar) in text.char_indices() {
        if units == utf16 {
            return Some(byte);
        }
        units += scalar.len_utf16();
    }
    (units == utf16).then_some(text.len())
}

impl Query {
    pub(super) fn capture(snapshot: &EditorSnapshot) -> Option<Self> {
        if !snapshot.editable || !snapshot.selection.collapsed() {
            return None;
        }
        let end = byte_at(&snapshot.text, snapshot.selection.head)?;
        let before = &snapshot.text[..end];
        let start = before.rfind(char::is_whitespace).map_or(0, |at| {
            at + before[at..].chars().next().expect("whitespace").len_utf8()
        });
        // A token's suffix is not implicitly selected by a collapsed caret.
        if snapshot.text[end..]
            .chars()
            .next()
            .is_some_and(|c| !c.is_whitespace())
        {
            return None;
        }
        let token = &before[start..];
        if let Some(prefix) = token.strip_prefix('/') {
            if prefix.contains('/') || prefix.contains('@') {
                return None;
            }
            return Some(Self {
                trigger: Trigger::Slash,
                start,
                end,
                prefix: prefix.to_owned(),
            });
        }
        if let Some(prefix) = token.strip_prefix('@') {
            if prefix.contains('@') || prefix.len() > MAX_WORKSPACE_FILE_SEARCH_QUERY_BYTES {
                return None;
            }
            return Some(Self {
                trigger: Trigger::FileMention,
                start,
                end,
                prefix: prefix.to_owned(),
            });
        }
        None
    }

    pub(super) fn insert(
        &self,
        snapshot: &EditorSnapshot,
        command: &str,
    ) -> Option<(String, usize)> {
        if Self::capture(snapshot).as_ref() != Some(self) {
            return None;
        }
        let sigil = match self.trigger {
            Trigger::Slash => '/',
            Trigger::FileMention => '@',
        };
        let replacement = format!("{sigil}{command} ");
        let mut text = snapshot.text[..self.start].to_owned();
        text.push_str(&replacement);
        let caret = text.encode_utf16().count();
        text.push_str(&snapshot.text[self.end..]);
        Some((text, caret))
    }
}
