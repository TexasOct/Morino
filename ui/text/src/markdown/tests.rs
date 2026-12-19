//! Source-level semantic assertions, including native document preparation.
use super::*;
use crate::prose::has_markdown_structure;

#[test]
fn markdown_code_and_table_have_external_spacing() {
    use nsh_base::text_view::text_view;
    use nsh_core::{ApproxTextEngine, Core, MountItem, Points, Size, element::Root, prelude::*};
    use octarium_ui_kit::style::space;
    use std::collections::HashMap;

    const SOURCE: &str =
        "Before\n\n```\nSample code\n```\n\n| Header |\n| --- |\n| Table value |\n\nAfter";

    #[component]
    fn Preview() -> impl IntoElement {
        text_view()
            .document(Some(prepare(SOURCE.into()).document().clone()))
            .styles(file_reading_styles())
    }

    let mut core = Core::new(ApproxTextEngine, Size::new(Points(400.0), Points(600.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<Preview>(|| ()));
    let mut frames = HashMap::new();
    let mut parents = HashMap::new();
    let mut texts = HashMap::new();
    for item in core.commit().unwrap().items {
        match item {
            MountItem::Frame { id, frame } => {
                frames.insert(id, frame);
            }
            MountItem::Insert { parent, child, .. } => {
                parents.insert(child, parent);
            }
            MountItem::Text { id, text, .. } => {
                texts.insert(text.text.clone(), id);
            }
            _ => {}
        }
    }
    let path = |text: &str| {
        let mut ids = vec![texts[text]];
        while let Some(parent) = parents.get(ids.last().unwrap()) {
            ids.push(*parent);
        }
        ids.reverse();
        ids
    };
    let prose = path("After");
    for marker in ["Sample code", "Table value"] {
        let block = path(marker);
        let common = prose.iter().zip(&block).take_while(|(a, b)| a == b).count();
        let row = frames[&block[common]];
        let content = frames[&block[common + 1]];
        assert!(content.origin.y.0 >= space::SM, "{marker}: top margin");
        assert!(
            row.size.height.0 - content.origin.y.0 - content.size.height.0 >= space::SM,
            "{marker}: bottom margin"
        );
    }
}

#[test]
fn native_alert_first_paragraph_keeps_canonical_reference_compensation() {
    use nsh_base::text_view::{Alert, Block, Inline};

    let definitions = "\n\n[ab]: https://compact.example\n[a b]: https://spaced.example\n[a b]: https://later.example";
    for marker in ["[!NOTE]", "[!NOTE]  ", "[!NOTE]\\", "[!note]"] {
        for body in [
            "See [guide][a b].",
            "See [guide][a b]. <b>raw</b> [plain]",
            "[guide][a b]",
        ] {
            for newline in ["\n", "\r\n"] {
                let source =
                    format!("> {marker}\n> {body}{definitions}\n[plain]: https://plain.example")
                        .replace('\n', newline);
                let prepared = prepare(source.clone().into());
                assert_eq!(prepared.source().as_ref(), source.as_str());
                let Block::Blockquote { children, alert } = &prepared.document().blocks[0] else {
                    panic!("expected native alert for {source:?}");
                };
                assert_eq!(*alert, Some(Alert::Note));
                let Block::Paragraph { content, .. } = &children[0] else {
                    panic!("expected compensated alert body");
                };
                assert!(
                    content.iter().any(|inline| matches!(inline,
                        Inline::Link { url, content, .. }
                        if url == "https://spaced.example"
                            && content.iter().map(Inline::plain_text).collect::<String>() == "guide"
                    )),
                    "{source:?}: {content:?}"
                );
                let control = prepare(
                    format!("> {body}{definitions}\n[plain]: https://plain.example")
                        .replace('\n', newline)
                        .into(),
                );
                let Block::Blockquote {
                    children: expected,
                    alert: None,
                } = &control.document().blocks[0]
                else {
                    panic!("expected ordinary quote control");
                };
                assert_eq!(children, expected, "marker-free body differs: {source:?}");
                assert!(!prepared.document().plain_text().contains("[!"));
                let expected_display = body
                    .replace("[guide][a b]", "guide")
                    .replace("[plain]", "plain");
                assert_eq!(prepared.document().plain_text(), expected_display);
                if body.contains("[plain]") {
                    assert!(content.iter().any(|inline| matches!(inline,
                        Inline::Link { url, .. } if url == "https://plain.example"
                    )));
                }
                let range = prepared
                    .mapped_source_range(2, if body.starts_with("See ") { 4..9 } else { 0..5 })
                    .unwrap();
                if body == "[guide][a b]" {
                    // A complete display block intentionally preserves its
                    // entire source envelope, including the alert marker.
                    assert_eq!(
                        &source[range],
                        &source[2..2 + marker.len() + newline.len() + 2 + body.len()]
                    );
                } else {
                    assert_eq!(&source[range], "[guide][a b]");
                }
            }
        }
    }
}

#[test]
fn native_normalized_literal_display_maps_to_original_bytes() {
    for (source, display, tail, newline) in [
        (
            "x <b\r\n id=x>z</b> tail",
            "x <b\n id=x>z</b> tail",
            18..22,
            4..6,
        ),
        (
            "x <b\n id=x>z</b> tail",
            "x <b\n id=x>z</b> tail",
            17..21,
            4..5,
        ),
        (
            "x <b\r id=x>z</b> tail",
            "x <b\n id=x>z</b> tail",
            17..21,
            4..5,
        ),
        (
            "é <b\r\n id=x>z</b> tail",
            "é <b\n id=x>z</b> tail",
            19..23,
            5..7,
        ),
    ] {
        let prepared = prepare(source.to_owned().into());
        assert_eq!(prepared.source().as_ref(), source);
        assert_eq!(prepared.document().plain_text(), display);
        let offset = if source.starts_with('é') { 1 } else { 0 };
        assert_eq!(
            prepared.mapped_source_range(0, 17 + offset..21 + offset),
            Some(tail.clone())
        );
        assert_eq!(&source[tail], "tail");
        assert_eq!(
            prepared.mapped_source_range(0, 4 + offset..5 + offset),
            Some(newline.clone())
        );
        assert_eq!(
            prepared.mapped_source_range(0, 3 + offset..6 + offset),
            Some(3 + offset..newline.end + 1)
        );
        assert_eq!(
            prepared.mapped_source_range(0, 0..display.len()),
            Some(0..source.len())
        );
        if offset == 1 {
            assert_eq!(prepared.mapped_source_range(0, 0..2), Some(0..2));
            assert_eq!(prepared.mapped_source_range(0, 1..2), None);
        }
    }
}

#[test]
fn native_crlf_reference_block_keeps_original_block_start() {
    let source = "intro\r\n\r\n[r]\r\n\r\n[r]: https://example.com\r\n";
    let prepared = prepare(source.to_owned().into());
    assert_eq!(prepared.source().as_ref(), source);
    assert_eq!(prepared.document().plain_text(), "intro\n\nr");
    assert_eq!(prepared.mapped_source_range(9, 0..1), Some(9..12));
    assert_eq!(prepared.mapped_source_range(7, 0..1), None);
}

#[test]
fn inline_and_block_markdown_route_to_rich_output() {
    for source in [
        "plain `inline` code",
        "**bold**",
        "_emphasis_",
        "~~strike~~",
        "[file](docs/README.md)",
        "<https://example.com>",
        "# Heading",
        "12) ordered",
        "> quote",
        "~~~rs\ncode\n~~~",
        "|a|b|\n|-|-|",
        "a | b\n--- | ---\nx | y",
        "Title\n-----",
        "[guide]\n\n[guide]: /tmp/guide.md",
        "<person@example.com>",
        "www.example.com",
        "---",
    ] {
        assert!(has_markdown_structure(source), "{source}");
    }
    assert!(!has_markdown_structure("ordinary 中文 prose"));
}

#[test]
fn link_classification_allows_only_web_and_mail_as_external() {
    use octarium_ui_kit::file_links::{LinkTarget, classify_link};
    for target in [
        "https://example.com/a",
        "HTTP://example.com",
        "mailto:person@example.com",
    ] {
        assert!(
            matches!(classify_link(target), LinkTarget::External(_)),
            "{target}"
        );
    }
    for target in [
        "docs/README.md",
        "/tmp/a.md",
        "../a",
        "file:///tmp/a",
        "README.md",
    ] {
        assert!(
            matches!(classify_link(target), LinkTarget::File(_)),
            "{target}"
        );
    }
    assert!(matches!(
        classify_link("#anchor"),
        LinkTarget::Anchor(fragment) if fragment == "anchor"
    ));
    for target in [
        "javascript:alert(1)",
        "data:text/html,hello",
        "vscode:foo",
        "https:///missing-host",
        "https://example.com\\evil",
        "https://user@example.com",
        " https://example.com",
        "https://example.com\n",
        "mailto:",
        "www.example.com",
        "whatever",
    ] {
        assert_eq!(classify_link(target), LinkTarget::Copy, "{target}");
    }
}

#[test]
fn markdown_images_and_image_references_emit_native_image_inlines() {
    use nsh_base::text_view::{Block, Inline};

    let inline = prepare("Look:\n\n![demo chart](assets/chart.png \"Demo\")".into());
    let Block::Paragraph { content, .. } = &inline.document().blocks[1] else {
        panic!("expected paragraph");
    };
    assert!(matches!(
        &content[0],
        Inline::Image(image)
        if image.src == "assets/chart.png"
            && image.alt == "demo chart"
            && image.title.as_deref() == Some("Demo")
    ));

    let reference = prepare("![ref chart][c]\n\n[c]: /daemon/out/chart.png".into());
    let Block::Paragraph { content, .. } = &reference.document().blocks[0] else {
        panic!("expected paragraph");
    };
    assert!(matches!(
        &content[0],
        Inline::Image(image)
        if image.src == "/daemon/out/chart.png" && image.alt == "ref chart"
    ));
}

#[test]
fn data_image_uri_and_external_url_policies_stay_bounded() {
    let valid = decode_data_image_uri("data:image/png;base64,iVBORw0KGgo=", "tiny")
        .expect("data uri")
        .expect("valid base64");
    assert_eq!(valid.mime(), "image/png");
    assert_eq!(valid.label(), "tiny");

    assert!(decode_data_image_uri("assets/chart.png", "local").is_none());
    assert!(
        decode_data_image_uri("data:text/plain;base64,SGk=", "text")
            .unwrap()
            .is_err()
    );
    assert!(
        decode_data_image_uri("data:image/svg+xml,<svg/>", "svg")
            .unwrap()
            .is_err()
    );

    assert!(is_external_image_url("https://example.com/a.png"));
    assert!(is_external_image_url("http://example.com/a.png"));
    assert!(!is_external_image_url("assets/a.png"));
    assert!(!is_external_image_url("file:///daemon/a.png"));
}

#[test]
fn image_source_host_deduplicates_fetches_and_isolates_scopes() {
    use nsh_core::{MountItem, element::Root, prelude::*};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    static CALLS: AtomicUsize = AtomicUsize::new(0);

    #[component]
    fn HostProbe() -> impl IntoElement {
        let scope = std::rc::Rc::new(std::cell::RefCell::new(SharedString::from("daemon-a:ws-1")));
        let scope_for_fn = scope.clone();
        let host = ImageSourceHost::with_dynamic_scope(
            "daemon-a:ws-1",
            std::rc::Rc::new(move || scope_for_fn.borrow().clone()),
            std::rc::Rc::new(move |src, alt| {
                let src = src.to_owned();
                let alt = alt.to_owned();
                Box::pin(async move {
                    CALLS.fetch_add(1, Ordering::SeqCst);
                    Ok(crate::image::ImageRequest::new(
                        Arc::from(vec![1_u8; 8]),
                        "image/png",
                        format!("{alt}:{src}"),
                    ))
                })
            }),
        );
        let s1 = signal_with(None, SignalEquals::Never);
        let s2 = signal_with(None, SignalEquals::Never);
        host.request_cached("assets/demo.png", "demo", s1);
        host.request_cached("assets/demo.png", "demo", s2);

        let verify_host = host.clone();
        let verify_scope = scope.clone();
        view()
            .child(
                nsh_base::button()
                    .accessibility_label(Some("check-cache".into()))
                    .on_press(move || {
                        assert_eq!(
                            verify_host
                                .cached_request("assets/demo.png", "demo")
                                .unwrap()
                                .bytes()
                                .as_ref(),
                            &[1_u8; 8]
                        );
                        *verify_scope.borrow_mut() = SharedString::from("daemon-b:ws-2");
                        assert!(
                            verify_host
                                .cached_request("assets/demo.png", "demo")
                                .is_none()
                        );
                    }),
            )
            .into_element()
    }

    let before = CALLS.load(Ordering::SeqCst);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let _guard = runtime.enter();
    let mut core = nsh_core::Core::new(
        nsh_core::ApproxTextEngine,
        nsh_core::Size::new(Points(400.0), Points(400.0)),
    );
    core.set_components(nsh_base::registry());
    core.set_task_runtime(runtime.handle().clone());
    core.mount_root(&Root::new::<HostProbe>(|| ()));
    let mut button_id = None;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while std::time::Instant::now() < deadline {
        core.run_component_tasks();
        if let Some(batch) = core.commit() {
            for item in batch.items {
                match item {
                    MountItem::ViewProps { id, props }
                        if props.accessibility.label.as_deref() == Some("check-cache") =>
                    {
                        button_id = Some(id);
                    }
                    MountItem::AccessibilityLabel {
                        id,
                        label: Some(label),
                    } if label.as_ref() == "check-cache" => {
                        button_id = Some(id);
                    }
                    _ => {}
                }
            }
        }
        if CALLS.load(Ordering::SeqCst) - before == 1 && button_id.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(CALLS.load(Ordering::SeqCst) - before, 1);
    assert!(core.component_event(
        button_id.expect("check-cache button"),
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    let _ = core.commit();
}

#[test]
fn plain_markdown_without_mapped_blocks_omits_source_offsets_table() {
    let source = "Just a **bold** paragraph.\n\n```rust\nfn main() {}\n```\n";
    let prepared = prepare(source.into());
    assert!(!prepared.has_offsets());
    assert_eq!(prepared.mapped_source_range(0, 0..4), None);

    let mapped = prepare("<b>raw</b>".into());
    assert!(mapped.has_offsets());
    assert_eq!(mapped.mapped_source_range(0, 0..3), Some(0..3));
}

#[test]
fn activation_resolves_relative_files_against_the_host_base() {
    use std::{cell::RefCell, path::PathBuf, rc::Rc};

    use octarium_ui_kit::file_links::FileOpenHost;

    let opened = Rc::new(RefCell::new(Vec::<PathBuf>::new()));
    let record = opened.clone();
    let host = FileOpenHost {
        label: "files".into(),
        anchor: None,
        base: Some("docs".into()),
        open: Rc::new(move |target| {
            record.borrow_mut().push(target.path.clone());
            true
        }),
    };
    crate::markdown::activate_link("../README.md#L3", Some(&host));
    assert_eq!(opened.borrow().as_slice(), [PathBuf::from("README.md")]);
    crate::markdown::activate_link("guide.md", Some(&host));
    assert_eq!(
        opened.borrow().as_slice(),
        [PathBuf::from("README.md"), PathBuf::from("docs/guide.md")]
    );
}
