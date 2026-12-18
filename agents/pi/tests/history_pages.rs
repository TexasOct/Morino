//! Recorded and opt-in isolated Pi fixtures; no runtime launch or provider calls.
use std::path::Path;

use octarium_agent_protocol::{AgentCatalog, HistoryOpenLimits, HistoryPageLimits};
use octarium_domain::session::projection::StreamingBlock;
use serde_json::Value;

#[test]
#[ignore = "requires newly generated offline SessionManager fixture via MORINO_PI_HISTORY_FIXTURE"]
fn installed_native_file_pages_match_session_manager_without_modification() {
    assert_native_pages("MORINO_PI_HISTORY_FIXTURE", 17, 51);
}

#[test]
#[ignore = "requires isolated real-provider session via MORINO_PI_LIVE_HISTORY_FIXTURE"]
fn isolated_live_history_pages_match_settled_native_entries_without_modification() {
    assert_native_pages("MORINO_PI_LIVE_HISTORY_FIXTURE", 2, 2);
}

#[test]
#[ignore = "requires isolated live event capture and native fixture; never calls a provider"]
fn isolated_live_events_reconcile_only_after_native_history_catchup() {
    let fixture_path = std::env::var_os("MORINO_PI_LIVE_HISTORY_FIXTURE")
        .expect("explicit isolated native fixture required");
    let events_path = std::env::var_os("MORINO_PI_LIVE_EVENTS")
        .expect("explicit isolated event capture required");
    let fixture: Value = serde_json::from_slice(&std::fs::read(fixture_path).unwrap()).unwrap();
    let events: Vec<Value> = serde_json::from_slice(&std::fs::read(events_path).unwrap()).unwrap();
    assert_delayed_catchup(
        &fixture,
        events
            .into_iter()
            .map(|item| item["event"].clone())
            .collect(),
    );
}

#[test]
fn recorded_delta_only_stream_settles_before_canonical_history_catchup() {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/pi_window_lifecycle.json"))
        .expect("valid sanitized real-Pi lifecycle fixture");
    let events = fixture["events"].as_array().unwrap().clone();
    assert_delayed_catchup(&fixture, events);
}

fn assert_delayed_catchup(fixture: &Value, events: Vec<Value>) {
    use octarium_domain::{ConversationState, HistoryApplyMode, TimelineItem};
    use octarium_pi::{
        history::entry::decode_history_batch,
        protocol::{DecodedRecord, decode_record, normalize_message},
    };
    use serde_json::json;

    let mut state = ConversationState::default();
    let mut ended = Vec::new();
    let mut text = std::collections::BTreeMap::<usize, String>::new();
    let delta_only = events.iter().any(|event| {
        let delta = &event["assistantMessageEvent"];
        delta["type"] == "text_delta" && delta.get("partial").is_none()
    });
    let mut text_checkpoints = 0;
    assert!(events.iter().any(|item| item["type"] == "agent_settled"));
    assert!(!events.iter().any(|item| item["type"] == "entry_appended"));
    for captured in events {
        if captured["type"] == "message_start" {
            text.clear();
        }
        if captured["type"] == "message_end" {
            let message = normalize_message(captured["message"].clone());
            if is_timeline_message(&message) {
                ended.push(message);
            }
        }
        let DecodedRecord::Event(event) = decode_record(captured.clone()) else {
            panic!("expected a captured SDK event");
        };
        state.apply(*event);
        let delta = &captured["assistantMessageEvent"];
        if delta["type"] == "text_delta" && delta.get("partial").is_none() {
            let index = delta["contentIndex"].as_u64().unwrap() as usize;
            let expected = text.entry(index).or_default();
            expected.push_str(delta["delta"].as_str().unwrap());
            assert_eq!(
                state.streaming.as_ref().unwrap().blocks.get(&index),
                Some(&StreamingBlock::Text(expected.as_str().into())),
                "each delta must be assembled before the authoritative end payload"
            );
            text_checkpoints += 1;
        }
        assert!(state.history_entries.is_empty());
        assert!(state.last_entry_id.is_none());
        assert!(state.leaf_id.is_none());
        let observed = state
            .timeline
            .iter()
            .filter_map(|item| match item {
                TimelineItem::Message(message) => Some(message),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(observed.len(), ended.len());
        for (actual, expected) in observed.into_iter().zip(&ended) {
            assert!(actual.source_entry_id.is_none());
            assert_message_content(actual, expected);
        }
    }
    assert!(!ended.is_empty(), "ended output must remain readable");
    if delta_only {
        assert!(text_checkpoints > 0);
    }
    let entries = fixture["entries"].as_array().unwrap();
    let leaf = entries.last().unwrap()["id"].clone();
    state.apply_history_batch(
        decode_history_batch(json!({ "entries": entries, "leafId": leaf })),
        HistoryApplyMode::Full,
    );
    assert_eq!(state.history_entries.len(), entries.len());
    for (actual, expected) in state.history_entries.iter().zip(entries) {
        assert_eq!(&actual.raw, expected);
    }
    assert_eq!(state.leaf_id.as_deref(), leaf.as_str());
    assert!(
        !state
            .timeline
            .iter()
            .any(|item| matches!(item, TimelineItem::Message(_)))
    );
    let canonical = state
        .timeline
        .iter()
        .filter_map(|item| match item {
            TimelineItem::HistoryMessage(message) => Some(message),
            _ => None,
        })
        .collect::<Vec<_>>();
    let native_messages = entries
        .iter()
        .filter(|entry| {
            entry["type"] == "message"
                && is_timeline_message(&normalize_message(entry["message"].clone()))
        })
        .collect::<Vec<_>>();
    assert_eq!(canonical.len(), ended.len());
    assert_eq!(canonical.len(), native_messages.len());
    for ((actual, expected), native) in canonical.into_iter().zip(&ended).zip(native_messages) {
        assert_eq!(actual.source_entry_id.as_deref(), native["id"].as_str());
        assert_message_content(actual, expected);
    }
}

fn is_timeline_message(message: &octarium_domain::session::message::NormalizedMessage) -> bool {
    use octarium_domain::session::message::{MessageRole, MessageVisibility};
    message.visibility == MessageVisibility::Visible
        && message.role != MessageRole::CompactionSummary
        && message.detached_custom.is_none()
}

fn assert_message_content(
    actual: &octarium_domain::session::message::NormalizedMessage,
    expected: &octarium_domain::session::message::NormalizedMessage,
) {
    assert_eq!(actual.role, expected.role);
    assert_eq!(actual.blocks, expected.blocks);
    assert_eq!(actual.tool_call_id, expected.tool_call_id);
    assert_eq!(actual.tool_name, expected.tool_name);
    assert_eq!(actual.is_error, expected.is_error);
    assert_eq!(actual.stop_reason, expected.stop_reason);
    assert_eq!(actual.raw, expected.raw);
}

fn assert_native_pages(fixture_env: &str, page_entries: usize, minimum_pages: usize) {
    let manifest = std::env::var_os(fixture_env).expect("explicit isolated fixture required");
    let fixture: Value = serde_json::from_slice(&std::fs::read(manifest).unwrap()).unwrap();
    let path = Path::new(fixture["file"].as_str().unwrap());
    let original = std::fs::read(path).unwrap();
    let catalog =
        octarium_pi::agent::catalog::PiCatalog::with_model_reader(std::sync::Arc::new(|_| {
            panic!("history paging must not read model settings")
        }));
    let identity = octarium_agent_protocol::NativeSessionIdentity::new(
        octarium_domain::SessionId::new(fixture["session"].as_str().unwrap()),
        octarium_agent_protocol::NativeSessionRef::file(path),
    );
    let catalog: &dyn AgentCatalog = &catalog;
    let mut reader = catalog
        .open_history_pages(
            Path::new(fixture["workspace"].as_str().unwrap()),
            &identity,
            HistoryOpenLimits::default(),
        )
        .unwrap();
    let mut cursor = None;
    let mut all = Vec::new();
    let mut pages = 0;
    loop {
        let page = reader
            .read(
                cursor.as_ref(),
                HistoryPageLimits::new(page_entries).unwrap(),
            )
            .unwrap();
        assert!(page.entries.len() <= page_entries);
        all.splice(
            0..0,
            page.entries
                .iter()
                .map(|entry| entry.meta.raw.value().into_owned()),
        );
        pages += 1;
        cursor = page.next_older;
        if cursor.is_none() {
            break;
        }
    }
    assert!(pages >= minimum_pages);
    assert_eq!(Value::Array(all), fixture["entries"]);
    assert_eq!(std::fs::read(path).unwrap(), original);
    eprintln!(
        "Pi native history: {pages} bounded pages; exact native entries/parents preserved; file unchanged"
    );
}
