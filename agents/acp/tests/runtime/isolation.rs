use octarium_domain::session::{
    event::SessionEvent,
    permission::{PermissionConsumer, PermissionDecision},
};

use super::*;

fn scoped_response(
    events: &[AgentEnvelope],
    session: &SessionId,
    receipt: &Receipt,
) -> AgentResponse {
    let events = events
        .iter()
        .filter(|e| &e.session_id == session)
        .cloned()
        .collect::<Vec<_>>();
    response_for(&events, receipt)
}

fn selection(host: &mut dyn AgentRuntimeHost, session: &SessionId) -> SessionSelection {
    let receipt = host.send(session, SessionIntent::ReadSelection).unwrap();
    let ResponsePayload::Selection(Ok(selection)) =
        scoped_response(&host.poll(), session, &receipt).payload
    else {
        panic!("missing session selection")
    };
    selection
}

#[test]
fn one_registration_host_isolates_fresh_sessions_and_retains_stopped_identity() {
    let workspace = tempfile::tempdir().unwrap();
    let mut host = agent::registration(config("isolated-config-settings"))
        .factory
        .host();
    let (tx, rx) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let a = SessionId::new("isolated-a");
    let b = SessionId::new("isolated-b");
    let started_a = host
        .start(AgentLaunchRequest::new(a.clone(), workspace.path()))
        .unwrap();
    let started_b = host
        .start(AgentLaunchRequest::new(b.clone(), workspace.path()))
        .expect("a second fresh ACP session must not replace or resume the first");
    assert_ne!(
        started_a.native, started_b.native,
        "independent remote session/process"
    );
    assert!(host.status(&a).is_running() && host.status(&b).is_running());
    assert_eq!(selection(host.as_mut(), &a).model.unwrap().id, "model-b");
    assert_eq!(selection(host.as_mut(), &b).model.unwrap().id, "model-b");
    let changed = host
        .send(
            &a,
            SessionIntent::SetModel {
                model: ModelIdentity::new(agent::KEY, "model-a"),
            },
        )
        .unwrap();
    let events = pump(host.as_mut(), &rx, |events| {
        events.iter().any(|e| e.session_id == a && matches!(&e.kind, AgentEvent::Response(r) if r.id.as_deref() == Some(changed.as_str())))
    });
    assert!(scoped_response(&events, &a, &changed).success);
    assert!(
        events.iter().all(|e| e.session_id == a),
        "A mutation cannot publish B facts"
    );
    assert_eq!(selection(host.as_mut(), &a).model.unwrap().id, "model-a");
    assert_eq!(selection(host.as_mut(), &b).model.unwrap().id, "model-b");
    let send = |host: &mut dyn AgentRuntimeHost, session: &SessionId, text: &str| {
        host.send(
            session,
            SessionIntent::Prompt {
                text: text.into(),
                images: vec![],
                delivery: PromptDelivery::Now,
            },
        )
        .unwrap()
    };
    let prompt_a = send(host.as_mut(), &a, "A private prompt");
    let prompt_b = send(host.as_mut(), &b, "B private prompt");
    let events = pump(host.as_mut(), &rx, |events| {
        [&a, &b].iter().all(|id| {
            events.iter().any(|e| {
                &e.session_id == *id
                    && matches!(e.kind, AgentEvent::Session(SessionEvent::AgentSettled))
            })
        })
    });
    assert!(scoped_response(&events, &a, &prompt_a).success);
    assert!(scoped_response(&events, &b, &prompt_b).success);
    for (id, own, other) in [
        (&a, "A private prompt", "B private prompt"),
        (&b, "B private prompt", "A private prompt"),
    ] {
        let read = host
            .send(
                id,
                SessionIntent::ReadHistory {
                    anchor: HistoryAnchor::Head,
                },
            )
            .unwrap();
        let ResponsePayload::History(Some(history)) =
            scoped_response(&host.poll(), id, &read).payload
        else {
            panic!("history missing")
        };
        let history = format!("{history:?}");
        assert!(history.contains(own));
        assert!(!history.contains(other));
    }
    let unknown = SessionId::new("not-started");
    {
        let custody = host.queue_custody().unwrap();
        assert!(custody.reserve(&a, started_a.generation));
        assert!(!custody.reserve(&unknown, started_a.generation));
        assert!(custody.hold_dispatch(&unknown, 1).is_none());
        assert!(custody.dispatch_gate(&b, 2).is_none());
    }
    assert!(host.stop(&a, Duration::from_secs(3)).is_terminal());
    let terminal = host.poll();
    assert!(
        terminal
            .iter()
            .any(|e| e.session_id == a && matches!(e.kind, AgentEvent::Exited { .. }))
    );
    assert!(
        terminal.iter().all(|e| e.session_id != b),
        "stopping A cannot settle B"
    );
    assert!(
        host.queue_custody()
            .unwrap()
            .drained(&a, started_a.generation)
    );
    assert!(
        !host
            .queue_custody()
            .unwrap()
            .drained(&b, started_b.generation)
    );
    host.queue_custody()
        .unwrap()
        .release(&a, started_a.generation);
    assert!(host.status(&b).is_running());
    let again = send(host.as_mut(), &b, "B after A stopped");
    let events = pump(host.as_mut(), &rx, |events| {
        events.iter().any(|e| {
            e.session_id == b && matches!(e.kind, AgentEvent::Session(SessionEvent::AgentSettled))
        })
    });
    assert!(scoped_response(&events, &b, &again).success);
    assert!(events.iter().all(|e| e.session_id == b));
    assert!(matches!(
        host.start(AgentLaunchRequest::new(a.clone(), workspace.path())),
        Err(AgentStartError::InvalidResume { .. })
    ));
    let mut foreign_resume = AgentLaunchRequest::new(a.clone(), workspace.path());
    foreign_resume.resume = Some(started_b.native.locator);
    assert!(
        matches!(
            host.start(foreign_resume),
            Err(AgentStartError::InvalidResume { .. })
        ),
        "stopped A cannot adopt B's native identity"
    );
    let mut resume = AgentLaunchRequest::new(a.clone(), workspace.path());
    resume.resume = Some(started_a.native.locator.clone());
    let restored = host
        .start(resume)
        .expect("an explicitly requested exact native session may be restored");
    assert_eq!(restored.native, started_a.native);
    assert!(restored.generation > started_a.generation);
    assert!(
        host.status(&b).is_running(),
        "restoring A must not replace B"
    );
    assert!(host.stop(&a, Duration::from_secs(3)).is_terminal());
    let c = SessionId::new("isolated-c");
    assert!(
        host.start(AgentLaunchRequest::new(c.clone(), workspace.path()))
            .is_ok()
    );
    assert!(host.stop(&b, Duration::from_secs(3)).is_terminal());
    assert!(host.stop(&c, Duration::from_secs(3)).is_terminal());
}

#[test]
fn equal_permission_tokens_are_owned_by_their_original_local_session() {
    let directory = tempfile::tempdir().unwrap();
    let mut host = agent::registration(config("isolated-permission-interactive"))
        .factory
        .host();
    let consumer = PermissionConsumer::default();
    let _interest = consumer.acquire();
    host.set_permission_consumer(consumer);
    let (tx, rx) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let a = SessionId::new("permission-a");
    let b = SessionId::new("permission-b");
    for session in [&a, &b] {
        host.start(AgentLaunchRequest::new(session.clone(), directory.path()))
            .unwrap();
        host.send(
            session,
            SessionIntent::Prompt {
                text: format!("private {session}"),
                images: vec![],
                delivery: PromptDelivery::Now,
            },
        )
        .unwrap();
    }
    let requested = pump(host.as_mut(), &rx, |events| {
        [&a, &b].iter().all(|session| {
            events.iter().any(|event| {
                &event.session_id == *session
                    && matches!(event.kind, AgentEvent::PermissionRequested(_))
            })
        })
    });
    let request = |session: &SessionId| {
        requested
            .iter()
            .find_map(|event| {
                if &event.session_id != session {
                    return None;
                }
                if let AgentEvent::PermissionRequested(request) = &event.kind {
                    Some(request.clone())
                } else {
                    None
                }
            })
            .unwrap()
    };
    let request_a = request(&a);
    let request_b = request(&b);
    assert_eq!(
        request_a.id, request_b.id,
        "equal per-process tokens must not be global authority"
    );
    host.send(
        &a,
        SessionIntent::DecidePermission {
            request: request_a.id.clone(),
            decision: PermissionDecision::Select("deny".into()),
        },
    )
    .unwrap();
    let a_done = pump(host.as_mut(), &rx, |events| {
        events.iter().any(|event| {
            event.session_id == a
                && matches!(event.kind, AgentEvent::Session(SessionEvent::AgentSettled))
        })
    });
    assert!(a_done.iter().any(|event| event.session_id == a && matches!(&event.kind, AgentEvent::PermissionSettled { request, .. } if request == &request_a.id)));
    assert!(!a_done.iter().any(|event| event.session_id == b
        && matches!(
            event.kind,
            AgentEvent::PermissionSettled { .. } | AgentEvent::Session(SessionEvent::AgentSettled)
        )));
    assert!(host.stop(&a, Duration::from_secs(3)).is_terminal());
    host.poll();
    let reply = host
        .send(
            &b,
            SessionIntent::DecidePermission {
                request: request_b.id,
                decision: PermissionDecision::Select("allow".into()),
            },
        )
        .expect("A decision and stop must leave B's responder live");
    let b_done = pump(host.as_mut(), &rx, |events| {
        events.iter().any(|event| {
            event.session_id == b
                && matches!(event.kind, AgentEvent::Session(SessionEvent::AgentSettled))
        })
    });
    assert!(scoped_response(&b_done, &b, &reply).success);
    assert!(host.stop(&b, Duration::from_secs(3)).is_terminal());
}

#[test]
fn generation_equal_dispatch_gates_and_holds_do_not_cross_local_sessions() {
    let directory = tempfile::tempdir().unwrap();
    let mut host = agent::registration(config("isolated-complete"))
        .factory
        .host();
    let (tx, rx) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let a = SessionId::new("gate-a");
    let b = SessionId::new("gate-b");
    for session in [&a, &b] {
        host.start(AgentLaunchRequest::new(session.clone(), directory.path()))
            .unwrap();
    }
    let a_revision = selection(host.as_mut(), &a).settings.unwrap().revision;
    let b_revision = selection(host.as_mut(), &b).settings.unwrap().revision;
    let hold = host.queue_custody().unwrap().hold_dispatch(&a, 1).unwrap();
    let gate_a = host.queue_custody().unwrap().dispatch_gate(&a, 1).unwrap();
    let gate_b = host.queue_custody().unwrap().dispatch_gate(&b, 1).unwrap();
    gate_a.set_authority(Some(a_revision), true);
    gate_b.set_authority(Some(b_revision), true);
    let mut receipts = Vec::new();
    for session in [&a, &b] {
        receipts.push(
            host.send(
                session,
                SessionIntent::Prompt {
                    text: format!("queued {session}"),
                    images: vec![],
                    delivery: PromptDelivery::FollowUp,
                },
            )
            .unwrap(),
        );
    }
    let b_done = pump(host.as_mut(), &rx, |events| {
        events.iter().any(|event| {
            event.session_id == b
                && matches!(event.kind, AgentEvent::Session(SessionEvent::AgentSettled))
        })
    });
    assert!(b_done.iter().any(|event| event.session_id == b && matches!(&event.kind, AgentEvent::PromptDispatched { receipt } if receipt == &receipts[1])));
    assert!(
        !b_done.iter().any(|event| event.session_id == a
            && matches!(event.kind, AgentEvent::PromptDispatched { .. }))
    );
    gate_b.set_authority(None, false);
    drop(hold);
    let a_done = pump(host.as_mut(), &rx, |events| {
        events.iter().any(|event| {
            event.session_id == a
                && matches!(event.kind, AgentEvent::Session(SessionEvent::AgentSettled))
        })
    });
    assert!(a_done.iter().any(|event| event.session_id == a && matches!(&event.kind, AgentEvent::PromptDispatched { receipt } if receipt == &receipts[0])));
    for session in [&a, &b] {
        assert!(host.stop(session, Duration::from_secs(3)).is_terminal());
    }
}
