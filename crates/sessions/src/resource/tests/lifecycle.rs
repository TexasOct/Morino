use super::{
    ClosePhase, CloseRequest, CloseStateError, ComposerMode, DEFAULT_STOP_GRACE, EventRejection,
    Instant, PiEvent, RoutedEvent, RuntimeAttachError, RuntimeEventKind, RuntimeState,
    StopDirective, event, pi_event, queue_update, resource,
};

#[test]
fn working_states_keep_queued_delivery_without_changing_close_semantics() {
    let mut resource = resource("session-1");
    for state in [
        RuntimeState::Running,
        RuntimeState::WaitingForInput,
        RuntimeState::Retrying,
        RuntimeState::Compacting,
        RuntimeState::Stopping,
    ] {
        resource.set_runtime_state(state);
        assert!(resource.uses_queue_drafts());
        assert!(resource.has_active_work());
    }
    for state in [
        RuntimeState::Dormant,
        RuntimeState::Idle,
        RuntimeState::Crashed {
            reason: "exited".into(),
        },
    ] {
        resource.set_runtime_state(state);
        assert!(!resource.uses_queue_drafts());
    }
}

#[test]
fn idle_close_releases_immediately_and_rejects_late_events() {
    let mut resource = resource("session-1");
    let now = Instant::now();
    assert_eq!(
        resource.request_close(now),
        CloseRequest::ReleaseImmediately
    );
    assert!(resource.is_disposed());
    assert!(matches!(resource.close_phase(), ClosePhase::Closed));
    assert_eq!(resource.request_close(now), CloseRequest::AlreadyClosing);
    assert_eq!(
        resource.route_runtime_event((pi_event("session-1", 1, PiEvent::AgentStart)).into()),
        RoutedEvent::Rejected(EventRejection::Disposed)
    );
    assert_eq!(
        resource.attach_runtime(1),
        Err(RuntimeAttachError::Disposed)
    );
    assert_eq!(
        resource.confirm_stop_and_close(Instant::now()),
        Err(CloseStateError::Released)
    );
    assert!(!resource.note_stopped(1));
    assert!(!resource.cancel_close());
}

#[test]
fn canceling_an_active_close_leaves_everything_unchanged() {
    let mut resource = resource("session-1");
    resource.attach_runtime(1).unwrap();
    resource.drafts_mut().prompt = "half typed".into();
    resource.set_composer_mode(ComposerMode::FollowUp);

    let now = Instant::now();
    assert_eq!(resource.request_close(now), CloseRequest::AwaitDecision);
    assert!(matches!(
        resource.close_phase(),
        ClosePhase::Decision {
            generation: Some(1)
        }
    ));
    assert_eq!(resource.request_close(now), CloseRequest::AlreadyClosing);
    assert_eq!(resource.runtime_generation(), Some(1));
    assert_eq!(resource.runtime_state(), &RuntimeState::Starting);
    assert_eq!(resource.drafts().prompt, "half typed");
    assert_eq!(resource.composer_mode(), ComposerMode::FollowUp);

    assert!(resource.cancel_close());
    assert_eq!(resource.close_phase(), ClosePhase::Open);
    assert!(!resource.cancel_close());
    assert_eq!(resource.runtime_generation(), Some(1));
    assert_eq!(resource.runtime_state(), &RuntimeState::Starting);
    assert_eq!(resource.drafts().prompt, "half typed");
    assert_eq!(resource.composer_mode(), ComposerMode::FollowUp);
    assert_eq!(resource.request_close(now), CloseRequest::AwaitDecision);

    let restored = resource.cancel_close();
    assert!(restored);
    assert_eq!(
        resource.route_runtime_event((pi_event("session-1", 1, PiEvent::AgentSettled)).into()),
        RoutedEvent::Applied
    );
    assert_eq!(resource.runtime_state(), &RuntimeState::Idle);
}

#[test]
fn stop_and_close_waits_for_its_bounded_deadline_then_requires_a_forced_stop() {
    let mut resource = resource("session-1");
    resource.attach_runtime(1).unwrap();
    let requested = Instant::now();
    assert_eq!(
        resource.request_close(requested),
        CloseRequest::AwaitDecision
    );
    assert_eq!(
        resource.confirm_stop_and_close(requested).unwrap(),
        StopDirective::Stop { generation: 1 }
    );
    assert_eq!(resource.runtime_state(), &RuntimeState::Stopping);
    let ClosePhase::Stopping {
        generation,
        deadline,
    } = resource.close_phase()
    else {
        panic!("expected a bounded stop phase");
    };
    assert_eq!(generation, 1);
    assert_eq!(deadline, requested + DEFAULT_STOP_GRACE);

    let after_deadline = requested + DEFAULT_STOP_GRACE;
    assert_eq!(
        resource.confirm_stop_and_close(after_deadline).unwrap(),
        StopDirective::AlreadyStopping
    );

    // Late events during the stop no longer reshape the model.
    assert_eq!(
        resource.route_runtime_event(
            (pi_event(
                "session-1",
                1,
                PiEvent::Diagnostic {
                    message: "late".into(),
                    origin: octarium_domain::DiagnosticOrigin::Unspecified,
                },
            ))
            .into()
        ),
        RoutedEvent::Rejected(EventRejection::Closing)
    );
    assert!(resource.conversation().timeline.is_empty());

    assert!(resource.note_stopped(1));
    assert_eq!(resource.close_phase(), ClosePhase::Closed);
    assert!(!resource.note_stopped(1));
    assert_eq!(
        resource.route_runtime_event((pi_event("session-1", 1, PiEvent::AgentStart)).into()),
        RoutedEvent::Rejected(EventRejection::Disposed)
    );
}

#[test]
fn a_graceful_stop_inside_its_deadline_releases_after_note_stopped() {
    let mut resource = resource("session-1");
    resource.attach_runtime(1).unwrap();
    let now = Instant::now();
    assert_eq!(resource.request_close(now), CloseRequest::AwaitDecision);
    assert_eq!(
        resource.confirm_stop_and_close(now).unwrap(),
        StopDirective::Stop { generation: 1 }
    );
    assert!(resource.note_stopped(1));
    assert!(resource.is_disposed());
}

#[test]
fn queued_work_without_a_live_process_releases_without_a_stop_command() {
    let mut resource = resource("session-1");
    resource.attach_runtime(1).unwrap();
    assert_eq!(
        resource.route_runtime_event((pi_event("session-1", 1, queue_update(&["queued"]))).into()),
        RoutedEvent::Applied
    );
    assert_eq!(
        resource.route_runtime_event(
            (event("session-1", 1, RuntimeEventKind::Exited { code: Some(9) })).into()
        ),
        RoutedEvent::RuntimeExited { code: Some(9) }
    );
    assert!(matches!(
        resource.runtime_state(),
        RuntimeState::Crashed { .. }
    ));

    assert_eq!(
        resource.request_close(Instant::now()),
        CloseRequest::AwaitDecision
    );
    assert!(matches!(
        resource.close_phase(),
        ClosePhase::Decision { generation: None }
    ));
    assert_eq!(
        resource.confirm_stop_and_close(Instant::now()).unwrap(),
        StopDirective::ReleaseImmediately
    );
    assert!(resource.is_disposed());
}

#[test]
fn stopping_never_lands_in_an_undecided_state() {
    let mut resource = resource("session-1");
    let now = Instant::now();
    assert_eq!(
        resource.confirm_stop_and_close(now),
        Err(CloseStateError::NoDecisionPending)
    );
    assert_eq!(resource.close_phase(), ClosePhase::Open);
}

#[test]
fn attach_is_rejected_while_a_close_decision_is_pending() {
    let mut resource = resource("session-1");
    resource.attach_runtime(1).unwrap();
    let now = Instant::now();
    assert_eq!(resource.request_close(now), CloseRequest::AwaitDecision);
    assert!(matches!(
        resource.close_phase(),
        ClosePhase::Decision {
            generation: Some(1)
        }
    ));

    // The pending decision owns the runtime decision; a restart must wait
    // for Cancel or Stop and Close.
    assert_eq!(resource.attach_runtime(2), Err(RuntimeAttachError::Closing));
    assert_eq!(resource.runtime_generation(), Some(1));
    assert_eq!(resource.runtime_state(), &RuntimeState::Starting);

    // Canceling keeps the existing runtime, so a second runtime is still
    // rejected until the caller detaches the first one.
    assert!(resource.cancel_close());
    assert_eq!(
        resource.attach_runtime(2),
        Err(RuntimeAttachError::AlreadyAttached { generation: 1 })
    );
    resource.note_exit(Some(0));
    assert!(resource.attach_runtime(2).is_ok());
    assert_eq!(resource.runtime_generation(), Some(2));
}

#[test]
fn exit_during_the_close_decision_releases_without_stopping_the_dead_generation() {
    let mut resource = resource("session-1");
    resource.attach_runtime(1).unwrap();
    let now = Instant::now();
    assert_eq!(resource.request_close(now), CloseRequest::AwaitDecision);

    // The process dies while the user is still deciding.
    assert_eq!(
        resource.route_runtime_event(
            (event("session-1", 1, RuntimeEventKind::Exited { code: Some(7) })).into()
        ),
        RoutedEvent::RuntimeExited { code: Some(7) }
    );
    assert!(!resource.has_runtime());
    assert_eq!(resource.runtime_state(), &RuntimeState::Dormant);
    assert!(matches!(
        resource.close_phase(),
        ClosePhase::Decision {
            generation: Some(1)
        }
    ));

    // Confirmation must consult the current lease, not the cached
    // generation, so it does not issue a stop for a dead process.
    assert_eq!(
        resource.confirm_stop_and_close(now).unwrap(),
        StopDirective::ReleaseImmediately
    );
    assert!(resource.is_disposed());
    assert!(!resource.has_runtime());
}

#[test]
fn canceling_an_exited_decision_does_not_resurrect_the_runtime() {
    let mut resource = resource("session-1");
    resource.attach_runtime(1).unwrap();
    let now = Instant::now();
    assert_eq!(resource.request_close(now), CloseRequest::AwaitDecision);
    assert_eq!(
        resource.route_runtime_event(
            (event("session-1", 1, RuntimeEventKind::Exited { code: None })).into()
        ),
        RoutedEvent::RuntimeExited { code: None }
    );

    assert!(resource.cancel_close());
    assert_eq!(resource.close_phase(), ClosePhase::Open);
    assert!(!resource.has_runtime());
    assert_eq!(resource.runtime_generation(), None);
    assert!(!resource.mounts_conversation());

    // A genuinely new generation is the only way back to a live runtime.
    assert!(resource.attach_runtime(2).is_ok());
    assert_eq!(resource.runtime_generation(), Some(2));
}

#[test]
fn stale_callbacks_cannot_detach_or_close_a_replacement() {
    let mut resource = resource("session-1");
    let first = resource.attach_runtime(1).unwrap();
    assert_eq!(
        resource.route_runtime_event(
            (event("session-1", 1, RuntimeEventKind::Exited { code: Some(0) })).into()
        ),
        RoutedEvent::RuntimeExited { code: Some(0) }
    );
    // Already detached by the exit; a late exit for the superseded generation
    // must not clear the replacement.
    let second = resource.attach_runtime(2).unwrap();
    assert_eq!(
        resource.route_runtime_event(
            (event("session-1", 1, RuntimeEventKind::Exited { code: Some(0) })).into()
        ),
        RoutedEvent::Rejected(EventRejection::StaleGeneration)
    );
    assert!(resource.has_runtime());
    assert_eq!(resource.runtime_generation(), Some(2));

    let now = Instant::now();
    assert_eq!(resource.request_close(now), CloseRequest::AwaitDecision);
    assert_eq!(
        resource.confirm_stop_and_close(now).unwrap(),
        StopDirective::Stop { generation: 2 }
    );

    // A completion for the superseded generation must not close this one.
    assert!(!resource.note_stopped(first.generation()));
    assert!(resource.has_runtime());
    assert!(!resource.is_disposed());

    assert_eq!(second.generation(), 2);
    assert!(resource.note_stopped(second.generation()));
    assert!(resource.is_disposed());
}
