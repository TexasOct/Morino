//! Link only the rendered reading document. Copy and source identity stay exact.
use std::ops::Range;

use morino_ui_kit::file_links::{LinkTarget, classify_link, file_token};
use nsh_base::text_view::{Block, Document, Inline};

fn link(url: &str, label: Inline) -> Inline {
    Inline::Link {
        url: url.to_owned(),
        title: None,
        content: vec![label],
    }
}

fn text_links(text: &str) -> impl Iterator<Item = Inline> + '_ {
    let mut before = 0;
    let tokens = text.split_whitespace().filter_map(move |token| {
        let start = token.as_ptr() as usize - text.as_ptr() as usize;
        file_token(token).map(|range| start + range.start..start + range.end)
    });
    tokens.map(Some).chain([None]).flat_map(move |range| {
        let end = range.as_ref().map_or(text.len(), |range| range.start);
        let prefix = (before < end).then(|| Inline::text(&text[before..end]));
        let linked = range.map(|range| {
            before = range.end;
            let path = &text[range];
            link(path, Inline::text(path))
        });
        [prefix, linked].into_iter().flatten()
    })
}

pub(in crate::message::view) fn plain_file_links(text: &str) -> Document {
    Document::new(vec![Block::paragraph(
        text.split('\n')
            .enumerate()
            .flat_map(|(line, text)| {
                (line != 0)
                    .then_some(Inline::Break)
                    .into_iter()
                    .chain(text_links(text))
            })
            .collect(),
    )])
}

pub(in crate::message::view) fn link_files(document: &mut Document) {
    blocks(&mut document.blocks);
    for footnote in &mut document.footnotes {
        blocks(&mut footnote.children);
    }
}

fn blocks(nodes: &mut [Block]) {
    for block in nodes {
        match block {
            Block::Paragraph { content, .. } | Block::Heading { content, .. } => inlines(content),
            Block::Blockquote { children, .. } => blocks(children),
            Block::Details {
                summary, children, ..
            } => {
                inlines(summary);
                blocks(children);
            }
            Block::List { items, .. } => {
                for item in items {
                    blocks(&mut item.children);
                }
            }
            Block::Table(table) => {
                for cell in table.head.iter_mut().chain(table.rows.iter_mut().flatten()) {
                    inlines(&mut cell.content);
                }
            }
            Block::Custom(node) => {
                inlines(&mut node.content);
                blocks(&mut node.children);
            }
            _ => {}
        }
    }
}

fn code_path(code: &str) -> Option<Range<usize>> {
    let range = file_token(code)?;
    let raw = &code[range.clone()];
    // Inline code commonly holds command lines; whitespace is only admitted
    // when the matched token is an absolute path (whose filename may contain
    // spaces), never for a relative `cat src/a.rs`-style phrase.
    if raw.chars().any(char::is_whitespace) {
        match classify_link(raw) {
            LinkTarget::File(target) if target.path.is_absolute() => {}
            _ => return None,
        }
    }
    Some(range)
}

fn inlines(content: &mut Vec<Inline>) {
    *content = std::mem::take(content)
        .into_iter()
        .flat_map(|mut inline| {
            match &mut inline {
                // Markdown's explicit links are already actionable. Auto-link
                // only inline code that carries strict path evidence; plain
                // text stays prose and identifiers such as `console.log` do
                // not become files.
                Inline::Code { code } => {
                    if let Some(range) = code_path(code) {
                        let target = code[range].to_owned();
                        return vec![link(&target, Inline::Code { code: code.clone() })];
                    }
                }
                Inline::Strong { content }
                | Inline::Emphasis { content }
                | Inline::Strikethrough { content }
                | Inline::Underline { content }
                | Inline::Highlight { content, .. }
                | Inline::Superscript { content }
                | Inline::Subscript { content }
                | Inline::Small { content } => inlines(content),
                _ => {}
            }
            vec![inline]
        })
        .collect();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_prose_projects_links_without_eating_text_or_newlines() {
        let doc = plain_file_links(
            "See (/tmp/file.rs:3).
Then src/a.rs!",
        );
        let [Block::Paragraph { content, .. }] = &doc.blocks[..] else {
            panic!("expected paragraph")
        };
        assert_eq!(
            *content,
            vec![
                Inline::text("See ("),
                link("/tmp/file.rs:3", Inline::text("/tmp/file.rs:3")),
                Inline::text(")."),
                Inline::Break,
                Inline::text("Then "),
                link("src/a.rs", Inline::text("src/a.rs")),
                Inline::text("!"),
            ]
        );
    }

    #[test]
    fn chinese_prose_keeps_slashes_and_only_links_the_standalone_path() {
        let doc = plain_file_links(
            "优化files这里的按钮交互，文件/文件夹的操作需要注意，文件在同级。\n\
             另外新建文件/文件夹的时候参考图3，具体实现见 （目录/文件.rs:12）。",
        );
        let [Block::Paragraph { content, .. }] = &doc.blocks[..] else {
            panic!("expected paragraph")
        };
        assert_eq!(
            *content,
            vec![
                Inline::text("优化files这里的按钮交互，文件/文件夹的操作需要注意，文件在同级。"),
                Inline::Break,
                Inline::text("另外新建文件/文件夹的时候参考图3，具体实现见 （"),
                link("目录/文件.rs:12", Inline::text("目录/文件.rs:12")),
                Inline::text("）。"),
            ]
        );
    }

    #[test]
    fn rich_projection_preserves_existing_links_and_inline_code_labels() {
        let explicit = link("https://example.com", Inline::text("/tmp/example.rs"));
        let code = Inline::Code {
            code: "/tmp/my file.rs".into(),
        };
        let command = Inline::Code {
            code: "cat src/a.rs".into(),
        };
        let mut doc = Document::new(vec![Block::paragraph(vec![
            explicit.clone(),
            code.clone(),
            command.clone(),
        ])]);
        link_files(&mut doc);
        let [Block::Paragraph { content, .. }] = &doc.blocks[..] else {
            panic!("expected paragraph")
        };
        assert_eq!(
            *content,
            vec![explicit, link("/tmp/my file.rs", code), command]
        );
    }

    #[test]
    fn inline_code_requires_strict_path_evidence() {
        let code = Inline::Code {
            code: "console.log".into(),
        };
        let path = Inline::Code {
            code: "src/main.rs".into(),
        };
        let mut doc = Document::new(vec![Block::paragraph(vec![code.clone(), path.clone()])]);
        link_files(&mut doc);
        let [Block::Paragraph { content, .. }] = &doc.blocks[..] else {
            panic!("expected paragraph")
        };
        assert_eq!(*content, vec![code, link("src/main.rs", path)]);
    }
}
