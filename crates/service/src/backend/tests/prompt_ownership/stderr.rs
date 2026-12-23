//! Stderr is presentation evidence, not authority to replace prompt history.
use octarium_agent_protocol::{AgentObservation, HistoryAnchor, SessionIntent};
use octarium_domain::SessionId;

use super::*;

#[test]
fn applied_stderr_preserves_unsent_prompt_and_duplicate_diagnostics_without_replay() {
    for (owner, generation_offset, copies) in
        [(true, 0, 1), (true, 0, 2), (false, 0, 1), (true, 1, 1)]
    {
        let mut h = harness();
        let key = open_and_attach(&mut h, "stderr-unsent");
        let generation = h.worker.attached_generation(&key).unwrap();
        let before = h.command_count("prompt");
        for _ in 0..copies {
            h.trace.lock().unwrap().events.push(RuntimeEvent {
                observation: AgentObservation::synthetic(),
                session_id: if owner {
                    key.session.clone()
                } else {
                    SessionId::new("foreign-stderr")
                },
                generation: generation.saturating_sub(generation_offset),
                kind: RuntimeEventKind::Stderr("startup stderr evidence".into()),
            });
        }
        h.worker.state.services.runtime.request_poll();
        h.run_jobs();
        let runtime = h.worker.state.services.runtime.test_runtime();
        let held = runtime.lock().unwrap();
        let prompt = admit_test_prompt(&mut h, &key, "exact pending prompt");
        assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));
        drop(held);
        h.worker.inner.pump();
        h.drain_runtime();
        let outcome = prompt.try_poll().unwrap();
        assert!(
            matches!(outcome, RequestPoll::Ready(Ok(CommandResult::Delivered(_)))),
            "stderr rejected prompt: {outcome:?}"
        );
        assert_eq!(h.command_count("prompt"), before + 1);
        let diagnostics = h.worker.state.sessions.sessions[&key.session].conversation().timeline.iter().filter(|item| matches!(item, octarium_domain::TimelineItem::Diagnostic { message, .. } if message == "startup stderr evidence")).count();
        assert_eq!(
            diagnostics,
            if owner && generation_offset == 0 {
                copies
            } else {
                0
            }
        );
        h.worker.inner.pump();
        h.drain_runtime();
        assert_eq!(h.command_count("prompt"), before + 1);
    }
}

#[test]
fn stderr_cannot_launder_an_earlier_real_history_change() {
    for stale_stderr in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "history-before-stderr");
        let generation = h.worker.attached_generation(&key).unwrap();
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
        h.trace.lock().unwrap().events.extend([
            RuntimeEvent {
                observation: AgentObservation::synthetic(),
                session_id: key.session.clone(),
                generation,
                kind: RuntimeEventKind::Record(octarium_pi::protocol::decode_record(serde_json::json!({
                    "type":"response", "id":request, "success":true,
                    "data":{"entries":[{"type":"message","id":"new-history","parentId":null,"message":{"role":"user","content":"new authoritative history"}}],"leafId":"new-history"}
                }))),
            },
            RuntimeEvent {
                observation: AgentObservation::synthetic(),
                session_id: key.session.clone(),
                generation: generation.saturating_sub(u64::from(stale_stderr)),
                kind: RuntimeEventKind::Stderr("later stderr must not hide history".into()),
            },
        ]);
        h.worker.state.services.runtime.request_poll();
        h.run_jobs();
        let runtime = h.worker.state.services.runtime.test_runtime();
        let held = runtime.lock().unwrap();
        let prompt = admit_test_prompt(&mut h, &key, "must not use changed history");
        assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));
        drop(held);
        h.worker.inner.pump();
        h.drain_runtime();
        let outcome = prompt.try_poll().unwrap();
        assert!(
            matches!(outcome, RequestPoll::Ready(Err(error)) if error.code == ErrorCode::StaleRevision && error.detail == "prompt history source advanced before acceptance")
        );
        assert_eq!(h.command_count("prompt"), before);
        h.worker.inner.pump();
        h.drain_runtime();
        assert_eq!(h.command_count("prompt"), before);
    }
}
