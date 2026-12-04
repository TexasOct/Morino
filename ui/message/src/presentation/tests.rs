//! Private cache invariants use borrowed domain inputs without a session host.
mod execution_state;
mod groups;
mod hooks;
mod live;
mod markers;
mod order;
mod sent_at;
mod source_duration;
mod stream_code;
mod stream_identity;
mod thinking;
mod tool_facts;
mod tool_outputs;

use std::{cell::Cell, collections::BTreeMap};

use serde_json::json;

use super::{DisplayBody, InformationKind, Presentation};
use crate::{
    domain::{
        ActivityItem, ConversationPhase, TimelineItem,
        session::message::{ContentBlock, MessageRole, NormalizedMessage},
    },
    transcript_input::{TranscriptRead, TranscriptRevision},
};

thread_local! {
    pub(super) static FINGERPRINT_CALLS: Cell<usize> = const { Cell::new(0) };
}

fn read<'a>(
    timeline: &'a [TimelineItem],
    activities: &'a BTreeMap<String, ActivityItem>,
) -> TranscriptRead<'a> {
    TranscriptRead {
        timeline,
        history_entries: &[],
        timeline_sequences: &[],
        suspended_streams: &[],
        live_messages: &[],
        streaming: None,
        streaming_hidden: false,
        phase: &ConversationPhase::Settled,
        activities,
        tool_timings: None,
        sources: TranscriptRevision::Canonical(0),
        stream: TranscriptRevision::NoStream,
        active: None,
        retained: None,
        completed: &[],
        work_started_at: None,
    }
}

#[test]
fn committed_matching_only_fingerprints_items_with_a_candidate_middle() {
    let item = |label: &str| {
        TimelineItem::Message(NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::Text(label.into())],
            json!({"payload": label.repeat(4096)}),
        ))
    };
    let (a, b, c) = (item("first"), item("second"), item("third"));
    let d = item("fourth");
    let activities = BTreeMap::new();
    let mut presentation = Presentation::default();
    let mut apply = |revision, timeline: &[TimelineItem]| {
        FINGERPRINT_CALLS.set(0);
        let mut input = read(timeline, &activities);
        input.sources = TranscriptRevision::Canonical(revision);
        presentation.update_read(input, |_, _| true);
        let keys: Vec<_> = presentation
            .committed
            .iter()
            .map(|item| item.atoms[0].row.key)
            .collect();
        (FINGERPRINT_CALLS.get(), keys)
    };

    let (initial_calls, initial_keys) = apply(0, &[a.clone(), b.clone()]);
    let (append_calls, appended_keys) = apply(1, &[a.clone(), b.clone(), c.clone()]);
    let (reorder_calls, reordered_keys) = apply(2, &[b.clone(), a.clone(), c.clone()]);
    let (duplicate_calls, duplicate_keys) = apply(3, &[a.clone(), a, d, c]);

    assert_eq!(appended_keys[..2], initial_keys);
    assert_eq!(
        reordered_keys,
        [appended_keys[1], appended_keys[0], appended_keys[2]]
    );
    assert!(!reordered_keys[..2].contains(&duplicate_keys[0]));
    assert!(!reordered_keys[..2].contains(&duplicate_keys[1]));
    assert_ne!(duplicate_keys[0], duplicate_keys[1]);
    assert_eq!(duplicate_keys[3], reordered_keys[2]);
    assert_eq!(
        (initial_calls, append_calls, reorder_calls, duplicate_calls),
        (0, 0, 4, 5)
    );
}

#[test]
fn unchanged_sources_reuse_cached_owners_across_revision_changes() {
    let message = NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Text("large source".repeat(8192))],
        json!({"retained": "raw bytes".repeat(8192)}),
    );
    let mut timeline = vec![TimelineItem::Message(message.clone())];
    let activities = BTreeMap::new();
    let mut presentation = Presentation::default();
    presentation.update_read(read(&timeline, &activities), |_, _| true);
    let cached = presentation.committed[0].value.clone();
    let key = presentation.rows[0].key;
    let TimelineItem::Message(projected) = &*cached else {
        panic!("message")
    };
    assert!(std::ptr::eq(&**projected, &*message));
    timeline.push(TimelineItem::Message(NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Text("new tail".into())],
        json!({}),
    )));
    let mut next = read(&timeline, &activities);
    next.sources = TranscriptRevision::Canonical(1);
    presentation.update_read(next, |_, _| true);
    assert!(std::sync::Arc::ptr_eq(
        &cached,
        &presentation.committed[0].value
    ));
    assert_eq!(presentation.rows[0].key, key);
    assert_eq!(
        super::fingerprint(&TimelineItem::Message(message.clone())),
        super::fingerprint(&TimelineItem::HistoryMessage(message))
    );
}

#[test]
fn committed_source_identity_adoption_retains_rows_but_not_a_stale_cached_source() {
    let message = NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Text("exact source".into())],
        json!({"role":"assistant","content":"exact source"}),
    );
    let activities = BTreeMap::new();
    let mut p = Presentation::default();
    p.update_read(
        read(&[TimelineItem::Message(message.clone())], &activities),
        |_, _| true,
    );
    let key = p.rows[0].key;
    let mut committed = message.clone();
    committed.source_entry_id = Some("first".into());
    let first = TimelineItem::HistoryMessage(committed.clone());
    assert_eq!(
        super::fingerprint(&TimelineItem::Message(message)),
        super::fingerprint(&first)
    );
    let timeline = [first];
    let mut next = read(&timeline, &activities);
    next.sources = TranscriptRevision::Canonical(1);
    p.update_read(next, |_, _| true);
    assert_eq!(p.rows[0].key, key);
    let TimelineItem::HistoryMessage(cached) = p.committed[0].value.as_ref() else {
        panic!("must adopt history source")
    };
    assert_eq!(cached.source_entry_id.as_deref(), Some("first"));
    committed.source_entry_id = Some("different".into());
    let timeline = [TimelineItem::HistoryMessage(committed)];
    let mut next = read(&timeline, &activities);
    next.sources = TranscriptRevision::Canonical(2);
    p.update_read(next, |_, _| true);
    assert_ne!(
        p.rows[0].key, key,
        "known different IDs cannot borrow reading state"
    );
}

#[test]
fn compaction_summary_has_stable_disclosure_and_preserves_full_text() {
    let summary = "## Context\n\nKeep every detail.\n\t中文 summary\n".repeat(30);
    let timeline = vec![
        TimelineItem::Message(NormalizedMessage::new(
            MessageRole::CompactionSummary,
            vec![ContentBlock::Text(summary.clone())],
            json!({"role":"compactionSummary", "summary":summary, "tokensBefore":8192}),
        )),
        TimelineItem::Notification {
            message: "Auto-compacted context during team run".into(),
            level: crate::domain::session::message::ExtensionNotificationLevel::Info,
        },
    ];
    let activities = BTreeMap::new();
    let mut presentation = Presentation::default();
    presentation.update_read(read(&timeline, &activities), |_, _| true);
    assert_eq!(presentation.rows.len(), 2);
    let key = presentation.rows[0].key;
    let DisplayBody::Information(info) = &presentation.rows[0].body else {
        panic!("summary must be informational");
    };
    assert_eq!(
        info.kind,
        InformationKind::Message(MessageRole::CompactionSummary)
    );
    assert!(info.kind.supports_disclosure());
    assert!(info.expandable);
    assert_eq!(info.sections[0].contents[0].text.as_ref(), summary);
    let DisplayBody::Information(notice) = &presentation.rows[1].body else {
        panic!("notification must remain informational");
    };
    assert!(notice.kind.supports_disclosure());
    assert!(notice.expandable);
    presentation.update_read(read(&timeline, &activities), |_, _| true);
    assert_eq!(presentation.rows[0].key, key);
}

#[test]
fn source_designation_withdrawal_invalidates_cached_execution() {
    let first = "```js\nactual();\n```\n";
    let mut timeline = vec![TimelineItem::Message(NormalizedMessage::new(
        MessageRole::Assistant,
        vec![
            ContentBlock::Text(first.into()),
            ContentBlock::ToolCall {
                id: "native".into(),
                name: "subagent".into(),
                arguments: json!({"workflow":true}).into(),
                argument_buffer: String::new(),
            },
            ContentBlock::Text("explanation".into()),
        ],
        json!({}),
    ))];
    let TimelineItem::Message(message) = &mut timeline[0] else {
        unreachable!()
    };
    message
        .execution_ranges
        .insert(0, std::iter::once(0..first.len()).collect());
    let activities = BTreeMap::new();
    let mut p = Presentation::default();
    p.update_read(read(&timeline, &activities), |_, _| true);
    assert_eq!(
        p.rows
            .iter()
            .filter(|row| matches!(&row.body,
                DisplayBody::Information(info) if info.kind == InformationKind::ExecutionCode
            ))
            .count(),
        1
    );
    let atom = p.committed[0].atoms[0].clone();
    let TimelineItem::Message(message) = &mut timeline[0] else {
        unreachable!()
    };
    message.blocks[2] = ContentBlock::Text("```js\nsecond();\n```".into());
    message.execution_ranges.clear();
    let folded = p.fold_execution(vec![atom], read(&timeline, &activities));
    assert!(
        matches!(folded[0].row.body, DisplayBody::Prose { .. }),
        "source withdrawal must invalidate cached designation even when the original row and calls are unchanged"
    );
}

#[test]
fn tool_timing_only_transition_preserves_source_and_format_cache() {
    use std::time::{Duration, Instant};

    use octarium_domain::session::activity::{ActivityTiming, ObservedToolTiming};
    let timeline = vec![TimelineItem::Message(NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::ToolCall {
            id: "timed".into(),
            name: "read".into(),
            arguments: json!({"path":"完整源.rs"}).into(),
            argument_buffer: String::new(),
        }],
        json!({}),
    ))];
    let activities = BTreeMap::new();
    let mut p = Presentation::default();
    p.update_read(read(&timeline, &activities), |_, _| true);
    let original = p.rows[0].clone();
    let formatted = p.formatted_atoms;
    assert!(matches!(&original.body, DisplayBody::Information(info) if info.timing.is_none()));
    let start = Instant::now();
    for timing in [
        ActivityTiming::Running { started_at: start },
        ActivityTiming::Running {
            started_at: start + Duration::from_secs(1),
        },
        ActivityTiming::Completed {
            elapsed: Duration::from_secs(7),
        },
    ] {
        let timings = BTreeMap::from([(
            "timed".into(),
            ObservedToolTiming {
                tool_name: "read".into(),
                timing,
            },
        )]);
        let mut input = read(&timeline, &activities);
        // Only a streaming conversation keeps an unclosed observation live;
        // the helper's default phase would freeze Running into Frozen.
        let streaming = ConversationPhase::Streaming;
        input.phase = &streaming;
        input.tool_timings = Some(&timings);
        assert!(p.tool_states_changed(input));
        assert!(p.update_read(input, |_, _| true));
        assert_eq!(p.rows[0].key, original.key);
        assert_eq!(p.rows[0].sources, original.sources);
        assert_eq!(p.formatted_atoms, formatted);
        let DisplayBody::Information(info) = &p.rows[0].body else {
            panic!()
        };
        let DisplayBody::Information(before) = &original.body else {
            panic!()
        };
        assert_eq!(info.sections, before.sections);
        assert_eq!(info.timing, Some(timing));
        assert!(!p.update_read(input, |_, _| true));
    }
}

#[test]
fn tool_timing_rejects_wrong_name_and_unknown_history_and_clears_removed_sidecar() {
    use octarium_domain::session::activity::{ActivityTiming, ObservedToolTiming};
    let timeline = vec![TimelineItem::Message(NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::ToolCall {
            id: "same".into(),
            name: "read".into(),
            arguments: json!({}).into(),
            argument_buffer: String::new(),
        }],
        json!({}),
    ))];
    let activities = BTreeMap::new();
    let mut p = Presentation::default();
    let timing = ActivityTiming::Completed {
        elapsed: std::time::Duration::from_secs(12),
    };
    let timings = BTreeMap::from([(
        "same".into(),
        ObservedToolTiming {
            tool_name: "bash".into(),
            timing,
        },
    )]);
    let mut input = read(&timeline, &activities);
    input.tool_timings = Some(&timings);
    p.update_read(input, |_, _| true);
    assert!(matches!(&p.rows[0].body, DisplayBody::Information(info) if info.timing.is_none()));
    let mut timings = timings.clone();
    timings.get_mut("same").unwrap().tool_name = "read".into();
    input.tool_timings = Some(&timings);
    p.update_read(input, |_, _| true);
    assert!(
        matches!(&p.rows[0].body, DisplayBody::Information(info) if info.timing == Some(timing))
    );
    input.tool_timings = None;
    p.update_read(input, |_, _| true);
    assert!(matches!(&p.rows[0].body, DisplayBody::Information(info) if info.timing.is_none()));
}

#[test]
fn ansi_diagnostic_preview_is_visible_but_prepared_source_stays_exact() {
    let source = "\x1b[2m时间\x1b[0m \x1b[31mERROR\x1b[0m detail";
    let timeline = vec![TimelineItem::Diagnostic {
        message: source.into(),
        origin: crate::domain::DiagnosticOrigin::Unspecified,
    }];
    let activities = BTreeMap::new();
    let mut presentation = Presentation::default();
    presentation.update_read(read(&timeline, &activities), |_, _| true);
    let DisplayBody::Information(info) = &presentation.rows[0].body else {
        panic!("diagnostic information row")
    };
    assert_eq!(info.summary.preview, "时间 ERROR detail");
    assert_eq!(info.sections[0].contents[0].text.as_ref(), source);
    assert_eq!(
        timeline[0],
        TimelineItem::Diagnostic {
            message: source.into(),
            origin: crate::domain::DiagnosticOrigin::Unspecified,
        }
    );
}
