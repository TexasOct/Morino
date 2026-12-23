//! A correlated empty read of already-empty history is not a source change.
use octarium_agent_protocol::{AgentObservation, HistoryAnchor, SessionIntent};

use super::*;

mod clearing;

#[test]
fn empty_history_confirmation_cannot_reject_an_unsent_prompt() {
    for diagnostic_before_history in [None, Some(true), Some(false)] {
        assert_empty_confirmation(diagnostic_before_history);
    }
}

fn assert_empty_confirmation(diagnostic_before_history: Option<bool>) {
    let mut h = harness();
    let key = open_and_attach(&mut h, "empty-history-confirmation");
    let generation = h.worker.attached_generation(&key).unwrap();
    let before = h.command_count("prompt");
    assert!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .history_entries
            .is_empty()
    );
    // A retained startup diagnostic is not authoritative history. This order
    // used to invalidate the slot when the following empty read was projected.
    let diagnostic = || RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: key.session.clone(),
        generation,
        kind: RuntimeEventKind::Stderr("startup around empty history".into()),
    };
    if diagnostic_before_history == Some(true) {
        h.trace.lock().unwrap().events.push(diagnostic());
    }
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
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: key.session.clone(),
        generation,
        kind: RuntimeEventKind::Record(octarium_pi::protocol::decode_record(serde_json::json!({
            "type":"response", "id":request, "success":true,
            "data":{"entries":[],"leafId":null}
        }))),
    });
    if diagnostic_before_history == Some(false) {
        h.trace.lock().unwrap().events.push(diagnostic());
    }
    h.worker.state.services.runtime.request_poll();
    h.run_jobs(); // correlated batch is ready, but not yet projected
    let runtime = h.worker.state.services.runtime.test_runtime();
    let held = runtime.lock().unwrap();
    let prompt = admit_test_prompt(&mut h, &key, "exact pending prompt");
    assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));
    assert_eq!(h.command_count("prompt"), before);
    drop(held);
    h.worker.inner.pump();
    h.drain_runtime();
    let outcome = prompt.try_poll().unwrap();
    assert!(
        matches!(outcome, RequestPoll::Ready(Ok(CommandResult::Delivered(_)))),
        "empty confirmation rejected unchanged source: {outcome:?}"
    );
    assert_eq!(h.command_count("prompt"), before + 1);
    if diagnostic_before_history.is_some() {
        assert!(h.worker.state.sessions.sessions[&key.session].conversation().timeline.iter().any(
            |item| matches!(item, octarium_domain::TimelineItem::Diagnostic { message, .. } if message == "startup around empty history")
        ));
    }
    h.worker.inner.pump();
    h.drain_runtime();
    assert_eq!(h.command_count("prompt"), before + 1);
}
