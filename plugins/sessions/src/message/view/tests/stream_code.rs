//! Copy uses production source projection, including incomplete Markdown fences.
use std::{cell::RefCell, collections::BTreeMap, rc::Rc, sync::Arc};

use morino_domain::{
    ConversationPhase, TimelineItem,
    session::{
        message::{ContentBlock, NormalizedMessage},
        projection::StreamingMessage,
    },
};
use nsh_core::{
    ApproxTextEngine, Core, MountItem, Points, clipboard::ClipboardBackend, element::Root,
};

use super::*;
use crate::message::{
    input::{TranscriptRead, TranscriptRevision},
    presentation::Presentation,
};

#[derive(Clone, PartialEq, Props)]
struct StreamReplyProps {
    source: String,
    child: bool,
    history: bool,
}

#[component]
fn StreamReply(props: StreamReplyProps, _: Scope<NoEvent>) -> impl IntoElement {
    let activities = BTreeMap::new();
    let stream = StreamingMessage {
        blocks: BTreeMap::from([(0, ContentBlock::Text(props.source.clone()))]).into(),
        ..Default::default()
    };
    let timeline = [TimelineItem::HistoryMessage(NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Text(props.source)],
        serde_json::json!({}),
    ))];
    let mut p = Presentation::default();
    p.update_read(
        TranscriptRead::new(
            if props.history { &timeline } else { &[] },
            (!props.history).then_some(&stream),
            false,
            if props.history {
                &ConversationPhase::Settled
            } else {
                &ConversationPhase::Streaming
            },
            &activities,
            TranscriptRevision::Canonical(0),
            TranscriptRevision::Canonical(1),
            None,
            None,
            &[],
            None,
        ),
        |_, _| true,
    );
    let mut groups = ActivityGroups::default();
    groups.rebuild(&p.rows, |_| false);
    let rows = signal(super::compact_items::canonical_children(rows::project(
        771,
        &groups,
        &SessionLocale::new(Default::default()),
        None,
    )));
    let current = computed(move || rows.get());
    let disclosures = signal(HashMap::new());
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(Default::default()))),
        SignalEquals::Never,
    );
    view().flex_col().w_full().child(each(
        move || rows.get(),
        |row| row.id,
        move |row, _| {
            message_row(
                row,
                disclosures,
                current,
                if props.child {
                    RowStyle::Child
                } else {
                    RowStyle::Session
                },
                copy.read_only(),
            )
        },
    ))
}

#[test]
fn cumulative_stream_markdown_has_one_reply_copy_with_exact_source_at_every_stage() {
    let activities = BTreeMap::new();
    let mut p = Presentation::default();
    let mut source = String::new();
    for (revision, delta) in [
        "说明\n\n```rust\nlet a = 1;\n",
        "let b = 2;\n",
        "```\n",
        "\n后续正文",
    ]
    .into_iter()
    .enumerate()
    {
        source.push_str(delta);
        let stream = StreamingMessage {
            blocks: BTreeMap::from([(0, ContentBlock::Text(source.clone()))]).into(),
            ..Default::default()
        };
        let input = TranscriptRead::new(
            &[],
            Some(&stream),
            false,
            &ConversationPhase::Streaming,
            &activities,
            TranscriptRevision::Canonical(0),
            TranscriptRevision::Canonical(revision as u64),
            None,
            None,
            &[],
            None,
        );
        p.update_read(input, |_, _| true);
        assert_copy(&p, &source, false);
    }
    let timeline = [TimelineItem::HistoryMessage(NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Text(source.clone())],
        serde_json::json!({}),
    ))];
    p.update_read(
        TranscriptRead::new(
            &timeline,
            None,
            false,
            &ConversationPhase::Settled,
            &activities,
            TranscriptRevision::Canonical(1),
            TranscriptRevision::NoStream,
            None,
            None,
            &[],
            None,
        ),
        |_, _| true,
    );
    assert_copy(&p, &source, true);
}

fn assert_copy(p: &Presentation, source: &str, history: bool) {
    let mut groups = ActivityGroups::default();
    groups.rebuild(&p.rows, |_| false);
    assert_eq!(groups.headers.len(), 0);
    let projected = rows::project(771, &groups, &SessionLocale::new(Default::default()), None);
    assert!(projected[0].status.is_empty());
    let rows = super::compact_items::canonical_children(projected);
    for child in [false, true] {
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(640.0), Points(800.0)),
        );
        core.set_components(nsh_base::registry());
        let clipboard = Arc::new(nsh_core::clipboard::MemoryClipboard::default());
        core.set_clipboard(Some(clipboard.clone()));
        assert_eq!(rows[0].sections[0].text.as_ref(), source);
        let captured = source.to_owned();
        core.mount_root(&Root::new::<StreamReply>(move || StreamReplyProps {
            source: captured.clone(),
            child,
            history,
        }));
        let mut copies = Vec::new();
        if let Some(batch) = core.commit() {
            for item in batch.items {
                if let MountItem::ViewProps { id, props } = item
                    && let Some(label) = props.accessibility.label
                {
                    assert!(
                        !label.contains("operation")
                            && !label.contains("Input")
                            && !label.contains("Running"),
                        "no fabricated activity: {label}"
                    );
                    if label.as_ref() == "Copy reply" {
                        copies.push(id);
                    }
                }
            }
        }
        assert_eq!(
            copies.len(),
            usize::from(!child),
            "session owns one whole-reply Copy; child keeps its existing no-Copy policy"
        );
        if child {
            continue;
        }
        assert!(core.component_event(
            copies[0],
            nsh_core::EventKind::Press,
            &nsh_core::EventPayload::None
        ));
        core.commit();
        assert_eq!(clipboard.text().as_deref(), Some(source));
    }
}
