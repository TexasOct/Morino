//! Hidden-input delta and IME composition state machine for the in-tree grid.

pub(super) const BACKSPACE: char = '\u{7f}';

/// Tracks what the hidden `input()` holds versus what was already forwarded to
/// the PTY so IME composition emits only committed text, once.
#[derive(Debug, Default)]
pub(super) struct SinkText {
    pub(super) sent: String,
    pub(super) composing: bool,
    pending: Option<String>,
    pub(super) clearing: bool,
}

impl SinkText {
    pub(super) fn changed(&mut self, text: &str) -> String {
        if self.composing {
            self.pending = Some(text.to_owned());
            return String::new();
        }
        self.commit(text)
    }

    pub(super) fn composed(&mut self, composing: bool) -> String {
        self.composing = composing;
        if composing {
            return String::new();
        }
        match self.pending.take() {
            Some(text) => self.commit(&text),
            None => String::new(),
        }
    }

    fn commit(&mut self, text: &str) -> String {
        if self.clearing && !text.starts_with(self.sent.as_str()) {
            self.clearing = false;
            text.clone_into(&mut self.sent);
            return String::new();
        }
        if text.len() < self.sent.len() && self.sent.starts_with(text) {
            let removed = self.sent[text.len()..].chars().count();
            text.clone_into(&mut self.sent);
            return std::iter::repeat_n(BACKSPACE, removed).collect();
        }
        let shared: usize = self
            .sent
            .chars()
            .zip(text.chars())
            .take_while(|(a, b)| a == b)
            .map(|(a, _)| a.len_utf8())
            .sum();
        let typed = text[shared..].to_owned();
        text.clone_into(&mut self.sent);
        typed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy)]
    enum Ev<'a> {
        Change(&'a str),
        Compose(bool),
    }

    fn run(events: &[Ev]) -> Vec<String> {
        let mut sink = SinkText::default();
        events
            .iter()
            .map(|e| match *e {
                Ev::Change(text) => sink.changed(text),
                Ev::Compose(active) => sink.composed(active),
            })
            .filter(|s| !s.is_empty())
            .collect()
    }

    #[test]
    fn typing_and_software_delete_emit_deltas() {
        assert_eq!(
            run(&[
                Ev::Change("a"),
                Ev::Change("ab"),
                Ev::Change("a"),
                Ev::Change("")
            ]),
            ["a", "b", "\u{7f}", "\u{7f}"]
        );
    }

    #[test]
    fn ime_composition_emits_only_its_commit_once() {
        assert_eq!(
            run(&[
                Ev::Change("$"),
                Ev::Compose(true),
                Ev::Change("$n"),
                Ev::Change("$ni"),
                Ev::Change("$你"),
                Ev::Compose(false),
            ]),
            ["$", "你"]
        );
        // Cancelled composition emits nothing.
        assert_eq!(
            run(&[
                Ev::Change("a"),
                Ev::Compose(true),
                Ev::Change("ani"),
                Ev::Change("a"),
                Ev::Compose(false),
            ]),
            ["a"]
        );
        // Commit reported before end outside the input text (macOS/GPUI).
        assert_eq!(
            run(&[
                Ev::Change("a"),
                Ev::Compose(true),
                Ev::Change("a你"),
                Ev::Compose(false),
            ]),
            ["a", "你"]
        );
    }

    #[test]
    fn clear_after_enter_ignores_the_input_reset() {
        let mut sink = SinkText::default();
        assert_eq!(sink.changed("ls"), "ls");
        sink.clearing = true;
        assert_eq!(sink.changed("lsa"), "a");
        assert_eq!(sink.changed("a"), "");
        assert_eq!(sink.changed(""), "\u{7f}");
    }
}
