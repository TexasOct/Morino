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
