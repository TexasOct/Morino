//! An empty Full replay that clears prior authority must still invalidate.
use octarium_agent_protocol::{AgentObservation, HistoryAnchor, SessionIntent};

use super::*;

#[test]
fn empty_full_replay_clearing_existing_history_still_rejects_unsent_prompt() {
    for hidden in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "empty-clears-existing");
        let generation = h.worker.attached_generation(&key).unwrap();
        let prior = h
            .worker
            .send_history_read(
                &key.session,
                SessionIntent::ReadHistory {
                    anchor: HistoryAnchor::Head,
                },
            )
            .unwrap()
            .expect("accepted history read");
        let entry = if hidden {
            serde_json::json!({"type":"custom","id":"retained","parentId":null,"customType":"private","data":{"evidence":true}})
        } else {
            serde_json::json!({"type":"message","id":"retained","parentId":null,"message":{"role":"user","content":"retained history"}})
        };
        h.reply(
            &key,
            generation,
            &prior,
            true,
            Some(serde_json::json!({"entries":[entry],"leafId":"retained"})),
        );
        assert!(
            !h.worker.state.sessions.sessions[&key.session]
                .conversation()
                .history_entries
                .is_empty()
        );
        let before = h.command_count("prompt");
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
                "type":"response", "id":request, "success":true, "data":{"entries":[],"leafId":null}
            }))),
        });
        h.worker.state.services.runtime.request_poll();
        h.run_jobs();
        let runtime = h.worker.state.services.runtime.test_runtime();
        let held = runtime.lock().unwrap();
        let prompt = admit_test_prompt(&mut h, &key, "must not use removed history");
        assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));
        drop(held);
        h.worker.inner.pump();
        h.drain_runtime();
        assert!(
            matches!(prompt.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::StaleRevision)
        );
        assert_eq!(h.command_count("prompt"), before);
        assert!(
            h.worker.state.sessions.sessions[&key.session]
                .conversation()
                .history_entries
                .is_empty()
        );
    }
}
