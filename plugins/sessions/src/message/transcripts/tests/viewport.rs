use std::collections::BTreeMap;

use morino_domain::{
    ConversationPhase,
    session::{history::CanonicalEntryKind, projection::StreamingMessage, provenance::StreamEpoch},
};

use super::*;
use crate::message::navigation::{MAX_VIEWPORT_ROWS, ViewportAnchor, ViewportSample};

fn committed(count: usize) -> (ServiceId, SessionSnapshot) {
    let (service, mut snapshot) = fixture(count);
    snapshot.conversation.history_entries = (0..count)
        .map(|i| {
            let mut meta = EntryMeta::without_raw(
                Some(format!("entry-{i}")),
                i.checked_sub(1).map(|i| format!("entry-{i}")),
                None,
            );
            meta.canonical_kind = CanonicalEntryKind::Message;
            meta
        })
        .collect();
    (service, snapshot)
}

fn sample(rows: &[TranscriptRow]) -> ViewportSample {
    ViewportSample {
        anchor: ViewportAnchor {
            row: rows[0].id,
            intra: 12.5,
        },
        visible: rows.iter().map(|r| r.id).collect(),
        following: true,
    }
}

fn entry_ids(capture: &CapturedViewport) -> Vec<&str> {
    capture
        .rows
        .iter()
        .map(|row| row.blocks[0].location.entry_id.as_ref())
        .collect()
}

#[test]
fn capture_uses_the_measured_rows_with_context_on_either_end() {
    let (service, snapshot) = committed(14);
    let mut owner = Transcripts::with_viewport_capture();
    let rows = owner.project(&service, &snapshot);
    for visible in [0_usize..2, 6..8, 12..14] {
        let start = visible.start;
        // One screen of context on each side, floored and capped per capture.
        let margin = (visible.len()).clamp(8, MAX_VIEWPORT_ROWS);
        let first = start.saturating_sub(margin);
        let last = (visible.end + margin).min(rows.len()) - 1;
        let capture = owner
            .capture_viewport(
                &snapshot.key,
                &crate::message::navigation::PublishedProjection::new(&rows),
                &sample(&rows[visible]),
            )
            .unwrap();
        assert_eq!(capture.anchor.entry_id.as_ref(), format!("entry-{start}"));
        assert_eq!(capture.anchor.block_index, 0);
        assert_eq!(capture.intra, 12.5);
        assert_eq!(
            entry_ids(&capture),
            (first..=last)
                .map(|i| format!("entry-{i}"))
                .collect::<Vec<_>>()
        );
    }
    let mut stale = sample(&rows[6..8]);
    stale.visible[1] = rows[8].id;
    assert!(
        owner
            .capture_viewport(
                &snapshot.key,
                &crate::message::navigation::PublishedProjection::new(&rows),
                &stale
            )
            .is_none()
    );
    stale = sample(&rows[6..8]);
    stale.anchor.row = rows[5].id;
    assert!(
        owner
            .capture_viewport(
                &snapshot.key,
                &crate::message::navigation::PublishedProjection::new(&rows),
                &stale
            )
            .is_none()
    );
    let previous = sample(&rows[6..8]);
    let mut invalid = previous.clone();
    invalid.anchor.intra = f32::NAN;
    assert!(
        owner
            .capture_viewport(
                &snapshot.key,
                &crate::message::navigation::PublishedProjection::new(&rows),
                &invalid
            )
            .is_none()
    );
    invalid.anchor.intra = 0.0;
    invalid.visible.clear();
    assert!(
        owner
            .capture_viewport(
                &snapshot.key,
                &crate::message::navigation::PublishedProjection::new(&rows),
                &invalid
            )
            .is_none()
    );
    // Even the same RowIds do not make a different projection the sampled one.
    let unrelated = Arc::new(rows.as_ref().clone());
    assert!(
        owner
            .capture_viewport(
                &snapshot.key,
                &crate::message::navigation::PublishedProjection::new(&unrelated),
                &previous
            )
            .is_none()
    );
    owner.release_history(&snapshot.key);
    let next = owner.project(&service, &snapshot);
    assert!(
        owner
            .capture_viewport(
                &snapshot.key,
                &crate::message::navigation::PublishedProjection::new(&next),
                &previous
            )
            .is_none()
    );
}

#[test]
fn capture_keeps_original_user_blocks_and_exact_assistant_block_positions() {
    let (service, mut snapshot) = committed(2);
    for item in &mut snapshot.conversation.timeline {
        let TimelineItem::HistoryMessage(message) = item else {
            unreachable!()
        };
        message.blocks = vec![
            ContentBlock::Text("first 雪\n".into()),
            ContentBlock::Text("second 🦀".into()),
        ];
    }
    let mut owner = Transcripts::with_viewport_capture();
    let rows = owner.project(&service, &snapshot);
    let capture = owner
        .capture_viewport(
            &snapshot.key,
            &crate::message::navigation::PublishedProjection::new(&rows),
            &sample(&rows),
        )
        .unwrap();
    assert_eq!(capture.rows.len(), 3);
    assert!(capture.rows[0].speaker == ProseSpeaker::User);
    assert_eq!(capture.rows[0].blocks[0].text.as_ref(), "first 雪\n");
    assert_eq!(capture.rows[0].blocks[1].text.as_ref(), "second 🦀");
    assert_eq!(capture.rows[0].blocks[1].location.block_index, 1);
    assert!(capture.rows[2].speaker == ProseSpeaker::Assistant);
    assert_eq!(
        capture.rows[2].blocks[0].location.entry_id.as_ref(),
        "entry-1"
    );
    assert_eq!(capture.rows[2].blocks[0].location.block_index, 1);

    // A metadata-only change can invalidate the excerpt without rekeying rows.
    snapshot.transcript.sources += 1;
    snapshot.conversation.history_entries[0].canonical_kind = CanonicalEntryKind::Unknown;
    let next = owner.project(&service, &snapshot);
    assert_eq!(next[0].id, rows[0].id);
    assert!(
        owner
            .capture_viewport(
                &snapshot.key,
                &crate::message::navigation::PublishedProjection::new(&next),
                &sample(&next)
            )
            .is_none()
    );
}

#[test]
fn unconfirmed_transformed_live_and_ambiguous_rows_cannot_anchor() {
    let (service, mut snapshot) = committed(5);
    snapshot.conversation.history_entries[0].canonical_kind = CanonicalEntryKind::Unknown;
    let duplicate = snapshot.conversation.history_entries[1].clone();
    snapshot.conversation.history_entries.push(duplicate);
    let item = &mut snapshot.conversation.timeline[2];
    let TimelineItem::HistoryMessage(message) = item else {
        unreachable!()
    };
    message.command = Some("/captured-display-label".into());
    let item = &mut snapshot.conversation.timeline[3];
    let TimelineItem::HistoryMessage(message) = item else {
        unreachable!()
    };
    *item = TimelineItem::Message(message.clone());
    snapshot.conversation.streaming = Some(StreamingMessage {
        message: Some(NormalizedMessage::new(
            MessageRole::Assistant,
            Vec::new(),
            json!({}),
        )),
        blocks: BTreeMap::from([(0, ContentBlock::Text("partial stream".into()))]).into(),
        ..Default::default()
    });
    let mut owner = Transcripts::with_viewport_capture();
    let rows = owner.project(&service, &snapshot);
    assert!(rows.len() >= 6);
    for row in rows[..4].iter().chain(&rows[5..]) {
        assert!(
            owner
                .capture_viewport(
                    &snapshot.key,
                    &crate::message::navigation::PublishedProjection::new(&rows),
                    &sample(std::slice::from_ref(row))
                )
                .is_none()
        );
    }
    let capture = owner
        .capture_viewport(
            &snapshot.key,
            &crate::message::navigation::PublishedProjection::new(&rows),
            &sample(&rows[4..5]),
        )
        .unwrap();
    assert_eq!(entry_ids(&capture), ["entry-4"]);
}

#[test]
fn a_stream_only_update_keeps_committed_prose_but_retires_the_old_measurement() {
    let (service, mut snapshot) = committed(2);
    let mut owner = Transcripts::with_viewport_capture();
    let before = owner.project(&service, &snapshot);
    let measured = sample(&before);
    let before_excerpt = owner
        .capture_viewport(
            &snapshot.key,
            &crate::message::navigation::PublishedProjection::new(&before),
            &measured,
        )
        .unwrap();
    let saved_entry = owner.projectors[&snapshot.key]
        .committed_entries
        .get_key_value("entry-0")
        .unwrap()
        .0
        .clone();
    snapshot.conversation.streaming = Some(StreamingMessage {
        blocks: BTreeMap::from([(0, ContentBlock::Text("unfinished".into()))]).into(),
        ..Default::default()
    });
    snapshot.conversation.phase = ConversationPhase::Streaming;
    snapshot.transcript.active = Some(StreamEpoch {
        epoch: 1,
        generation: Some(1),
        producer_message_id: Some("live-1".into()),
        role: MessageRole::Assistant,
        tool_call_id: None,
        tool_name: None,
        is_error: false,
    });
    snapshot.transcript.stream += 1;
    let after = owner.project(&service, &snapshot);
    assert!(after.len() > before.len());
    assert!(
        owner
            .capture_viewport(
                &snapshot.key,
                &crate::message::navigation::PublishedProjection::new(&before),
                &measured
            )
            .is_none()
    );
    let after_excerpt = owner
        .capture_viewport(
            &snapshot.key,
            &crate::message::navigation::PublishedProjection::new(&after),
            &sample(&after),
        )
        .unwrap();
    assert!(before_excerpt == after_excerpt);
    assert!(Arc::ptr_eq(&saved_entry, &after_excerpt.anchor.entry_id));
}

#[test]
fn excerpt_has_a_strict_viewport_count_and_utf8_budget() {
    let (service, mut snapshot) = committed(MAX_VIEWPORT_ROWS + 1);
    let mut owner = Transcripts::with_viewport_capture();
    let rows = owner.project(&service, &snapshot);
    assert!(
        owner
            .capture_viewport(
                &snapshot.key,
                &crate::message::navigation::PublishedProjection::new(&rows),
                &sample(&rows)
            )
            .is_none()
    );
    assert!(
        owner
            .capture_viewport(
                &snapshot.key,
                &crate::message::navigation::PublishedProjection::new(&rows),
                &sample(&rows[..MAX_VIEWPORT_ROWS])
            )
            .is_some()
    );

    // Three rows must exceed the capture budget; two must still fit.
    let size = 192 * 1024;
    for item in &mut snapshot.conversation.timeline[..3] {
        let TimelineItem::HistoryMessage(message) = item else {
            unreachable!()
        };
        message.blocks = vec![ContentBlock::Text("雪".repeat(size / 3))];
    }
    snapshot.transcript.sources += 1;
    let rows = owner.project(&service, &snapshot);
    assert!(
        owner
            .capture_viewport(
                &snapshot.key,
                &crate::message::navigation::PublishedProjection::new(&rows),
                &sample(&rows[..3])
            )
            .is_none()
    );
    let capture = owner
        .capture_viewport(
            &snapshot.key,
            &crate::message::navigation::PublishedProjection::new(&rows),
            &sample(&rows[1..3]),
        )
        .unwrap();
    assert_eq!(capture.anchor.entry_id.as_ref(), "entry-1");
    assert_eq!(capture.rows[0].blocks[0].text.len(), size);
    assert!(!entry_ids(&capture).contains(&"entry-0"));
}

#[test]
fn capture_keeps_a_screen_of_context_on_each_side_of_the_window() {
    let (service, snapshot) = committed(60);
    let mut owner = Transcripts::with_viewport_capture();
    let rows = owner.project(&service, &snapshot);
    let visible = 24_usize..44;
    let capture = owner
        .capture_viewport(
            &snapshot.key,
            &crate::message::navigation::PublishedProjection::new(&rows),
            &sample(&rows[visible.clone()]),
        )
        .unwrap();
    assert_eq!(capture.anchor.entry_id.as_ref(), "entry-24");
    assert_eq!(capture.intra, 12.5);
    assert_eq!(
        entry_ids(&capture),
        (4..=59).map(|i| format!("entry-{i}")).collect::<Vec<_>>(),
        "the window is cached with its own size as margin on both sides"
    );
}
