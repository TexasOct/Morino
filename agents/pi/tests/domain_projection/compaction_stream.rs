use std::collections::HashSet;

use octarium_domain::{
    ActivityState, ConversationState, HistoryApplyMode, TimelineItem,
    session::conversation::CompactionItem,
};
use octarium_pi::{
    history::entry::decode_history_batch,
    protocol::{DecodedRecord, decode_record},
};
use serde_json::{Value, json};

fn apply(state: &mut ConversationState, raw: Value) {
    let DecodedRecord::Event(event) = decode_record(raw) else {
        panic!("event")
    };
    state.apply(*event);
}
fn rows(state: &ConversationState) -> Vec<&CompactionItem> {
    state
        .timeline
        .iter()
        .filter_map(|i| match i {
            TimelineItem::Compaction(c) => Some(c),
            _ => None,
        })
        .collect()
}
fn result() -> Value {
    json!({"summary":"## Preserve\n\n  exact summary\n","firstKeptEntryId":"kept","tokensBefore":12000,"details":{"readFiles":["a.rs"]}})
}
fn entry(id: &str) -> Value {
    let mut r = result();
    r["type"] = json!("compaction");
    r["id"] = json!(id);
    r
}

#[test]
fn compaction_stream_start_end_updates_one_item_without_settling_the_parent() {
    let mut state = ConversationState::default();
    apply(
        &mut state,
        json!({"type":"compaction_start","reason":"manual"}),
    );
    assert_eq!(rows(&state).len(), 1);
    let id = rows(&state)[0].id;
    assert_eq!(rows(&state)[0].state, ActivityState::Running);
    assert!(rows(&state)[0].summary.is_none());
    apply(
        &mut state,
        json!({"type":"compaction_end","result":result(),"aborted":false,"willRetry":false}),
    );
    assert_eq!(rows(&state).len(), 1);
    assert_eq!(rows(&state)[0].id, id);
    assert_eq!(rows(&state)[0].state, ActivityState::Succeeded);
    assert_eq!(
        rows(&state)[0].summary.as_ref().unwrap().plain_text(),
        "## Preserve\n\n  exact summary\n"
    );
    assert_eq!(state.phase, octarium_domain::ConversationPhase::Streaming);
    for mode in [HistoryApplyMode::Incremental, HistoryApplyMode::Full] {
        state.apply_history_batch(
            decode_history_batch(json!({"entries":[entry("compact")],"leafId":"compact"})),
            mode,
        );
        assert_eq!(rows(&state).len(), 1, "history must confirm, not duplicate");
        assert_eq!(
            rows(&state)[0]
                .summary
                .as_ref()
                .unwrap()
                .source_entry_id
                .as_deref(),
            Some("compact")
        );
    }
}

#[test]
fn compaction_stream_saved_entries_with_identical_summary_remain_distinct() {
    let mut state = ConversationState::default();
    state.apply_history_batch(
        decode_history_batch(json!({"entries":[entry("a"),entry("b")],"leafId":"b"})),
        HistoryApplyMode::Full,
    );
    assert_eq!(rows(&state).len(), 2);
    assert_ne!(rows(&state)[0].id, rows(&state)[1].id);
}

#[test]
fn compaction_stream_append_before_end_is_confirmed_once() {
    let mut state = ConversationState::default();
    apply(&mut state, json!({"type":"compaction_start"}));
    let id = rows(&state)[0].id;
    apply(
        &mut state,
        json!({"type":"entry_appended","entry":entry("saved")}),
    );
    apply(
        &mut state,
        json!({"type":"compaction_end","result":result()}),
    );
    assert_eq!(rows(&state).len(), 1);
    assert_eq!(rows(&state)[0].id, id);
    state.apply_history_batch(
        decode_history_batch(json!({"entries":[entry("saved")],"leafId":"saved"})),
        HistoryApplyMode::Full,
    );
    assert_eq!(rows(&state).len(), 1);
}

#[test]
fn compaction_stream_late_completed_result_does_not_end_a_new_operation_or_parent() {
    let mut state = ConversationState::default();
    apply(&mut state, json!({"type":"compaction_start"}));
    apply(
        &mut state,
        json!({"type":"compaction_end","result":result()}),
    );
    apply(&mut state, json!({"type":"compaction_start"}));
    let latest = rows(&state)[1].id;
    apply(
        &mut state,
        json!({"type":"compaction_end","result":result()}),
    );
    assert_eq!(rows(&state).len(), 2);
    assert_eq!(rows(&state)[1].id, latest);
    assert_eq!(rows(&state)[1].state, ActivityState::Running);
    assert_eq!(state.phase, octarium_domain::ConversationPhase::Compacting);
}

#[test]
fn compaction_stream_retry_reuses_row_and_history_does_not_rewrite_cancelled_outcome() {
    let mut state = ConversationState::default();
    apply(&mut state, json!({"type":"compaction_start"}));
    let id = rows(&state)[0].id;
    apply(
        &mut state,
        json!({"type":"compaction_end","willRetry":true,"errorMessage":"retry"}),
    );
    apply(&mut state, json!({"type":"compaction_start"}));
    apply(
        &mut state,
        json!({"type":"compaction_end","result":result()}),
    );
    assert_eq!(rows(&state).len(), 1);
    assert_eq!(rows(&state)[0].id, id);
    assert_eq!(rows(&state)[0].state, ActivityState::Succeeded);
    let mut state = ConversationState::default();
    apply(&mut state, json!({"type":"compaction_start"}));
    apply(
        &mut state,
        json!({"type":"entry_appended","entry":entry("cancelled")}),
    );
    apply(&mut state, json!({"type":"compaction_end","aborted":true}));
    for mode in [HistoryApplyMode::Full, HistoryApplyMode::Incremental] {
        state.apply_history_batch(
            decode_history_batch(json!({"entries":[entry("cancelled")],"leafId":"cancelled"})),
            mode,
        );
        assert_eq!(rows(&state).len(), 1);
        assert_eq!(rows(&state)[0].state, ActivityState::Cancelled);
    }
}

#[test]
fn compaction_stream_old_history_does_not_claim_new_running_and_snapshot_ids_remain_unique() {
    let mut state = ConversationState::default();
    state.apply_history_batch(
        decode_history_batch(json!({"entries":[entry("old")],"leafId":"old"})),
        HistoryApplyMode::Full,
    );
    apply(&mut state, json!({"type":"compaction_start"}));
    state.apply_history_batch(
        decode_history_batch(json!({"entries":[entry("old")],"leafId":"old"})),
        HistoryApplyMode::Full,
    );
    assert_eq!(rows(&state).len(), 2);
    assert_eq!(rows(&state)[1].state, ActivityState::Running);
    let mut restored = ConversationState::default();
    restored.replace_observation((&state).into());
    assert!(restored.interrupt_compaction());
    apply(&mut restored, json!({"type":"compaction_start"}));
    let ids = rows(&restored)
        .iter()
        .map(|row| row.id)
        .collect::<HashSet<_>>();
    assert_eq!(ids.len(), 3);
}

#[test]
fn compaction_stream_abort_failure_retry_never_become_success() {
    for (extra, expected) in [
        (json!({"aborted":true}), ActivityState::Cancelled),
        (
            json!({"errorMessage":"provider failed"}),
            ActivityState::Failed,
        ),
        (json!({"willRetry":true}), ActivityState::Queued),
    ] {
        let mut state = ConversationState::default();
        apply(&mut state, json!({"type":"compaction_start"}));
        let mut end = extra;
        end["type"] = json!("compaction_end");
        apply(&mut state, end);
        assert_eq!(rows(&state).len(), 1);
        assert_eq!(rows(&state)[0].state, expected);
    }
}
