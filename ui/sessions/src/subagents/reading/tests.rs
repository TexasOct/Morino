use octarium_domain::session::{
    history::{EntryMeta, HistoryBatch, SessionEntry, SessionEntryKind},
    message::{ContentBlock, MessageRole, NormalizedMessage},
};
use serde_json::json;

use super::*;

fn inspection(sequence: u64) -> ObservationInspection {
    let history = json!({"version":1,"sessionId":"child","leafId":"active","entries":[], 
        "truncated":{"earlier":false,"oversizedRecords":0,"malformedRecords":0,"partialRecords":0}});
    let raw = json!({
        "kind":"octarium.subagents.inspect-reply","version":1,"requestId":"request","revision":sequence,
        "target":{"ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run","nodeId":"node","epoch":"epoch"},
        "fields":{"task":"absent","transcript":"available","output":"absent"},
        "truncated":{"task":false,"messages":0,"finalOutput":false,"transcript":false},
        "history":history,
        "stream":{"attempt":"attempt","sequence":sequence,"sessionId":"child","messages":[
            {"key":"live","role":"assistant","kind":"text","text":"same text","phase":"streaming"}]}
    });
    let entry = |id: &str, parent: Option<&str>, text: &str| SessionEntry {
        meta: EntryMeta::new(
            Some(id.into()),
            parent.map(str::to_owned),
            None,
            json!({"id":id}),
        ),
        kind: SessionEntryKind::Message(NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::Text(text.into())],
            json!({"role":"assistant"}),
        )),
    };
    let mut reply: octarium_domain::session::subagents::observation::ObservationInspectReply =
        serde_json::from_value(raw.clone()).unwrap();
    reply.stream.as_mut().unwrap().messages[0].normalized = Some(Box::new(
        octarium_domain::session::subagents::ChildMessageEvidence {
            message: NormalizedMessage::new(
                MessageRole::Assistant,
                vec![ContentBlock::Text("same text".into())],
                json!({"role":"assistant"}),
            ),
            execution: vec![],
            append_message: true,
        },
    ));
    ObservationInspection {
        reply,
        history: Some(HistoryBatch {
            entries: vec![
                entry("root", None, "root"),
                entry("active", Some("root"), "same text"),
                entry("sibling", Some("root"), "must not appear"),
            ],
            leaf_id: Some("active".into()),
            usage: None,
            hooks: vec![],
            hook_retention: None,
        }),
        source: raw.to_string(),
    }
}

#[test]
fn canonical_child_user_send_time_reaches_shared_rows_without_tagging_live_tail() {
    let mut input = inspection(1);
    let entry = &mut input.history.as_mut().unwrap().entries[0];
    entry.meta.timestamp = Some("2026-11-12T23:05:00Z".into());
    let SessionEntryKind::Message(message) = &mut entry.kind else {
        unreachable!()
    };
    message.role = MessageRole::User;
    let mut reader = Reader::default();
    assert!(reader.adopt(&input));
    let reading = reader.reading().unwrap();
    assert_eq!(
        reading.rows[0].sent_at,
        octarium_i18n::format::SentAt::parse("2026-11-12T23:05:00Z")
    );
    assert!(reading.rows[1..].iter().all(|row| row.sent_at.is_none()));
}

#[test]
fn canonical_active_ancestry_plus_live_tail_do_not_text_deduplicate() {
    let mut reader = Reader::default();
    assert!(reader.adopt(&inspection(1)));
    let reading = reader.reading().unwrap();
    assert!(matches!(
        reading.status,
        ReadingStatus::Canonical {
            ancestry: 2,
            tail: 1
        }
    ));
    assert_eq!(
        reading.rows.len(),
        3,
        "all prose remains outside work groups"
    );
    assert!(reading.rows.iter().all(|row| row.children.is_empty()));
    let contents: Vec<_> = reading
        .rows
        .iter()
        .flat_map(|row| row.sections.iter().map(|section| section.text.as_ref()))
        .collect();
    assert_eq!(
        contents.iter().filter(|text| **text == "same text").count(),
        2
    );
    assert!(!contents.iter().any(|text| text.contains("must not appear")));
}

#[test]
fn refresh_retains_source_keys_and_identical_current_reply_settles_carried_reading() {
    let mut reader = Reader::default();
    let inspection = inspection(1);
    reader.adopt(&inspection);
    let before = reader.reading().unwrap();
    let keys: Vec<_> = before.rows.iter().map(|row| row.id).collect();
    assert!(reader.mark_refreshing());
    assert!(reader.reading().unwrap().last_good);
    assert!(!reader.mark_refreshing());
    assert!(reader.settle());
    let after = reader.reading().unwrap();
    assert!(!after.last_good);
    assert_eq!(
        keys,
        after.rows.iter().map(|row| row.id).collect::<Vec<_>>()
    );
    assert!(Arc::ptr_eq(&before.rows, &after.rows));
    assert!(!reader.settle());
    let mut replacement = Reader::default();
    replacement.adopt(&inspection);
    assert_ne!(
        keys,
        replacement
            .reading()
            .unwrap()
            .rows
            .iter()
            .map(|row| row.id)
            .collect::<Vec<_>>()
    );
}

#[test]
fn shared_locale_change_invalidates_each_reading_once_without_rotating_keys() {
    let locale = SessionLocale::new(SupportedLocale::EnUs);
    let mut first = Reader::with_locale(locale.clone());
    let mut second = Reader::with_locale(locale.clone());
    let input = inspection(1);
    first.adopt(&input);
    second.adopt(&input);
    first.mark_refreshing();
    let before = [first.reading().unwrap(), second.reading().unwrap()];
    locale.set_locale(SupportedLocale::ZhCn);
    for (reader, before) in [&mut first, &mut second].into_iter().zip(before) {
        assert!(reader.set_locale(SupportedLocale::ZhCn));
        let after = reader.reading().unwrap();
        assert!(!Arc::ptr_eq(&before.rows, &after.rows));
        assert_eq!(before.status, after.status);
        assert_eq!(before.last_good, after.last_good);
        assert_eq!(
            before.rows.iter().map(|r| r.id).collect::<Vec<_>>(),
            after.rows.iter().map(|r| r.id).collect::<Vec<_>>()
        );
        assert_eq!(reader.row_projections, 2);
        assert!(!reader.set_locale(SupportedLocale::ZhCn));
        assert_eq!(reader.row_projections, 2);
    }
}

#[test]
fn a_shared_formatter_switch_back_cannot_skip_local_invalidation() {
    let locale = SessionLocale::new(SupportedLocale::EnUs);
    let mut first = Reader::with_locale(locale.clone());
    let mut second = Reader::with_locale(locale.clone());
    let input = inspection(1);
    first.adopt(&input);
    second.adopt(&input);
    assert!(first.set_locale(SupportedLocale::ZhCn));
    assert!(second.set_locale(SupportedLocale::EnUs));
    assert_eq!(locale.locale(), SupportedLocale::EnUs);
    // A consumer that adopts after another shared owner changed locale must
    // invalidate its translated rows even when the evidence itself is equal.
    assert!(first.adopt(&input));
    assert_eq!(first.applied_locale, SupportedLocale::EnUs);
    assert!(!first.adopt(&input));
}

#[test]
fn unavailable_reading_stays_empty_across_locale_switch_and_recovers() {
    let mut reader = Reader::default();
    let input = inspection(1);
    reader.adopt(&input);
    let mut missing = input.clone();
    missing.history = None;
    missing.reply.history = None;
    missing.reply.stream = None;
    reader.adopt(&missing);
    let unavailable = reader.reading().unwrap();
    assert!(matches!(unavailable.status, ReadingStatus::Unavailable(_)));
    assert!(reader.set_locale(SupportedLocale::ZhCn));
    let after = reader.reading().unwrap();
    assert_eq!(after.status, unavailable.status);
    assert!(Arc::ptr_eq(&after.rows, &unavailable.rows));
    assert!(after.rows.is_empty());
    assert!(reader.adopt(&input));
    assert!(!reader.reading().unwrap().rows.is_empty());
    assert!(!reader.adopt(&input));
}

#[test]
fn locale_switch_reprojects_the_reading() {
    let mut reader = Reader::default();
    let inspection = inspection(1);
    reader.adopt(&inspection);
    let before = reader.reading().unwrap();
    assert!(reader.set_locale(SupportedLocale::ZhCn));
    let after = reader.reading().unwrap();
    assert!(
        !Arc::ptr_eq(&before.rows, &after.rows),
        "projected rows must be rebuilt under the new locale"
    );
    assert_eq!(before.status, after.status, "status is not a projection");
    assert!(!reader.set_locale(SupportedLocale::ZhCn));
    assert_eq!(reader.row_projections, 2);
    assert!(!reader.adopt(&inspection));
    assert_eq!(reader.row_projections, 2);
    assert!(Arc::ptr_eq(&after.rows, &reader.reading().unwrap().rows));
}

#[test]
fn identical_adoptions_skip_row_projection_and_settle_refresh_without_copying_rows() {
    let mut reader = Reader::default();
    let input = inspection(1);
    assert!(reader.adopt(&input));
    let before = reader.reading().unwrap();
    assert_eq!(reader.row_projections, 1);
    for _ in 0..32 {
        assert!(!reader.adopt(&input));
    }
    assert_eq!(
        reader.row_projections, 1,
        "no discarded full-row projections"
    );
    assert!(Arc::ptr_eq(&before, &reader.reading().unwrap()));

    assert!(reader.mark_refreshing());
    assert!(
        reader.adopt(&input),
        "the adopted reply clears the refresh note"
    );
    let after = reader.reading().unwrap();
    assert!(!after.last_good);
    assert_eq!(before.status, after.status);
    assert!(Arc::ptr_eq(&before.rows, &after.rows));
    assert_eq!(reader.row_projections, 1);
}

#[test]
fn changed_live_content_reprojects_and_then_becomes_quiescent() {
    let mut reader = Reader::default();
    let mut input = inspection(1);
    reader.adopt(&input);
    let before = reader.reading().unwrap();
    let live = &mut input.reply.stream.as_mut().unwrap().messages[0];
    live.normalized.as_mut().unwrap().message.blocks =
        vec![ContentBlock::Text("updated tail".into())];
    assert!(reader.adopt(&input));
    let after = reader.reading().unwrap();
    assert!(!Arc::ptr_eq(&before.rows, &after.rows));
    assert_eq!(reader.row_projections, 2);
    assert_eq!(after.rows.len(), 3);
    assert!(after.rows[0].same_record(&before.rows[0]));
    assert!(after.rows[1].same_record(&before.rows[1]));
    assert!(!after.rows[2].same_record(&before.rows[2]));
    assert_eq!(
        after.rows.as_ref(),
        &rows::project(reader.namespace, &reader.groups, &reader.locale, None),
        "optimized reading equals the full authoritative projection"
    );
    assert!(
        after
            .rows
            .iter()
            .flat_map(|row| std::iter::once(row).chain(row.children.iter()))
            .flat_map(|row| &row.sections)
            .any(|section| { section.text.as_ref() == "updated tail" })
    );
    assert!(!reader.adopt(&input));
    assert_eq!(reader.row_projections, 2);
}

#[test]
fn changed_canonical_content_reprojects_without_a_new_child_or_stream_revision() {
    let mut reader = Reader::default();
    let mut input = inspection(1);
    reader.adopt(&input);
    let before = reader.reading().unwrap();
    let SessionEntryKind::Message(message) = &mut input.history.as_mut().unwrap().entries[0].kind
    else {
        unreachable!()
    };
    message.blocks = vec![ContentBlock::Text("updated canonical history".into())];
    assert!(reader.adopt(&input));
    let after = reader.reading().unwrap();
    assert!(!Arc::ptr_eq(&before.rows, &after.rows));
    assert_eq!(reader.row_projections, 2);
    assert!(
        after
            .rows
            .iter()
            .flat_map(|row| std::iter::once(row).chain(row.children.iter()))
            .flat_map(|row| &row.sections)
            .any(|section| { section.text.as_ref() == "updated canonical history" })
    );
    assert!(!reader.adopt(&input));
    assert_eq!(reader.row_projections, 2);
}

#[test]
fn returning_from_unavailable_rebuilds_rows_even_when_presentation_is_unchanged() {
    let mut reader = Reader::default();
    let input = inspection(1);
    reader.adopt(&input);
    let before = reader.reading().unwrap();
    let mut unavailable = input.clone();
    unavailable.history = None;
    unavailable.reply.history = None;
    unavailable.reply.stream = None;
    assert!(reader.adopt(&unavailable));
    let missing = reader.reading().unwrap();
    assert!(matches!(missing.status, ReadingStatus::Unavailable(_)));
    assert!(missing.rows.is_empty());
    assert_eq!(reader.row_projections, 1);
    assert!(!reader.adopt(&unavailable));
    assert!(reader.adopt(&input));
    let recovered = reader.reading().unwrap();
    assert_eq!(recovered.status, before.status);
    assert_eq!(recovered.rows, before.rows);
    assert_eq!(
        reader.row_projections, 2,
        "empty unavailable rows cannot be reused"
    );
    assert!(!reader.adopt(&input));
    assert_eq!(reader.row_projections, 2);
}

#[test]
fn child_identity_change_reprojects_even_when_content_is_equal() {
    let mut reader = Reader::default();
    let mut input = inspection(1);
    reader.adopt(&input);
    let before = reader.reading().unwrap();
    input.reply.target.identity.run_id = "another-child".into();
    assert!(reader.adopt(&input));
    let after = reader.reading().unwrap();
    assert_eq!(reader.row_projections, 2);
    assert!(!Arc::ptr_eq(&before.rows, &after.rows));
    assert!(!reader.adopt(&input));
    assert_eq!(reader.row_projections, 2);
}

#[test]
fn typed_tool_output_and_completion_reproject_without_changing_message_text() {
    use std::time::Duration;

    use octarium_domain::session::{activity::ActivityState, event::SessionEvent};

    let mut reader = Reader::default();
    let mut input = inspection(1);
    let evidence = input.reply.stream.as_mut().unwrap().messages[0]
        .normalized
        .as_mut()
        .unwrap();
    evidence.append_message = false;
    evidence.execution = vec![SessionEvent::ToolStart {
        tool_call_id: "call".into(),
        tool_name: "read".into(),
        args: json!({}),
    }];
    reader.adopt(&input);
    let before = reader.reading().unwrap();
    assert!(
        before
            .rows
            .iter()
            .any(|row| row.activity_state == Some(ActivityState::Running))
    );
    input.reply.stream.as_mut().unwrap().messages[0]
        .normalized
        .as_mut()
        .unwrap()
        .execution
        .extend([
            SessionEvent::ToolOutputUpdated {
                tool_call_id: "call".into(),
                tool_name: "read".into(),
                blocks: vec![ContentBlock::Text("tool output".into())],
                final_output: true,
            },
            SessionEvent::ToolEnd {
                tool_call_id: "call".into(),
                tool_name: "read".into(),
                state: ActivityState::Succeeded,
                result: json!({}),
                is_error: false,
                execution_duration: Some(Duration::from_secs(2)),
                projection: None,
            },
        ]);
    assert!(reader.adopt(&input));
    let after = reader.reading().unwrap();
    assert_eq!(reader.row_projections, 2);
    let tool = after
        .rows
        .iter()
        .flat_map(|row| std::iter::once(row).chain(row.children.iter()))
        .find(|row| !row.group && row.activity_state == Some(ActivityState::Succeeded))
        .expect("typed completion must refresh the tool row, not just its group");
    assert_eq!(tool.execution_duration, Some(Duration::from_secs(2)));
    assert!(
        tool.sections
            .iter()
            .any(|section| section.text.as_ref() == "tool output")
    );
    // Replaying execution can refresh local timing, so the row-change verdict,
    // not an equal text/revision shortcut, remains the cache invalidation owner.
}
