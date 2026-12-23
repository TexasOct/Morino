//! Mounted native text adapter. Documents retain source/preparation; NSH owns
//! selection, focus and measured block layout. Cumulative Markdown updates bind
//! to one TextView instead of recreating the whole native subtree on each token.
use nsh_base::{
    TextViewCodeAction, TextViewLinkPressEvent, TextViewLinks, text_view,
    text_view::{Block, CodeBlock, Document},
};
use nsh_core::prelude::*;
use octarium_ui_kit::file_links::FileOpenHost;

use crate::{TextDocument, markdown};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadingKind {
    Plain,
    Markdown,
    Code(Option<String>),
    Terminal,
}

/// Bind one keyed payload participant to immutable cumulative requests. Ordinary
/// rich updates change the native document property, not its owner. ANSI spans
/// use one selectable native Text paragraph and never execute terminal controls.
pub fn reading(
    key: impl Into<String>,
    request: impl Fn() -> TextDocument + 'static,
    kind: impl Fn() -> ReadingKind + 'static,
    host: Option<FileOpenHost>,
) -> AnyElement {
    let key = key.into();
    let request = computed(request);
    let kind = computed(kind);
    let plain = computed(move || {
        matches!(kind.get(), ReadingKind::Plain | ReadingKind::Terminal)
            || request.with(|request| request.terminal_projection().is_some())
    });
    let rich_key = key.clone();
    when(plain, move || {
        // A true ANSI style change requires a new span tree. Plain text
        // remains a bound Text node; neither path uses selected text to
        // reconstruct original-source identity.
        when(
            move || request.with(|request| request.terminal_projection().is_some()),
            move || dynamic(move || request.with(TextDocument::render_terminal)),
        )
        .otherwise({
            let key = key.clone();
            move || {
                text(move || request.with(|request| request.source().clone()))
                    .key(key.clone())
                    .selectable(true)
            }
        })
    })
    .otherwise(move || {
        let host = host.clone();
        text_view()
            .key(rich_key.clone())
            .document(move || {
                Some(request.with(|request| match kind.get() {
                    ReadingKind::Markdown => request.prepared_markdown().document().clone(),
                    ReadingKind::Code(language) => Document::new(vec![Block::CodeBlock(
                        CodeBlock::new(language, request.source().to_string()),
                    )]),
                    _ => Document::new(vec![Block::paragraph(vec![
                        nsh_base::text_view::Inline::text(request.source().to_string()),
                    ])]),
                }))
            })
            .selectable(true)
            .links(TextViewLinks::Report)
            .code_block_actions(vec![
                TextViewCodeAction::new("copy").with_label("Copy code"),
            ])
            .on_link_press(move |event: &TextViewLinkPressEvent| {
                markdown::native::activate_target(&event.url, host.as_ref())
            })
    })
    .into_element()
}
