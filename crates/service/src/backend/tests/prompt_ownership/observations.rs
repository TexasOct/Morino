//! Live observation provenance is not prompt-history authority.
use octarium_agent_protocol::{
    AgentEnvelope, AgentEvent, AgentObservation, HistoryAnchor, SessionIntent,
};
use octarium_domain::{
    TimelineItem,
    session::{
        conversation::TimelineSource,
        event::SessionEvent,
        hook::{HookObservation, HookState},
        message::ExtensionNotificationLevel,
    },
};

use super::*;

fn observation(kind: usize) -> SessionEvent {
    match kind {
        0 => SessionEvent::Unknown {
            event_type: Some("startup/observation".into()),
            raw: serde_json::json!({"fixture":true}),
        },
        1 => SessionEvent::ExtensionNotification {
            message: "startup notification".into(),
            level: ExtensionNotificationLevel::Info,
            raw: serde_json::json!({"fixture":true}),
        },
        _ => SessionEvent::HookObserved(HookObservation {
            id: "startup-hook".into(),
            event_name: "sessionStart".into(),
            state: HookState::Running,
            entries: vec![],
            status_message: None,
            duration: None,
            live: true,
            raw: serde_json::json!({"fixture":true}),
        }),
    }
}

#[test]
fn startup_observations_preserve_prompt_history_in_both_capture_orders() {
    for kind in 0..3 {
        for before_capture in [false, true] {
            let mut h = harness();
            let key = open_and_attach(&mut h, "observation-history");
            let generation = h.worker.attached_generation(&key).unwrap();
            let before = h.command_count("prompt");
            let route = |h: &mut Harness| {
                let resource = h.worker.state.sessions.get_mut(&key.session).unwrap();
                let sources = resource.transcript_revision().sources;
                assert_eq!(
                    resource.route_runtime_event(AgentEnvelope {
                        observation: AgentObservation::synthetic(),
                        session_id: key.session.clone(),
                        generation,
                        kind: AgentEvent::Session(observation(kind)),
                    }),
                    octarium_sessions::resource::RoutedEvent::Applied
                );
                assert!(resource.transcript_revision().sources > sources);
            };
            if before_capture {
                route(&mut h);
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
                kind: RuntimeEventKind::Record(octarium_pi::protocol::decode_record(
                    serde_json::json!({
                        "type":"response", "id":request, "success":true,
                        "data":{"entries":[],"leafId":null}
                    }),
                )),
            });
            h.worker.state.services.runtime.request_poll();
            h.run_jobs();
            let runtime = h.worker.state.services.runtime.test_runtime();
            let held = runtime.lock().unwrap();
            let prompt = admit_test_prompt(&mut h, &key, "one observation-safe send");
            assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));
            if !before_capture {
                route(&mut h);
            }
            drop(held);
            h.worker.inner.pump();
            h.drain_runtime();
            let outcome = prompt.try_poll().unwrap();
            assert!(
                matches!(outcome, RequestPoll::Ready(Ok(CommandResult::Delivered(_)))),
                "kind={kind} before_capture={before_capture}: {outcome:?}"
            );
            assert_eq!(h.command_count("prompt"), before + 1);
            assert!(
                h.worker.state.sessions.sessions[&key.session]
                    .conversation()
                    .timeline
                    .iter()
                    .any(|row| match kind {
                        0 => matches!(row, TimelineItem::Unknown(_)),
                        1 => matches!(row, TimelineItem::Notification { .. }),
                        _ => matches!(row, TimelineItem::Hook(_)),
                    })
            );
            h.worker.inner.pump();
            h.drain_runtime();
            assert_eq!(h.command_count("prompt"), before + 1);
        }
    }
}

#[test]
fn routed_startup_observations_cannot_hide_history_or_cross_generation() {
    for kind in 0..3 {
        for history_changes in [false, true] {
            for foreign in [false, true] {
                let mut h = harness();
                let key = open_and_attach(&mut h, "observation-source-fences");
                let generation = h.worker.attached_generation(&key).unwrap();
                let before = h.command_count("prompt");
                h.trace.lock().unwrap().neutral_events.push(AgentEnvelope {
                    observation: AgentObservation::synthetic(),
                    session_id: key.session.clone(),
                    generation: generation + u64::from(foreign),
                    kind: AgentEvent::Session(observation(kind)),
                });
                if history_changes {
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
                        session_id: key.session.clone(), generation,
                        kind: RuntimeEventKind::Record(octarium_pi::protocol::decode_record(
                            serde_json::json!({"type":"response", "id":request, "success":true,
                                "data":{"entries":[{"type":"message","id":"advanced","parentId":null,
                                    "message":{"role":"user","content":"real changed history"}}],
                                    "leafId":"advanced"}}))),
                    });
                }
                h.worker.state.services.runtime.request_poll();
                h.run_jobs();
                let runtime = h.worker.state.services.runtime.test_runtime();
                let held = runtime.lock().unwrap();
                let prompt = admit_test_prompt(&mut h, &key, "guarded original prompt");
                assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));
                drop(held);
                h.worker.inner.pump();
                h.drain_runtime();
                let outcome = prompt.try_poll().unwrap();
                if history_changes {
                    assert!(matches!(outcome, RequestPoll::Ready(Err(error))
                        if error.code == ErrorCode::StaleRevision
                        && error.detail == "prompt history source advanced before acceptance"));
                } else {
                    assert!(
                        matches!(outcome, RequestPoll::Ready(Ok(CommandResult::Delivered(_)))),
                        "routed observation rejected prompt: {outcome:?}"
                    );
                }
                assert_eq!(
                    h.command_count("prompt"),
                    before + usize::from(!history_changes)
                );
                let observations = h.worker.state.sessions.sessions[&key.session]
                    .conversation()
                    .timeline
                    .iter()
                    .filter(|row| match kind {
                        0 => matches!(row, TimelineItem::Unknown(item)
                            if item.source == TimelineSource::Live),
                        1 => matches!(row, TimelineItem::Notification { .. }),
                        _ => matches!(row, TimelineItem::Hook(_)),
                    })
                    .count();
                assert_eq!(observations, usize::from(!foreign));
                h.worker.inner.pump();
                h.drain_runtime();
                assert_eq!(
                    h.command_count("prompt"),
                    before + usize::from(!history_changes)
                );
            }
        }
    }
}
