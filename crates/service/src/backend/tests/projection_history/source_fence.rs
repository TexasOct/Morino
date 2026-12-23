//! Accepted history reads are fenced by the source captured at admission.
use std::time::Instant;

use octarium_agent_protocol::{HistoryAnchor, SessionIntent};
use octarium_api::{
    SessionKey,
    commands::{Command, SettingsIntent},
};
use octarium_domain::{SessionId, TimelineItem};
use octarium_pi::protocol::DecodedRecord;
use serde_json::{Value, json};

use super::*;

fn body_rows(h: &Harness, key: &SessionKey) -> Vec<String> {
    h.worker.state.sessions.sessions[&key.session]
        .conversation()
        .timeline
        .iter()
        .filter_map(|item| match item {
            TimelineItem::Message(message) | TimelineItem::HistoryMessage(message) => {
                Some(message.plain_text())
            }
            _ => None,
        })
        .collect()
}

fn message_end(key: &SessionKey, generation: u64, text: &str) -> RuntimeEvent {
    let DecodedRecord::Event(decoded) = octarium_pi::protocol::decode_record(json!({
        "type":"message_end",
        "message":{"role":"assistant","content":text}
    })) else {
        panic!("message end event")
    };
    event(key, generation, *decoded)
}

fn last_entry(h: &Harness, key: &SessionKey) -> Option<String> {
    h.worker.state.sessions.sessions[&key.session]
        .conversation()
        .last_entry_id
        .clone()
}

fn history_reply(
    h: &mut Harness,
    key: &SessionKey,
    generation: u64,
    request: &str,
    entries: Value,
    leaf: &str,
) {
    h.reply(
        key,
        generation,
        request,
        true,
        Some(json!({"entries":entries,"leafId":leaf})),
    );
}

/// Canonical startup history carrying one real entry, so a cursor read can be
/// issued from the same accepted source.
fn settle_with_entry(h: &mut Harness, key: &SessionKey, generation: u64) -> String {
    let state = h.issued("get_state");
    h.reply(
        key,
        generation,
        &state,
        true,
        Some(effective_state(key, "high")),
    );
    let levels = h.issued("get_available_thinking_levels");
    h.reply(
        key,
        generation,
        &levels,
        true,
        Some(json!({"levels":["off","low","high"]})),
    );
    let full = h.issued("get_entries");
    history_reply(
        h,
        key,
        generation,
        &full,
        json!([{"type":"message","id":"e1","parentId":"root",
            "message":{"role":"assistant","content":"canonical"}}]),
        "e1",
    );
    assert_eq!(last_entry(h, key).as_deref(), Some("e1"));
    h.issued("get_entries")
}

#[test]
fn stale_source_success_never_adopts_old_history_and_keeps_the_live_body() {
    let (mut h, key, generation) = started_for_projection();
    h.settle_attached_settings(&key);
    // The ended event owns the only pending read and one held live body.
    deliver(
        &mut h,
        vec![message_end(&key, generation, "held live body")],
    );
    let request = h.issued("get_entries");
    let reads = h.command_count("get_entries");
    let resource = h.worker.state.sessions.get_mut(&key.session).unwrap();
    resource.set_session_file(Some("/source/old".into()));
    resource.set_observed_name(Some("before".into()));
    let baseline = public_snapshot(&mut h, &key);
    let baseline_bodies = body_rows(&h, &key);
    let baseline_settings = h.settings_snapshot(&key);
    let diagnostics = resource_diagnostics(&h, &key);
    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &request,
            "get_entries",
            true,
            Some(history(
                json!([
                    {"type":"session_info","id":"old-name"},
                    {"type":"message","id":"old-e1","parentId":"root",
                        "message":{"role":"assistant","content":"stale old source"}}
                ]),
                "old-e1",
            )),
            None,
        )],
    );
    let after = public_snapshot(&mut h, &key);
    assert_eq!(body_rows(&h, &key), baseline_bodies);
    assert!(
        !body_rows(&h, &key)
            .iter()
            .any(|body| body.contains("stale"))
    );
    assert_eq!(last_entry(&h, &key), None);
    assert_eq!(after.conversation, baseline.conversation);
    assert_eq!(after.summary, baseline.summary);
    assert_eq!(h.settings_snapshot(&key).pending, baseline_settings.pending);
    assert_eq!(resource_diagnostics(&h, &key), diagnostics);
    assert_eq!(h.command_count("get_entries"), reads);
    // Repeating the already-consumed receipt changes nothing.
    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &request,
            "get_entries",
            true,
            Some(history(
                json!([{"type":"message","id":"old-e2","parentId":"root",
                    "message":{"role":"assistant","content":"stale again"}}]),
                "old-e2",
            )),
            None,
        )],
    );
    assert_eq!(body_rows(&h, &key), baseline_bodies);
    assert_eq!(h.command_count("get_entries"), reads);
    assert!(
        !h.worker
            .state
            .history
            .accepted_history_reads
            .contains_key(&key.session)
    );
}

#[test]
fn source_aba_for_file_and_native_identity_rejects_despite_equal_final_values() {
    for native in [false, true] {
        let (mut h, key, generation) = started_for_projection();
        h.settle_attached_settings(&key);
        let actual_native = h
            .worker
            .state
            .services
            .runtime
            .native_session_id(&key.session)
            .cloned()
            .expect("fixture runtime exposes the native identity");
        if !native {
            h.worker
                .state
                .sessions
                .get_mut(&key.session)
                .unwrap()
                .set_session_file(Some("/source/a".into()));
        }
        let source_a = h.worker.state.sessions.sessions[&key.session].history_source();
        let request = h
            .worker
            .send_history_read(
                &key.session,
                SessionIntent::ReadHistory {
                    anchor: HistoryAnchor::Head,
                },
            )
            .unwrap()
            .expect("accepted history read");
        let resource = h.worker.state.sessions.get_mut(&key.session).unwrap();
        if native {
            assert_eq!(resource.native_session_id(), Some(&actual_native));
            let other = SessionId::new("native-b");
            assert_ne!(other, actual_native);
            resource.adopt_native_session_id(other);
            resource.adopt_native_session_id(actual_native.clone());
            assert_eq!(resource.native_session_id(), Some(&actual_native));
        } else {
            resource.set_session_file(Some("/source/b".into()));
            resource.set_session_file(Some("/source/a".into()));
            assert_eq!(
                resource.summary().session_file.as_deref(),
                Some(std::path::Path::new("/source/a"))
            );
        }
        assert!(
            !source_a.same_source(&resource.history_source()),
            "native={native}: A to B to A rotates the source marker"
        );
        let bodies = body_rows(&h, &key);
        let reads = h.command_count("get_entries");
        deliver(
            &mut h,
            vec![response(
                &key,
                generation,
                &request,
                "get_entries",
                true,
                Some(history(
                    json!([{"type":"message","id":"aba","parentId":"root",
                        "message":{"role":"assistant","content":"ABA stale"}}]),
                    "aba",
                )),
                None,
            )],
        );
        assert_eq!(body_rows(&h, &key), bodies, "native={native}");
        assert_eq!(last_entry(&h, &key), None, "native={native}");
        assert_eq!(h.command_count("get_entries"), reads, "native={native}");
        assert!(
            !h.worker
                .state
                .history
                .accepted_history_reads
                .contains_key(&key.session),
            "native={native}: the exact scope is consumed"
        );
    }
}

#[test]
fn failed_cursor_after_source_change_issues_no_head_recovery_or_diagnostic() {
    let (mut h, key, generation) = started_for_projection();
    let _ = settle_with_entry(&mut h, &key, generation);
    let request = h
        .worker
        .send_history_read(
            &key.session,
            SessionIntent::ReadHistory {
                anchor: HistoryAnchor::After("e1".into()),
            },
        )
        .unwrap()
        .expect("accepted cursor history read");
    let reads = h.command_count("get_entries");
    h.worker
        .state
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .set_session_file(Some("/source/changed".into()));
    let diagnostics = resource_diagnostics(&h, &key);
    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &request,
            "get_entries",
            false,
            None,
            Some("unknown cursor"),
        )],
    );
    assert_eq!(h.command_count("get_entries"), reads, "no Head recovery");
    assert_eq!(last_entry(&h, &key).as_deref(), Some("e1"));
    assert_eq!(resource_diagnostics(&h, &key), diagnostics);
    assert!(
        !h.worker
            .state
            .history
            .accepted_history_reads
            .contains_key(&key.session)
    );
}

#[test]
fn equal_source_readoption_and_title_change_do_not_reject_accepted_history() {
    let (mut h, key, generation) = started_for_projection();
    h.settle_attached_settings(&key);
    let actual_native = h
        .worker
        .state
        .services
        .runtime
        .native_session_id(&key.session)
        .cloned()
        .expect("fixture runtime exposes the native identity");
    let actual_file = h.worker.state.sessions.sessions[&key.session]
        .summary()
        .session_file
        .clone();
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session].native_session_id(),
        Some(&actual_native),
        "the resource already carries the actual runtime identity"
    );
    let source = h.worker.state.sessions.sessions[&key.session].history_source();
    let request = h
        .worker
        .send_history_read(
            &key.session,
            SessionIntent::ReadHistory {
                anchor: HistoryAnchor::Head,
            },
        )
        .unwrap()
        .expect("accepted history read");
    let resource = h.worker.state.sessions.get_mut(&key.session).unwrap();
    resource.adopt_native_session_id(actual_native.clone());
    resource.set_session_file(actual_file.clone());
    resource.set_observed_name(Some("renamed title".into()));
    assert!(
        source.same_source(&resource.history_source()),
        "equal source re-adoption and title change keep the marker"
    );
    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &request,
            "get_entries",
            true,
            Some(history(
                json!([{"type":"message","id":"same-e1","parentId":"root",
                    "message":{"role":"assistant","content":"same source entry"}}]),
                "same-e1",
            )),
            None,
        )],
    );
    assert_eq!(last_entry(&h, &key).as_deref(), Some("same-e1"));
    assert!(
        body_rows(&h, &key)
            .iter()
            .any(|body| body.contains("same source entry"))
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .summary()
            .name
            .as_deref(),
        Some("renamed title"),
        "history carries no session name effect"
    );
    assert!(
        !h.worker
            .state
            .history
            .accepted_history_reads
            .contains_key(&key.session)
    );
}

#[test]
fn same_source_history_under_old_settings_context_applies_without_confirming_new_settings() {
    let (mut h, key, generation) = started_for_projection();
    h.settle_attached_settings(&key);
    let old_context = h.worker.state.sessions.sessions[&key.session]
        .settings
        .context;
    let request = h
        .worker
        .send_history_read(
            &key.session,
            SessionIntent::ReadHistory {
                anchor: HistoryAnchor::Head,
            },
        )
        .unwrap()
        .expect("accepted history read");
    let refresh = h
        .backend
        .command(Command::Settings {
            session: key.clone(),
            intent: SettingsIntent::Refresh,
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        refresh.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let new_context = h.worker.state.sessions.sessions[&key.session]
        .settings
        .context;
    assert!(new_context > old_context);
    let state_reads = h.command_count("get_state");
    let confirmed = h.worker.state.sessions.sessions[&key.session]
        .settings
        .confirmed
        .clone();
    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &request,
            "get_entries",
            true,
            Some(history(
                json!([{"type":"message","id":"ctx-e1","parentId":"root",
                    "message":{"role":"assistant","content":"old context history"}}]),
                "ctx-e1",
            )),
            None,
        )],
    );
    assert_eq!(last_entry(&h, &key).as_deref(), Some("ctx-e1"));
    assert!(
        body_rows(&h, &key)
            .iter()
            .any(|body| body.contains("old context history"))
    );
    assert_eq!(
        h.command_count("get_state"),
        state_reads,
        "old history issues no replacement settings read"
    );
    let settings = &h.worker.state.sessions.sessions[&key.session].settings;
    assert_eq!(settings.context, new_context);
    assert_eq!(
        settings.confirmed, confirmed,
        "old context cannot confirm new"
    );
    assert!(settings.failure.is_none());
    let operation = settings
        .operation
        .as_ref()
        .expect("the refresh still awaits its new state and levels");
    assert!(!operation.state_done && !operation.levels_done);
    assert!(
        !h.worker
            .state
            .history
            .accepted_history_reads
            .contains_key(&key.session)
    );
}

#[test]
fn released_generation_drops_accepted_history_scope_and_rejects_stale_reply() {
    let (mut h, key, generation) = started_for_projection();
    h.settle_attached_settings(&key);
    let request = h
        .worker
        .send_history_read(
            &key.session,
            SessionIntent::ReadHistory {
                anchor: HistoryAnchor::Head,
            },
        )
        .unwrap()
        .expect("accepted history read");
    assert!(
        h.worker
            .state
            .history
            .accepted_history_reads
            .get(&key.session)
            .is_some_and(|reads| reads.contains_key(&request))
    );
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let release = h
        .backend
        .command(Command::ReleaseSession { lease })
        .unwrap();
    h.worker.inner.run_once();
    h.run_jobs();
    h.worker.pump();
    assert!(matches!(
        release.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    assert!(
        !h.worker
            .state
            .history
            .accepted_history_reads
            .contains_key(&key.session)
    );
    let bodies = body_rows(&h, &key);
    let last = last_entry(&h, &key);
    let reads = h.command_count("get_entries");
    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &request,
            "get_entries",
            true,
            Some(history(
                json!([{"type":"message","id":"released","parentId":"root",
                    "message":{"role":"assistant","content":"released stale"}}]),
                "released",
            )),
            None,
        )],
    );
    assert_eq!(body_rows(&h, &key), bodies);
    assert_eq!(last_entry(&h, &key), last);
    assert_eq!(h.command_count("get_entries"), reads);
    assert!(
        !h.worker
            .state
            .history
            .accepted_history_reads
            .contains_key(&key.session)
    );
}

#[test]
fn raw_runtime_history_without_worker_scope_is_rejected_fail_closed() {
    let (mut h, key, generation) = started_for_projection();
    h.settle_attached_settings(&key);
    let request = h
        .worker
        .state
        .services
        .runtime
        .send_command(
            &key.session,
            octarium_pi::agent::commands::intent_from_command(json!({"type":"get_entries"}))
                .unwrap(),
        )
        .unwrap();
    let reads = h.command_count("get_entries");
    let bodies = body_rows(&h, &key);
    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &request,
            "get_entries",
            true,
            Some(history(
                json!([{"type":"message","id":"raw","parentId":"root",
                    "message":{"role":"assistant","content":"raw authority"}}]),
                "raw",
            )),
            None,
        )],
    );
    assert_eq!(body_rows(&h, &key), bodies);
    assert_eq!(last_entry(&h, &key), None);
    assert_eq!(h.command_count("get_entries"), reads);
    assert!(!h.settings_snapshot(&key).pending);
}

#[test]
fn deferred_contention_discards_unsent_command_after_source_switch() {
    let (mut h, key, generation) = started_for_projection();
    h.settle_attached_settings(&key);
    let reads = h.command_count("get_entries");
    let runtime = h.worker.state.services.runtime.test_runtime();
    let guard = runtime.lock().unwrap();
    let deferred = h
        .worker
        .send_history_read(
            &key.session,
            SessionIntent::ReadHistory {
                anchor: HistoryAnchor::Head,
            },
        )
        .unwrap();
    assert!(deferred.is_none(), "real contention defers admission");
    h.worker
        .state
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .set_session_file(Some("/source/switched".into()));
    drop(guard);
    let mut changed = Vec::new();
    h.worker.advance_history_reads(Instant::now(), &mut changed);
    assert!(h.worker.state.history.deferred_history_reads.is_empty());
    assert!(h.worker.state.history.accepted_history_reads.is_empty());
    assert!(h.worker.state.history.history_refresh.is_empty());
    assert_eq!(h.command_count("get_entries"), reads, "unsent old command");
    assert!(changed.is_empty());
    let _ = generation;
}
