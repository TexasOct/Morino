use std::{cell::OnceCell, rc::Rc};

use nsh_core::prelude::*;

use crate::{ansi, markdown};

/// Immutable rendering request retained with the caller's prepared payload.
/// Clones share source identity and lazy preparation, never mounted selection.
#[derive(Clone)]
pub struct TextDocument(Rc<DocumentSource>);
impl PartialEq for TextDocument {
    fn eq(&self, other: &Self) -> bool {
        self.same_document(other)
    }
}
impl Eq for TextDocument {}

struct DocumentSource {
    key: String,
    source: SharedString,
    terminal: OnceCell<Option<ansi::Projection>>,
    markdown: OnceCell<markdown::PreparedMarkdown>,
    definitions: OnceCell<markdown::DocumentUpdates>,
    context: Option<TextDocument>,
    streaming: Option<Rc<markdown::StreamingMarkdown>>,
}
impl TextDocument {
    pub fn new(key: impl Into<String>, source: SharedString) -> Self {
        Self(Rc::new(DocumentSource {
            key: key.into(),
            source,
            terminal: OnceCell::new(),
            markdown: OnceCell::new(),
            definitions: OnceCell::new(),
            context: None,
            streaming: None,
        }))
    }
    /// Paint a source slice using its original message's definitions. Neither
    /// the context nor synthetic definition fragments enter exact Source Copy.
    pub fn new_fragment(
        key: impl Into<String>,
        source: SharedString,
        context: &TextDocument,
    ) -> Self {
        Self(Rc::new(DocumentSource {
            key: key.into(),
            source,
            terminal: OnceCell::new(),
            markdown: OnceCell::new(),
            definitions: OnceCell::new(),
            context: Some(context.clone()),
            streaming: None,
        }))
    }
    /// A section-owned cumulative Markdown request. `previous` must be the
    /// request for the immediately preceding source of the same section; the
    /// preparation itself stays lazy until rich Markdown is actually requested.
    pub fn new_streaming(
        key: impl Into<String>,
        source: SharedString,
        previous: Option<&TextDocument>,
    ) -> Self {
        let streaming = match previous.and_then(|previous| previous.0.streaming.clone()) {
            Some(previous) => previous.update(source.clone()),
            None => markdown::StreamingMarkdown::new(source.clone()),
        };
        Self(Rc::new(DocumentSource {
            key: key.into(),
            source,
            terminal: OnceCell::new(),
            markdown: OnceCell::new(),
            definitions: OnceCell::new(),
            context: None,
            streaming: Some(streaming),
        }))
    }
    pub fn key(&self) -> &str {
        &self.0.key
    }
    pub fn source(&self) -> &SharedString {
        &self.0.source
    }
    /// Compares retained requests, not mounted layout or selection caches.
    pub fn same_document(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
    /// Explicit Source Copy: exact immutable bytes, including Markdown and controls.
    /// Invoke from an NSH event/owner, where platform services are installed.
    pub fn copy_source(&self) {
        // 0.7 answers with the clipboard write; copying is still fire-and-forget.
        // The write happens before the answer is dropped.
        drop(set_clipboard_text(self.0.source.to_string()));
    }
    /// Whether the safe terminal projection is needed. Shares the same lazy
    /// preparation as rendering; callers need not rescan the source to route it.
    pub fn has_terminal_controls(&self) -> bool {
        self.terminal_projection().is_some()
    }
    pub(crate) fn terminal_projection(&self) -> Option<&ansi::Projection> {
        self.0
            .terminal
            .get_or_init(|| ansi::project(&self.0.source))
            .as_ref()
    }
    pub fn render_plain(&self) -> AnyElement {
        crate::retained_text::render_document(self)
    }
    /// Safe terminal display. ANSI colors take precedence over code/Markdown.
    pub fn render_terminal(&self) -> AnyElement {
        self.render_plain()
    }
    /// Prepared rich Markdown using native NSH default typography/theme.
    /// File/anchor routing is opt-in through the host; unsafe targets are copied.
    pub fn render_markdown(
        &self,
        file_host: Option<octarium_ui_kit::file_links::FileOpenHost>,
    ) -> AnyElement {
        if self.terminal_projection().is_some() {
            return self.render_terminal();
        }
        self.prepared_markdown()
            .render(self.key(), file_host)
            .into_element()
    }
    pub fn prepared_markdown(&self) -> &markdown::PreparedMarkdown {
        if let Some(streaming) = &self.0.streaming {
            return streaming.prepared_markdown();
        }
        self.0.markdown.get_or_init(|| {
            if let Some(context) = &self.0.context {
                let definitions = context
                    .0
                    .definitions
                    .get_or_init(|| markdown::DocumentUpdates::new(context.0.source.clone()));
                markdown::prepare_fragment(self.0.source.clone(), definitions)
            } else {
                markdown::prepare(self.0.source.clone())
            }
        })
    }
    /// Retained-preparation counters for a streaming section request. Plain
    /// requests created for fragments, code or terminal sources have none.
    pub fn streaming_stats(&self) -> Option<markdown::StreamingStats> {
        self.0.streaming.as_ref().map(|streaming| streaming.stats())
    }
    pub fn is_streaming(&self) -> bool {
        self.0.streaming.is_some()
    }
    pub fn settle(&self) {
        if let Some(streaming) = &self.0.streaming {
            streaming.settle();
        }
    }
}

#[cfg(test)]
mod tests {
    //! Retained request identity for immutable document payloads.
    use super::*;

    #[test]
    fn retained_request_clones_share_identity_but_new_requests_do_not() {
        let source: SharedString = "source with trailing  \n".into();
        let request = TextDocument::new("payload-1-0", source.clone());
        let retained = request.clone();
        assert!(request.same_document(&retained));
        assert_eq!(retained.key(), "payload-1-0");
        assert_eq!(retained.source(), &source);
        assert!(!request.same_document(&TextDocument::new("payload-1-0", source)));
    }

    #[test]
    fn terminal_routing_and_render_preparation_share_one_cached_projection() {
        let request = TextDocument::new("ansi", "\u{1b}[31mred\u{1b}[0m".into());
        assert!(request.0.terminal.get().is_none());
        assert!(request.has_terminal_controls());
        let prepared = request.terminal_projection().unwrap() as *const _;
        assert_eq!(
            request.clone().terminal_projection().unwrap() as *const _,
            prepared
        );
        assert!(request.has_terminal_controls());
        let plain = TextDocument::new("plain", "plain".into());
        assert!(!plain.has_terminal_controls());
        assert!(
            plain.0.terminal.get().is_some(),
            "negative result is cached too"
        );
    }

    #[test]
    fn huge_single_message_retains_complete_fence_source_and_late_reference_context() {
        use nsh_base::text_view::{Block, Inline};

        let code = "let value = \"中文\"; // [not-a-reference]\r\n".repeat(32_768);
        let source = format!("[label][target]\r\n\r\n```rust\r\n{code}```\r\n");
        let context_source =
            format!("{source}\r\n[target]: https://example.com/late-definition\r\n");
        assert!(source.len() > 1_000_000);
        let context = TextDocument::new("huge-context", context_source.clone().into());
        let fragment = TextDocument::new_fragment("huge-fragment", source.clone().into(), &context);
        let retained = fragment.clone();
        let prepared = fragment.prepared_markdown();
        assert!(std::ptr::eq(prepared, retained.prepared_markdown()));
        assert_eq!(fragment.source().as_ref(), source);
        assert_eq!(prepared.source().as_ref(), source);
        assert_eq!(context.source().as_ref(), context_source);
        let Block::Paragraph { content, .. } = &prepared.document().blocks[0] else {
            panic!("expected reference paragraph")
        };
        assert!(content.iter().any(|inline| matches!(inline,
            Inline::Link { url, .. } if url == "https://example.com/late-definition"
        )));
        let Block::CodeBlock(actual) = &prepared.document().blocks[1] else {
            panic!("expected one complete fenced block")
        };
        assert_eq!(
            actual.code.as_str(),
            code.replace("\r\n", "\n").trim_end_matches('\n')
        );
        // A new complete context is a different immutable request even if its
        // visible fragment is byte-identical. Definitions are never truncated.
        let changed_context = TextDocument::new(
            "huge-context",
            context_source
                .replace("late-definition", "new-definition")
                .into(),
        );
        let changed = TextDocument::new_fragment("huge-fragment", source.into(), &changed_context);
        assert!(!fragment.same_document(&changed));
        let Block::Paragraph { content, .. } = &changed.prepared_markdown().document().blocks[0]
        else {
            panic!("expected reference paragraph")
        };
        assert!(content.iter().any(|inline| matches!(inline,
            Inline::Link { url, .. } if url == "https://example.com/new-definition"
        )));
    }
}
