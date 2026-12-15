//! Production section requests reuse closed Markdown blocks across cumulative append.
use std::cell::{Cell, RefCell};

use nsh_core::{ApproxTextEngine, Core, MountItem, Points, element::Root};

use super::*;

thread_local! {
    static SOURCES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static STEP: Cell<usize> = const { Cell::new(0) };
    static PREPARED: RefCell<Vec<(TextDocument, octarium_ui_text::markdown::StreamingStats)>> =
        const { RefCell::new(Vec::new()) };
}

#[component]
fn StreamingMarkdownSection() -> impl IntoElement {
    let first = SOURCES.with_borrow(|sources| sources[0].clone());
    let mut initial = row(812, 1, &first).sections[0].clone();
    initial.streaming = true;
    let section = signal(initial);
    let document = section_document(section.read_only(), computed(|| true));
    effect(move || {
        let document = document.get();
        document.prepared_markdown();
        let stats = document
            .streaming_stats()
            .expect("rich section documents are streaming requests");
        PREPARED.with_borrow_mut(|prepared| prepared.push((document, stats)));
    });
    view().child(
        nsh_base::button()
            .accessibility_label(Some("append".into()))
            .on_press(move || {
                let step = STEP.with(|step| {
                    let next = step.get() + 1;
                    step.set(next);
                    next
                });
                let source = SOURCES.with_borrow(|sources| sources[step].clone());
                section.update(|section| section.text = source.into());
            }),
    )
}

#[test]
fn streaming_sections_match_full_preparation_and_reuse_closed_blocks() {
    let sources = vec![
        "说明\n\n```rust\nlet a = 1;\n".to_owned(),
        "说明\n\n```rust\nlet a = 1;\nlet b = 2;\n```\n".to_owned(),
        "说明\n\n```rust\nlet a = 1;\nlet b = 2;\n```\n\n列表：\n\n- one\n- two\n\n> 引用\n> > 嵌套\n\n| a | b |\n|---|---|\n| 1 | 2 |\n".to_owned(),
        "说明\n\n```rust\nlet a = 1;\nlet b = 2;\n```\n\n列表：\n\n- one\n- two\n\n> 引用\n> > 嵌套\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n[guide][id]\n".to_owned(),
        "说明\n\n```rust\nlet a = 1;\nlet b = 2;\n```\n\n列表：\n\n- one\n- two\n\n> 引用\n> > 嵌套\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n[guide][id]\n\n[id]: https://example.com\n".to_owned(),
        "说明\n\n```rust\nlet a = 1;\nlet b = 2;\n```\n\n列表：\n\n- one\n- two\n\n> 引用\n> > 嵌套\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n[guide][id]\n\n[id]: https://example.com\n\n尾部\n".to_owned(),
    ];
    SOURCES.with_borrow_mut(|target| *target = sources.clone());
    STEP.with(|step| step.set(0));
    PREPARED.with_borrow_mut(Vec::clear);

    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(640.0), Points(720.0)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<StreamingMarkdownSection>(|| ()));
    let mut append = None;
    if let Some(batch) = core.commit() {
        for item in batch.items {
            if let MountItem::ViewProps { id, props } = item
                && let Some(label) = props.accessibility.label
                && label.as_ref() == "append"
            {
                append = Some(id);
            }
        }
    }
    let append = append.expect("append button");
    for _ in 1..sources.len() {
        assert!(core.component_event(
            append,
            nsh_core::EventKind::Press,
            &nsh_core::EventPayload::None
        ));
        core.commit();
    }

    let prepared = PREPARED.with(|prepared| prepared.take());
    assert_eq!(
        prepared.len(),
        sources.len(),
        "{:?}",
        prepared
            .iter()
            .map(|(document, _)| document.source().to_string())
            .collect::<Vec<_>>()
    );
    for ((document, _), source) in prepared.iter().zip(&sources) {
        let full = octarium_ui_text::markdown::prepare(source.clone().into());
        assert_eq!(document.source().as_ref(), source);
        assert_eq!(document.prepared_markdown().document(), full.document());
    }
    let stats: Vec<_> = prepared.iter().map(|(_, stats)| *stats).collect();
    assert_eq!(
        stats
            .iter()
            .map(|stats| stats.preparations)
            .collect::<Vec<_>>(),
        (1..=sources.len() as u64).collect::<Vec<_>>()
    );
    assert!(stats[2].reused_blocks > stats[1].reused_blocks, "{stats:?}");
    assert!(stats[3].reused_blocks > stats[2].reused_blocks, "{stats:?}");
    assert_eq!(stats[4].reused_blocks, stats[3].reused_blocks, "{stats:?}");
    assert!(stats[4].invalidations > stats[3].invalidations, "{stats:?}");
    assert!(stats[5].reused_blocks > stats[4].reused_blocks, "{stats:?}");
}
