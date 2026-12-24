//! Read-only projections of the retained input's local text, never a draft owner.
use std::{path::PathBuf, rc::Rc};

use nsh_base::{
    TextViewLinkPressEvent, TextViewLinks, text_view,
    text_view::{Block, CodeBlock, Document, TextViewStyles},
};
use nsh_core::{
    element::{Style, StyleRefinement},
    prelude::*,
};
use octarium_ui_kit::{
    file_links::FileOpenHost,
    style::{self, typography},
};
use octarium_ui_text::{TextDocument, ansi, markdown, native};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PreviewKind {
    Plain,
    Markdown,
    Code,
}

/// `language` is the accepted grammars' detection for this document; the Code
/// preview labels its block with it so NSH highlights that language.
pub(super) fn preview(
    local: Signal<String>,
    kind: Signal<PreviewKind>,
    language: Memo<Option<String>>,
    base: Rc<dyn Fn() -> Option<PathBuf>>,
) -> impl IntoElement {
    let sizes = use_context::<style::FontSizes>();
    let file_host = use_context::<FileOpenHost>();
    let file_size = move || sizes.and_then(|sizes| sizes.file.get());
    let plain_size = move || file_size().map_or(typography::UI.size, f32::from);
    let request = computed(move || TextDocument::new("file-preview", local.get().into()));
    when(
        move || kind.get() == PreviewKind::Markdown,
        move || {
            let file_host = file_host.clone();
            let base = base.clone();
            text_view()
                .document(move || {
                    Some(request.with(|request| request.prepared_markdown().document().clone()))
                })
                .selectable(true)
                .styles(markdown::file_reading_styles)
                .links(TextViewLinks::Report)
                .on_link_press(move |event: &TextViewLinkPressEvent| {
                    let host = file_host.clone().map(|mut host| {
                        host.base = base();
                        host
                    });
                    markdown::activate_link(&event.url, host.as_ref());
                })
        },
    )
    .otherwise(move || {
        when(
            move || {
                kind.get() == PreviewKind::Code
                    && request.with(|request| ansi::project(request.source()).is_none())
            },
            move || {
                text_view()
                    .styles(move || TextViewStyles {
                        code_block_code: file_size().map(|size| {
                            Style::from(
                                StyleRefinement::default()
                                    .text_size(px(f32::from(size)))
                                    .line_height(px(f32::from(size) * 1.6)),
                            )
                            .into()
                        }),
                        ..Default::default()
                    })
                    .document(move || {
                        Some(request.with(|request| {
                            Document::new(vec![Block::CodeBlock(CodeBlock::new(
                                language.get(),
                                request.source().to_string(),
                            ))])
                        }))
                    })
                    .selectable(true)
                    .links(TextViewLinks::Report)
                // No code actions: the built-in copy action shows a success
                // check after a void clipboard submission, not a write receipt.
            },
        )
        .otherwise(move || {
            view()
                .text_size(move || px(plain_size()))
                .line_height(move || {
                    px(plain_size() * (typography::UI.line_height / typography::UI.size))
                })
                .child(native::reading(
                    "file-preview-literal",
                    move || request.get(),
                    || native::ReadingKind::Plain,
                    None,
                ))
        })
    })
}
