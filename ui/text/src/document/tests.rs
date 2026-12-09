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
    let context_source = format!("{source}\r\n[target]: https://example.com/late-definition\r\n");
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
    let Block::Paragraph { content, .. } = &changed.prepared_markdown().document().blocks[0] else {
        panic!("expected reference paragraph")
    };
    assert!(content.iter().any(|inline| matches!(inline,
        Inline::Link { url, .. } if url == "https://example.com/new-definition"
    )));
}
