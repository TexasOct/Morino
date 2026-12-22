use super::{
    ClosePhase, CloseRequest, DecodedRecord, EventRejection, Instant, PiEvent, RoutedEvent,
    RpcResponse, RuntimeAttachError, RuntimeEventKind, RuntimeState, event, json, message_end,
    pi_event, resource,
};
use crate::domain::DiagnosticOrigin;
mod draft_continuity;
mod entry_appended;
mod extension_resolution;
mod hooks;
mod observation;
mod split_stream;

#[test]
fn neutral_unknown_origin_survives_routing_without_decoding_native_type() {
    let mut resource = resource("neutral-origin");
    resource.attach_runtime(1).unwrap();
    let raw = json!({"type":"wrong-native-type","content":"preserved"});
    let envelope = |generation| octarium_agent_protocol::AgentEnvelope {
        session_id: resource.session_id().clone(),
        generation,
        observation: octarium_agent_protocol::AgentObservation::synthetic(),
        kind: octarium_agent_protocol::AgentEvent::Unknown {
            origin: "adapter-declared-origin".into(),
            raw: raw.clone(),
        },
    };
    let stale = envelope(2);
    let genuine = envelope(1);
    assert_eq!(
        resource.route_runtime_event(stale),
        RoutedEvent::Rejected(EventRejection::StaleGeneration)
    );
    assert!(resource.conversation().timeline.is_empty());
    assert_eq!(resource.route_runtime_event(genuine), RoutedEvent::Applied);
    assert!(
        matches!(&resource.conversation().timeline[0], crate::domain::TimelineItem::Unknown(item)
        if item.label == "Unknown event: adapter-declared-origin" && item.raw == raw)
    );
}

#[test]
fn agent_end_and_compaction_preserve_busy_until_actual_settlement() {
    use crate::resource::routing::runtime_state_after;

    let mut state = RuntimeState::Running;
    for (event, expected) in [
        (
            PiEvent::AgentEnd { will_retry: false },
            RuntimeState::Running,
        ),
        (
            PiEvent::CompactionStart {
                raw: json!({"secret":"BODY"}),
            },
            RuntimeState::Compacting,
        ),
        (
            PiEvent::CompactionEnd {
                result: None,
                aborted: false,
                will_retry: false,
                error_message: None,
                raw: serde_json::Value::Null,
            },
            RuntimeState::Running,
        ),
        (PiEvent::AgentSettled, RuntimeState::Idle),
    ] {
        state = runtime_state_after(&event.into(), &state);
        assert_eq!(state, expected);
    }
}

#[test]
fn settled_runtime_release_retains_the_kept_draft() {
    let mut resource = resource("idle-release");
    resource.attach_runtime(1).unwrap();
    resource.drafts_mut().prompt = "kept draft".to_owned();
    resource.route_runtime_event((pi_event("idle-release", 1, PiEvent::AgentSettled)).into());
    // The idle-release worker applies this same resource transition after its
    // exact generation stop acknowledgement; timer/worker coverage stays in UI.
    resource.note_exit(None);
    assert_eq!(resource.runtime_state(), &RuntimeState::Dormant);
    assert_eq!(resource.drafts().prompt, "kept draft");
}

#[test]
fn failed_generation_exit_requires_actual_parent_settlement() {
    for settled in [false, true] {
        let mut resource = resource("failed-generation");
        resource.attach_runtime(1).unwrap();
        resource
            .route_runtime_event((pi_event("failed-generation", 1, PiEvent::AgentStart)).into());
        resource.route_runtime_event(
            (pi_event(
                "failed-generation",
                1,
                PiEvent::MessageEnd {
                    message: crate::pi::protocol::normalize_message(
                        json!({"role":"assistant","content":[],
                "stopReason":"error","errorMessage":"stream failed"}),
                    ),
                },
            ))
            .into(),
        );
        assert_eq!(
            resource.conversation().phase,
            crate::domain::ConversationPhase::Failed
        );
        assert!(!resource.has_finished_turn());
        if settled {
            resource.route_runtime_event(
                (pi_event("failed-generation", 1, PiEvent::AgentSettled)).into(),
            );
            assert_eq!(resource.runtime_state(), &RuntimeState::Idle);
            assert!(resource.has_finished_turn());
            assert!(!resource.has_active_work());
            assert_eq!(
                resource.request_close(Instant::now()),
                CloseRequest::ReleaseRuntime { generation: 1 }
            );
        }
        resource.note_exit(Some(0));
        assert_eq!(
            resource.conversation().phase,
            crate::domain::ConversationPhase::Failed
        );
        if settled {
            assert_eq!(resource.runtime_state(), &RuntimeState::Dormant);
        } else {
            assert!(matches!(
                resource.runtime_state(),
                RuntimeState::Crashed { .. }
            ));
        }
    }
}

#[test]
fn events_never_mutate_another_session_resource() {
    let mut first = resource("session-a");
    let mut second = resource("session-b");
    first.attach_runtime(1).unwrap();
    second.attach_runtime(1).unwrap();

    let intruder = pi_event(
        "session-a",
        1,
        PiEvent::Diagnostic {
            message: "for a".into(),
            origin: DiagnosticOrigin::Unspecified,
        },
    );
    assert_eq!(
        second.route_runtime_event((intruder).into()),
        RoutedEvent::Rejected(EventRejection::ForeignSession)
    );
    assert!(second.conversation().timeline.is_empty());
    assert_eq!(second.runtime_state(), &RuntimeState::Starting);

    let genuine = pi_event(
        "session-a",
        1,
        PiEvent::Diagnostic {
            message: "for a".into(),
            origin: DiagnosticOrigin::Unspecified,
        },
    );
    assert_eq!(
        first.route_runtime_event((genuine).into()),
        RoutedEvent::Applied
    );
    assert_eq!(first.conversation().timeline.len(), 1);
    assert!(second.conversation().timeline.is_empty());
}

#[test]
fn attaching_a_second_runtime_is_rejected() {
    let mut resource = resource("session-1");
    let lease = resource.attach_runtime(1).unwrap();
    assert_eq!(lease.generation(), 1);
    assert_eq!(resource.runtime_state(), &RuntimeState::Starting);
    assert_eq!(
        resource.attach_runtime(2),
        Err(RuntimeAttachError::AlreadyAttached { generation: 1 })
    );

    resource.note_exit(Some(0));
    assert!(!resource.has_runtime());
    assert!(resource.attach_runtime(2).is_ok());
}

#[test]
fn late_generation_events_are_rejected_after_a_runtime_replacement() {
    let mut resource = resource("session-1");
    resource.attach_runtime(1).unwrap();
    assert_eq!(
        resource.route_runtime_event((pi_event("session-1", 1, PiEvent::AgentStart)).into()),
        RoutedEvent::Applied
    );
    assert_eq!(resource.runtime_state(), &RuntimeState::Running);

    assert_eq!(
        resource.route_runtime_event(
            (event("session-1", 1, RuntimeEventKind::Exited { code: Some(3) })).into()
        ),
        RoutedEvent::RuntimeExited { code: Some(3) }
    );
    assert!(matches!(
        resource.runtime_state(),
        RuntimeState::Crashed { .. }
    ));

    resource.attach_runtime(2).unwrap();
    assert_eq!(
        resource.route_runtime_event((pi_event("session-1", 1, PiEvent::AgentStart)).into()),
        RoutedEvent::Rejected(EventRejection::StaleGeneration)
    );
    assert_eq!(
        resource.route_runtime_event((pi_event("session-1", 2, PiEvent::AgentStart)).into()),
        RoutedEvent::Applied
    );
    assert_eq!(resource.runtime_state(), &RuntimeState::Running);
}

#[test]
fn events_without_an_attached_runtime_are_stale() {
    let mut resource = resource("session-1");
    assert_eq!(
        resource.route_runtime_event((pi_event("session-1", 1, PiEvent::AgentStart)).into()),
        RoutedEvent::Rejected(EventRejection::StaleGeneration)
    );
    assert_eq!(resource.runtime_state(), &RuntimeState::Idle);
}

#[test]
fn inactive_resources_keep_applying_model_updates() {
    let mut resource = resource("session-1");
    resource.attach_runtime(1).unwrap();
    resource.set_active(false);
    resource.drafts_mut().prompt = "keep me".into();
    resource.set_expanded("entry-1", true);

    assert_eq!(
        resource.route_runtime_event((pi_event("session-1", 1, message_end("background"))).into()),
        RoutedEvent::Applied
    );
    assert_eq!(resource.conversation().timeline.len(), 1);
    assert!(!resource.is_active());
    assert!(!resource.mounts_conversation());
    assert_eq!(resource.drafts().prompt, "keep me");
    assert!(resource.is_expanded("entry-1"));
    assert_eq!(resource.runtime_state(), &RuntimeState::Starting);

    // The catalog runtime badge keeps updating while the panel is suspended.
    let original_content = resource.conversation().timeline.clone();
    assert_eq!(
        resource.route_runtime_event((pi_event("session-1", 1, PiEvent::AgentStart)).into()),
        RoutedEvent::Applied
    );
    assert_eq!(resource.runtime_state(), &RuntimeState::Running);

    let started = resource.conversation().work_started_at.unwrap();
    let before_settle = std::time::Instant::now();
    assert_eq!(
        resource.route_runtime_event((pi_event("session-1", 1, PiEvent::AgentSettled)).into()),
        RoutedEvent::Applied
    );
    assert_eq!(resource.runtime_state(), &RuntimeState::Idle);
    assert!(resource.summary().unread_activity);
    assert!(!resource.is_active());
    assert_eq!(resource.conversation().timeline.len(), 2);
    assert!(matches!(
        resource.conversation().timeline.last(),
        Some(crate::domain::TimelineItem::WorkDuration(_))
    ));
    assert_eq!(resource.conversation().work_started_at, None);
    let settled = resource.conversation().timeline.clone();
    assert_eq!(&settled[..1], original_content.as_slice());
    let crate::domain::TimelineItem::WorkDuration(elapsed) = settled[1] else {
        unreachable!()
    };
    assert!(elapsed >= before_settle.duration_since(started));
    assert!(elapsed <= started.elapsed());

    resource.set_active(true);
    assert!(!resource.summary().unread_activity);
    assert!(resource.mounts_conversation());
    assert!(!resource.uses_queue_drafts());
    assert_eq!(resource.conversation().timeline.len(), 2);
    assert_eq!(resource.conversation().timeline, settled);
    assert_eq!(resource.drafts().prompt, "keep me");
    assert!(resource.is_expanded("entry-1"));
}

#[test]
fn transport_diagnostics_and_unknown_records_land_in_the_owning_conversation() {
    let mut resource = resource("session-1");
    resource.attach_runtime(1).unwrap();

    assert_eq!(
        resource.route_runtime_event(
            (event("session-1", 1, RuntimeEventKind::Stderr("boom".into()))).into()
        ),
        RoutedEvent::Applied
    );
    assert_eq!(
        resource.route_runtime_event(
            (event(
                "session-1",
                1,
                RuntimeEventKind::MalformedRecord {
                    line: "{".into(),
                    error: "unexpected end of input".into(),
                }
            ))
            .into()
        ),
        RoutedEvent::Applied
    );
    assert_eq!(
        resource.route_runtime_event(
            (event(
                "session-1",
                1,
                RuntimeEventKind::Record(DecodedRecord::Unknown(json!({ "type": "brand_new" })))
            ))
            .into()
        ),
        RoutedEvent::Applied
    );

    let timeline = &resource.conversation().timeline;
    assert_eq!(timeline.len(), 3);
    assert_eq!(
        timeline[1],
        crate::domain::TimelineItem::Diagnostic {
            message: "Ignored malformed agent record: unexpected end of input. Record: {".into(),
            origin: DiagnosticOrigin::Unspecified,
        }
    );
    assert!(matches!(
        timeline.last(),
        Some(crate::domain::TimelineItem::Unknown(_))
    ));
}

#[test]
fn agent_diagnostics_are_user_readable_not_debug_shapes() {
    let mut resource = resource("session-1");
    resource.attach_runtime(1).unwrap();
    let cases = [
        (
            octarium_agent_protocol::AgentDiagnostic::Advisory {
                code: "codex_transport".into(),
                detail: "Codex request deadline exceeded; delivery is uncertain".into(),
            },
            "Codex request deadline exceeded; delivery is uncertain",
        ),
        (
            octarium_agent_protocol::AgentDiagnostic::Advisory {
                code: "acp_projection_ignored".into(),
                detail: String::new(),
            },
            "Agent advisory: acp_projection_ignored",
        ),
        (
            octarium_agent_protocol::AgentDiagnostic::MalformedFrame {
                detail: "bad json".into(),
            },
            "Malformed agent frame: bad json",
        ),
        (
            octarium_agent_protocol::AgentDiagnostic::TruncatedTail,
            "Agent output ended mid-frame",
        ),
        (
            octarium_agent_protocol::AgentDiagnostic::DroppedOutput { count: 3 },
            "Dropped 3 agent output event(s)",
        ),
    ];
    for (index, (diagnostic, expected)) in cases.into_iter().enumerate() {
        assert_eq!(
            resource.route_runtime_event(octarium_agent_protocol::AgentEnvelope {
                session_id: resource.session_id().clone(),
                generation: 1,
                observation: octarium_agent_protocol::AgentObservation::synthetic(),
                kind: octarium_agent_protocol::AgentEvent::Diagnostic(diagnostic),
            }),
            RoutedEvent::Applied
        );
        let message = match resource.conversation().timeline.last().unwrap() {
            crate::domain::TimelineItem::Diagnostic { message, origin } => {
                assert_eq!(*origin, DiagnosticOrigin::Unspecified);
                message
            }
            other => panic!("unexpected timeline item: {other:?}"),
        };
        assert_eq!(message, expected, "case {index}");
        assert!(!message.contains("Advisory {"));
        assert!(!message.contains("MalformedFrame {"));
    }
}

#[test]
fn rpc_responses_are_handed_back_without_touching_the_model() {
    let mut resource = resource("session-1");
    resource.attach_runtime(1).unwrap();
    let response = RpcResponse {
        id: Some("gui-1".into()),
        command: Some("get_state".into()),
        success: true,
        data: Some(json!({ "sessionId": "session-1" })),
        error: None,
        raw: json!({ "type": "response" }),
    };

    match resource.route_runtime_event(
        (event(
            "session-1",
            1,
            RuntimeEventKind::Record(DecodedRecord::Response(response.clone())),
        ))
        .into(),
    ) {
        RoutedEvent::RpcResponse(actual) => assert_eq!(*actual, response.into()),
        other => panic!("expected an RPC response handoff, got {other:?}"),
    }
    assert!(resource.conversation().timeline.is_empty());
    assert_eq!(resource.runtime_state(), &RuntimeState::Starting);
}

#[test]
fn idle_session_with_a_live_process_releases_its_generation_without_prompting() {
    let mut resource = resource("session-1");
    resource.attach_runtime(1).unwrap();
    assert_eq!(
        resource.route_runtime_event((pi_event("session-1", 1, PiEvent::AgentSettled)).into()),
        RoutedEvent::Applied
    );
    assert_eq!(resource.runtime_state(), &RuntimeState::Idle);
    assert!(!resource.has_active_work());

    let now = Instant::now();
    // No Stop and Close / Cancel prompt for an idle session.
    assert_eq!(
        resource.request_close(now),
        CloseRequest::ReleaseRuntime { generation: 1 }
    );
    assert!(!resource.is_disposed());
    assert!(
        resource.has_runtime(),
        "ownership is retained until the ack"
    );
    assert!(matches!(
        resource.close_phase(),
        ClosePhase::Stopping { generation: 1, .. }
    ));
    assert_eq!(resource.request_close(now), CloseRequest::AlreadyClosing);
    assert_eq!(
        resource.route_runtime_event((pi_event("session-1", 1, PiEvent::AgentStart)).into()),
        RoutedEvent::Rejected(EventRejection::Closing)
    );

    // A stop completion for another generation is ignored.
    assert!(!resource.note_stopped(2));
    assert!(resource.has_runtime());
    assert!(matches!(
        resource.close_phase(),
        ClosePhase::Stopping { generation: 1, .. }
    ));

    assert!(resource.note_stopped(1));
    assert!(resource.is_disposed());
    assert!(!resource.has_runtime());
}

#[test]
fn parent_settlement_is_observed_per_run_and_never_inherited_by_a_replacement() {
    let mut resource = resource("parent");
    resource.attach_runtime(1).unwrap();
    assert!(!resource.has_observed_parent_settlement());
    assert_eq!(
        resource.route_runtime_event((pi_event("parent", 1, PiEvent::AgentSettled)).into()),
        RoutedEvent::Applied
    );
    assert!(resource.has_observed_parent_settlement());
    assert_eq!(
        resource.route_runtime_event((pi_event("parent", 1, PiEvent::AgentStart)).into()),
        RoutedEvent::Applied
    );
    assert!(!resource.has_observed_parent_settlement());
    resource.route_runtime_event((pi_event("parent", 1, PiEvent::AgentSettled)).into());
    assert!(resource.has_observed_parent_settlement());
    resource.note_exit(Some(0));
    assert!(!resource.has_observed_parent_settlement());
    resource.attach_runtime(2).unwrap();
    assert!(!resource.has_observed_parent_settlement());
    assert_eq!(
        resource.route_runtime_event((pi_event("parent", 1, PiEvent::AgentSettled)).into()),
        RoutedEvent::Rejected(EventRejection::StaleGeneration)
    );
    assert!(!resource.has_observed_parent_settlement());
}

#[test]
fn backward_or_reused_attach_generations_are_rejected() {
    let mut resource = resource("session-1");
    resource.attach_runtime(1).unwrap();
    resource.note_exit(Some(0));
    assert!(!resource.has_runtime());

    assert_eq!(
        resource.attach_runtime(1),
        Err(RuntimeAttachError::StaleGeneration {
            generation: 1,
            latest: 1,
        })
    );
    assert_eq!(
        resource.attach_runtime(0),
        Err(RuntimeAttachError::StaleGeneration {
            generation: 0,
            latest: 1,
        })
    );

    let second = resource.attach_runtime(2).unwrap();
    assert_eq!(second.generation(), 2);
    resource.note_exit(Some(0));
    assert!(!resource.has_runtime());
    assert_eq!(
        resource.attach_runtime(2),
        Err(RuntimeAttachError::StaleGeneration {
            generation: 2,
            latest: 2,
        })
    );
    assert!(resource.attach_runtime(3).is_ok());
}

#[test]
fn observed_compaction_preserves_the_parent_until_settlement() {
    use octarium_domain::{ActivityState, session::event::SessionEvent};
    let mut r = resource("compact");
    r.attach_runtime(1).unwrap();
    let observed = |state| SessionEvent::CompactionObserved {
        source_id: "source".into(),
        state,
        raw: json!({}),
    };
    for (event, expected) in [
        (SessionEvent::AgentStart, RuntimeState::Running),
        (observed(ActivityState::Running), RuntimeState::Compacting),
        (observed(ActivityState::Succeeded), RuntimeState::Running),
        (observed(ActivityState::Running), RuntimeState::Running),
        (SessionEvent::AgentSettled, RuntimeState::Idle),
        (observed(ActivityState::Succeeded), RuntimeState::Idle),
    ] {
        r.route_runtime_event(octarium_agent_protocol::AgentEnvelope {
            session_id: r.session_id().clone(),
            generation: 1,
            observation: octarium_agent_protocol::AgentObservation::synthetic(),
            kind: octarium_agent_protocol::AgentEvent::Session(event),
        });
        assert_eq!(r.runtime_state(), &expected);
    }
}
