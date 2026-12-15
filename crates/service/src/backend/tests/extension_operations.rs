use super::*;

#[test]
fn respond_to_extension_requires_a_current_lease() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "ext-1");
    let generation = h.worker.attached_generation(&key).unwrap();
    let lease = octarium_api::identity::RuntimeLease {
        service: h.backend.identity(),
        session: key.clone(),
        generation,
    };
    let version = routed_extension(&mut h, &key, "ext-req-1", "confirm", None);

    let respond = h
        .backend
        .command(Command::RespondToExtension {
            lease: lease.clone(),
            request: "ext-req-1".into(),
            version,
            answer: octarium_api::commands::ExtensionAnswer::Confirm(true),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(octarium_api::CommandResult::Applied { .. })) =
        respond.try_poll().unwrap()
    else {
        panic!("expected an extension acknowledgement");
    };

    // A wrong generation cannot answer the extension.
    let mut wrong = lease;
    wrong.generation = wrong.generation.wrapping_add(3);
    let refused = h
        .backend
        .command(Command::RespondToExtension {
            lease: wrong,
            request: "ext-req-1".into(),
            version,
            answer: octarium_api::commands::ExtensionAnswer::Cancel,
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Err(error)) = refused.try_poll().unwrap() else {
        panic!("expected a stale refusal");
    };
    assert_eq!(error.code, ErrorCode::StaleGeneration);
}

#[test]
fn extension_dialog_methods_use_dedicated_wire_shape_and_coherent_publication() {
    use octarium_api::{
        commands::ExtensionAnswer,
        events::{BackendEvent, SubscriptionPoll},
    };
    for (method, answer, payload) in [
        (
            "select",
            ExtensionAnswer::Text("  選択 🦀\n".into()),
            serde_json::json!({"value":"  選択 🦀\n"}),
        ),
        (
            "input",
            ExtensionAnswer::Text("".into()),
            serde_json::json!({"value":""}),
        ),
        (
            "editor",
            ExtensionAnswer::Text("\t\n".into()),
            serde_json::json!({"value":"\t\n"}),
        ),
        (
            "confirm",
            ExtensionAnswer::Confirm(true),
            serde_json::json!({"confirmed":true}),
        ),
        (
            "confirm",
            ExtensionAnswer::Confirm(false),
            serde_json::json!({"confirmed":false}),
        ),
        (
            "select",
            ExtensionAnswer::Cancel,
            serde_json::json!({"cancelled":true}),
        ),
        (
            "input",
            ExtensionAnswer::Cancel,
            serde_json::json!({"cancelled":true}),
        ),
        (
            "editor",
            ExtensionAnswer::Cancel,
            serde_json::json!({"cancelled":true}),
        ),
        (
            "confirm",
            ExtensionAnswer::Cancel,
            serde_json::json!({"cancelled":true}),
        ),
    ] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "extension-shape");
        let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
        let version = routed_extension(&mut h, &key, "dialog", method, Some(60_000));
        let before = public_snapshot(&mut h, &key);
        let bootstrap = h.backend.snapshot_subscribe(Vec::new(), None).unwrap();
        assert_eq!(
            bootstrap.snapshot.sessions[0].extension_request_version,
            Some(version)
        );
        let commands = h.trace.lock().unwrap().commands.clone();
        let respond = extension_submit(&h, &lease, version, "dialog", answer.clone());
        h.worker.inner.run_once();
        assert!(matches!(
            respond.try_poll().unwrap(),
            RequestPoll::Ready(Ok(octarium_api::CommandResult::Applied { .. }))
        ));
        let mut expected = payload;
        expected["type"] = "extension_ui_response".into();
        expected["id"] = "dialog".into();
        let trace = h.trace.lock().unwrap();
        assert_eq!(
            trace.commands, commands,
            "no ordinary transport command or receipt"
        );
        assert_eq!(trace.extension_responses.len(), 1);
        assert_eq!(trace.extension_responses[0].0, key.session);
        assert_eq!(
            serde_json::to_value(&trace.extension_responses[0].1).unwrap(),
            expected
        );
        drop(trace);
        let after = public_snapshot(&mut h, &key);
        assert!(after.extension_request_version.is_none());
        assert!(after.conversation.pending_extension_request.is_none());
        assert!(after.conversation.pending_extension_deadline.is_none());
        assert_eq!(after.runtime, crate::domain::RuntimeState::Running);
        assert_eq!(
            after.conversation.phase,
            crate::domain::ConversationPhase::Streaming
        );
        assert!(
            after.revision > before.revision,
            "the resource invalidates mutable source access"
        );
        let SubscriptionPoll::Event(octarium_api::events::Event {
            value: BackendEvent::SessionChanged(event),
            ..
        }) = bootstrap.subscription.try_poll().unwrap()
        else {
            panic!("coherent event");
        };
        assert_eq!(
            event.extension_request_version,
            after.extension_request_version
        );
        assert_eq!(event.runtime, after.runtime);
        assert!(event.conversation.pending_extension_request.is_none());
        assert!(
            h.backend
                .snapshot_subscribe(Vec::new(), None)
                .unwrap()
                .snapshot
                .sessions[0]
                .extension_request_version
                .is_none()
        );
        let duplicate = extension_submit(&h, &lease, version, "dialog", answer);
        h.worker.inner.run_once();
        assert_eq!(extension_error(&duplicate), ErrorCode::Rejected);
        assert_eq!(h.trace.lock().unwrap().extension_responses.len(), 1);
        assert!(matches!(
            prompt_outcome(&mut h, respond.id()),
            octarium_api::requests::RetainedOutcome::Command(Ok(_))
        ));
        assert_eq!(h.trace.lock().unwrap().extension_responses.len(), 1);
    }
}

#[test]
fn extension_same_id_replacement_rejects_queued_old_answer_and_preserves_new_deadline() {
    use octarium_api::commands::ExtensionAnswer;
    let mut h = harness();
    let key = open_and_attach(&mut h, "extension-replacement");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let old = routed_extension(&mut h, &key, "same-id", "input", Some(60_000));
    let queued = extension_submit(
        &h,
        &lease,
        old,
        "same-id",
        ExtensionAnswer::Text("old".into()),
    );
    let new = routed_extension(&mut h, &key, "same-id", "input", Some(60_000));
    assert_ne!(old, new);
    assert_eq!(extension_error(&queued), ErrorCode::StaleRevision);
    let snapshot = public_snapshot(&mut h, &key);
    let deadline = snapshot.conversation.pending_extension_deadline;
    assert_eq!(snapshot.extension_request_version, Some(new));
    for (request, version, answer, code) in [
        ("other", new, ExtensionAnswer::Cancel, ErrorCode::Rejected),
        (
            "same-id",
            old,
            ExtensionAnswer::Cancel,
            ErrorCode::StaleRevision,
        ),
        (
            "same-id",
            octarium_api::identity::ExtensionRequestVersion::new(
                std::num::NonZeroU64::new(u64::MAX).unwrap(),
            ),
            ExtensionAnswer::Cancel,
            ErrorCode::StaleRevision,
        ),
        (
            "same-id",
            new,
            ExtensionAnswer::Confirm(true),
            ErrorCode::InvalidInput,
        ),
    ] {
        let refused = extension_submit(&h, &lease, version, request, answer);
        h.worker.inner.run_once();
        assert_eq!(extension_error(&refused), code);
        let current = public_snapshot(&mut h, &key);
        assert_eq!(current.extension_request_version, Some(new));
        assert_eq!(current.conversation.pending_extension_deadline, deadline);
        assert_eq!(current.runtime, snapshot.runtime);
    }
    assert!(h.trace.lock().unwrap().extension_responses.is_empty());
    let fresh = extension_submit(
        &h,
        &lease,
        new,
        "same-id",
        ExtensionAnswer::Text("fresh".into()),
    );
    h.worker.inner.run_once();
    assert!(matches!(
        fresh.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    assert_eq!(h.trace.lock().unwrap().extension_responses.len(), 1);
}

#[test]
fn extension_matched_expiry_publishes_running_diagnostic_without_send() {
    use octarium_api::commands::ExtensionAnswer;
    let mut h = harness();
    let key = open_and_attach(&mut h, "extension-expiry");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let version = routed_extension(&mut h, &key, "expires", "confirm", Some(0));
    let bootstrap = h.backend.snapshot_subscribe(Vec::new(), None).unwrap();
    let mismatch = extension_submit(&h, &lease, version, "different", ExtensionAnswer::Cancel);
    h.worker.inner.run_once();
    assert_eq!(extension_error(&mismatch), ErrorCode::Rejected);
    assert!(
        public_snapshot(&mut h, &key)
            .conversation
            .pending_extension_request
            .is_some()
    );
    let reply = extension_submit(
        &h,
        &lease,
        version,
        "expires",
        ExtensionAnswer::Confirm(true),
    );
    h.worker.inner.run_once();
    assert_eq!(extension_error(&reply), ErrorCode::DeadlineExceeded);
    let snapshot = public_snapshot(&mut h, &key);
    assert_eq!(snapshot.runtime, crate::domain::RuntimeState::Running);
    assert_eq!(
        snapshot.conversation.phase,
        crate::domain::ConversationPhase::Streaming
    );
    assert!(snapshot.extension_request_version.is_none());
    assert!(snapshot.conversation.pending_extension_request.is_none());
    assert!(snapshot.conversation.timeline.iter().any(|item| matches!(item, crate::domain::TimelineItem::Diagnostic { message, .. } if message.contains("expires expired"))));
    assert!(matches!(
        bootstrap.subscription.try_poll().unwrap(),
        octarium_api::events::SubscriptionPoll::Event(_)
    ));
    assert!(h.trace.lock().unwrap().extension_responses.is_empty());
}

#[test]
fn extension_refusal_retry_cancellation_observer_drop_and_resync_never_replay() {
    use octarium_api::commands::ExtensionAnswer;
    let mut h = harness();
    let key = open_and_attach(&mut h, "extension-refusal");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let version = routed_extension(&mut h, &key, "retry", "editor", Some(60_000));
    let initial = public_snapshot(&mut h, &key);
    let runtime = h.worker.state.services.runtime.test_runtime();
    for error in [
        RuntimeCommandError::Backpressure {
            session_id: key.session.clone(),
            capacity: 1,
        },
        RuntimeCommandError::Disconnected {
            session_id: key.session.clone(),
        },
    ] {
        let expected = if matches!(error, RuntimeCommandError::Backpressure { .. }) {
            ErrorCode::Backpressure
        } else {
            ErrorCode::NotRunning
        };
        runtime.lock().unwrap().send_error = Some(error);
        let refused = extension_submit(
            &h,
            &lease,
            version,
            "retry",
            ExtensionAnswer::Text("text".into()),
        );
        h.worker.inner.run_once();
        assert_eq!(extension_error(&refused), expected);
        let current = public_snapshot(&mut h, &key);
        assert_eq!(
            current.extension_request_version,
            initial.extension_request_version
        );
        assert_eq!(
            current.conversation.pending_extension_deadline,
            initial.conversation.pending_extension_deadline
        );
        assert_eq!(current.runtime, initial.runtime);
    }
    runtime.lock().unwrap().send_error = None;
    let cancelled = extension_submit(&h, &lease, version, "retry", ExtensionAnswer::Cancel);
    assert_eq!(
        h.backend.cancel(cancelled.id()).unwrap(),
        Cancellation::CancelledBeforeExecution
    );
    h.worker.inner.run_once();
    assert_eq!(extension_error(&cancelled), ErrorCode::Cancelled);
    let slow = h.backend.snapshot_subscribe(Vec::new(), None).unwrap();
    for _ in 0..=crate::SUBSCRIPTION_CAPACITY {
        h.worker.publish_session(&key.session).unwrap();
    }
    assert!(matches!(
        slow.subscription.try_poll().unwrap(),
        octarium_api::events::SubscriptionPoll::ResyncRequired { .. }
    ));
    let fresh = h.backend.snapshot_subscribe(Vec::new(), None).unwrap();
    assert_eq!(
        fresh.snapshot.sessions[0].extension_request_version,
        Some(version)
    );
    assert_eq!(
        fresh.snapshot.sessions[0]
            .conversation
            .pending_extension_deadline,
        initial.conversation.pending_extension_deadline
    );
    let accepted = extension_submit(
        &h,
        &lease,
        version,
        "retry",
        ExtensionAnswer::Text("  later 🦀\n".into()),
    );
    let request = accepted.id().clone();
    drop(accepted);
    drop(fresh);
    h.worker.inner.run_once();
    for _ in 0..3 {
        assert!(matches!(
            prompt_outcome(&mut h, &request),
            octarium_api::requests::RetainedOutcome::Command(Ok(_))
        ));
    }
    assert_eq!(h.trace.lock().unwrap().extension_responses.len(), 1);
    assert!(
        public_snapshot(&mut h, &key)
            .extension_request_version
            .is_none()
    );
}

#[test]
fn extension_version_exhaustion_invalidates_identical_replacement_without_wrap_or_send() {
    use octarium_api::commands::ExtensionAnswer;
    let mut h = harness();
    let key = open_and_attach(&mut h, "extension-exhaustion");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    h.worker.state.interaction.extensions.next_version = u64::MAX - 1;
    let last = routed_extension(&mut h, &key, "same", "confirm", Some(60_000));
    assert_eq!(last.get(), u64::MAX);
    assert_eq!(
        serde_json::to_value(last).unwrap(),
        serde_json::json!(u64::MAX)
    );
    assert_eq!(
        serde_json::from_value::<octarium_api::identity::ExtensionRequestVersion>(
            serde_json::json!(u64::MAX)
        )
        .unwrap(),
        last
    );
    assert!(
        serde_json::from_value::<octarium_api::identity::ExtensionRequestVersion>(
            serde_json::json!(0)
        )
        .is_err()
    );
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: octarium_agent_protocol::AgentObservation::synthetic(),
session_id: key.session.clone(), generation: lease.generation,
        kind: crate::pi::process::RuntimeEventKind::Record(crate::pi::protocol::decode_record(serde_json::json!({"type":"extension_ui_request","id":"same","method":"confirm","timeout":60_000}))),
    });
    h.drain_runtime();
    let current = public_snapshot(&mut h, &key);
    assert!(current.extension_request_version.is_none());
    assert!(current.conversation.pending_extension_request.is_some());
    assert_eq!(h.worker.state.interaction.extensions.next_version, u64::MAX);
    let refused = extension_submit(&h, &lease, last, "same", ExtensionAnswer::Confirm(true));
    h.worker.inner.run_once();
    assert_eq!(extension_error(&refused), ErrorCode::StaleRevision);
    assert!(h.trace.lock().unwrap().extension_responses.is_empty());
}

#[test]
fn extension_actual_lock_deadline_busy_poison_and_generation_admission_are_truthful() {
    use octarium_api::commands::ExtensionAnswer;
    let mut h = harness();
    let key = open_and_attach(&mut h, "extension-lock");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let version = routed_extension(&mut h, &key, "lock", "confirm", Some(60_000));
    let original = public_snapshot(&mut h, &key);
    let bootstrap = h.backend.snapshot_subscribe(Vec::new(), None).unwrap();
    let runtime = h.worker.state.services.runtime.test_runtime();
    let guard = runtime.lock().unwrap();
    let busy = extension_submit(&h, &lease, version, "lock", ExtensionAnswer::Confirm(true));
    h.worker.inner.run_once();
    assert_eq!(extension_error(&busy), ErrorCode::Busy);
    drop(guard);
    assert!(matches!(
        bootstrap.subscription.try_poll().unwrap(),
        octarium_api::SubscriptionPoll::Empty
    ));
    assert_eq!(public_snapshot(&mut h, &key).revision, original.revision);
    runtime.lock().unwrap().extension_status_delay = Duration::from_millis(10);
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .conversation_mut()
        .pending_extension_deadline = Some(std::time::Instant::now() + Duration::from_millis(2));
    let expired = extension_submit(&h, &lease, version, "lock", ExtensionAnswer::Confirm(true));
    h.worker.inner.run_once();
    assert_eq!(extension_error(&expired), ErrorCode::DeadlineExceeded);
    runtime.lock().unwrap().extension_status_delay = Duration::ZERO;
    let after = public_snapshot(&mut h, &key);
    assert!(after.conversation.pending_extension_request.is_none());
    assert_eq!(after.runtime, crate::domain::RuntimeState::Running);
    assert!(matches!(
        bootstrap.subscription.try_poll().unwrap(),
        octarium_api::SubscriptionPoll::Event(_)
    ));
    assert!(h.trace.lock().unwrap().extension_responses.is_empty());
    let version = routed_extension(&mut h, &key, "poison", "confirm", None);
    let observed = public_snapshot(&mut h, &key);
    let poisoned = runtime.clone();
    let _ = std::thread::spawn(move || {
        let _guard = poisoned.lock().unwrap();
        panic!("extension backend poison fixture");
    })
    .join();
    let refused = extension_submit(&h, &lease, version, "poison", ExtensionAnswer::Cancel);
    h.worker.inner.run_once();
    assert_eq!(extension_error(&refused), ErrorCode::WorkerFailed);
    let unchanged = public_snapshot(&mut h, &key);
    assert_eq!(
        unchanged.extension_request_version,
        observed.extension_request_version
    );
    assert_eq!(unchanged.revision, observed.revision);
    assert_eq!(
        unchanged.conversation.pending_extension_deadline,
        observed.conversation.pending_extension_deadline
    );
    assert!(h.trace.lock().unwrap().extension_responses.is_empty());
}

#[test]
fn extension_scope_stale_event_preparation_and_queue_guards_preserve_pending_owner() {
    use octarium_api::commands::ExtensionAnswer;
    let mut h = harness();
    let key = open_and_attach(&mut h, "extension-guards");
    let other = open_and_attach(&mut h, "extension-other");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let version = routed_extension(&mut h, &key, "guarded", "confirm", Some(60_000));
    let other_version = routed_extension(&mut h, &other, "guarded", "confirm", Some(60_000));
    let original = public_snapshot(&mut h, &key);
    let mut foreign_service = lease.clone();
    foreign_service.service.epoch += 1;
    let mut foreign_workspace = lease.clone();
    foreign_workspace.session.workspace.workspace = WorkspaceId::parse("foreign").unwrap();
    let mut wrong_generation = lease.clone();
    wrong_generation.generation += 1;
    for (invalid, token, expected) in [
        (foreign_service, version, ErrorCode::StaleService),
        (foreign_workspace, version, ErrorCode::WrongBackend),
        (
            wrong_generation.clone(),
            version,
            ErrorCode::StaleGeneration,
        ),
        (lease.clone(), other_version, ErrorCode::StaleRevision),
    ] {
        let refused = extension_submit(&h, &invalid, token, "guarded", ExtensionAnswer::Cancel);
        h.worker.inner.run_once();
        assert_eq!(extension_error(&refused), expected);
    }
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: octarium_agent_protocol::AgentObservation::synthetic(),
        session_id: key.session.clone(),
        generation: lease.generation + 500,
        kind: crate::pi::process::RuntimeEventKind::Record(crate::pi::protocol::decode_record(
            serde_json::json!({"type":"extension_ui_request","id":"guarded","method":"confirm"}),
        )),
    });
    h.drain_runtime();
    assert_eq!(
        public_snapshot(&mut h, &key).extension_request_version,
        Some(version)
    );
    for workspace in [false, true] {
        let prepared = h
            .backend
            .command(if workspace {
                Command::PrepareWorkspaceRelease {
                    workspace: h.workspace.clone(),
                }
            } else {
                Command::PrepareSessionClose {
                    session: key.clone(),
                }
            })
            .unwrap();
        h.worker.inner.run_once();
        let RequestPoll::Ready(Ok(result)) = prepared.try_poll().unwrap() else {
            panic!("actual preparation");
        };
        let token = match result {
            octarium_api::CommandResult::SessionClosePrepared { token, .. } => token,
            octarium_api::CommandResult::Prepared(p) => p.token,
            _ => panic!("preparation token"),
        };
        let refused = extension_submit(
            &h,
            &lease,
            version,
            "guarded",
            ExtensionAnswer::Confirm(true),
        );
        h.worker.inner.run_once();
        assert_eq!(extension_error(&refused), ErrorCode::Busy);
        let cancel = h
            .backend
            .command(if workspace {
                Command::CancelWorkspaceRelease { token }
            } else {
                Command::CancelSessionClose { token }
            })
            .unwrap();
        h.worker.inner.run_once();
        assert!(matches!(
            cancel.try_poll().unwrap(),
            RequestPoll::Ready(Ok(_))
        ));
        let current = public_snapshot(&mut h, &key);
        assert_eq!(current.extension_request_version, Some(version));
        assert_eq!(
            current.conversation.pending_extension_deadline,
            original.conversation.pending_extension_deadline
        );
    }
    let clear = h
        .backend
        .command(Command::ClearQueue {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(clear.try_poll().unwrap(), RequestPoll::Pending));
    let stale = extension_submit(
        &h,
        &wrong_generation,
        version,
        "guarded",
        ExtensionAnswer::Cancel,
    );
    let busy = extension_submit(&h, &lease, version, "guarded", ExtensionAnswer::Cancel);
    h.worker.inner.run_once();
    assert_eq!(extension_error(&stale), ErrorCode::StaleGeneration);
    assert_eq!(extension_error(&busy), ErrorCode::Busy);
    assert!(h.trace.lock().unwrap().extension_responses.is_empty());
    assert_eq!(
        public_snapshot(&mut h, &key).extension_request_version,
        Some(version)
    );
}

#[test]
fn extension_close_reopen_and_runtime_replacement_never_reuse_old_version() {
    use octarium_api::commands::ExtensionAnswer;
    let mut h = harness();
    let key = open_and_attach(&mut h, "extension-reopen");
    let old_lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let old_version = routed_extension(&mut h, &key, "same", "input", None);
    let prepare = h
        .backend
        .command(Command::PrepareSessionClose {
            session: key.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let RequestPoll::Ready(Ok(octarium_api::CommandResult::SessionClosePrepared { token, .. })) =
        prepare.try_poll().unwrap()
    else {
        panic!("close preparation");
    };
    let committed = h
        .backend
        .command(Command::CommitSessionClose { token })
        .unwrap();
    h.worker.inner.run_once();
    h.run_jobs();
    h.worker.inner.pump();
    assert!(matches!(
        committed.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    assert!(
        !h.worker
            .state
            .interaction
            .extensions
            .pending
            .contains_key(&key.session)
    );
    let reopened = open_and_attach(&mut h, "extension-reopen");
    assert_eq!(reopened, key);
    let new_lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    assert_ne!(old_lease.generation, new_lease.generation);
    let new_version = routed_extension(&mut h, &key, "same", "input", None);
    assert!(new_version.get() > old_version.get());
    let stale = extension_submit(
        &h,
        &old_lease,
        old_version,
        "same",
        ExtensionAnswer::Text("old".into()),
    );
    let stale_token =
        extension_submit(&h, &new_lease, old_version, "same", ExtensionAnswer::Cancel);
    h.worker.inner.run_once();
    assert_eq!(extension_error(&stale), ErrorCode::StaleGeneration);
    assert_eq!(extension_error(&stale_token), ErrorCode::StaleRevision);
    let runtime = h.worker.state.services.runtime.test_runtime();
    runtime
        .lock()
        .unwrap()
        .start(octarium_agent_protocol::AgentLaunchRequest {
            fresh_membership_epoch: None,
            session: key.session.clone(),
            workspace: h.project_root.to_path_buf(),
            storage_root: Some(h.worker.state.services.runtime.session_root().to_path_buf()),
            resume: None,
            selection: RecordedSelection::default(),
        })
        .unwrap();
    let actual_replaced =
        extension_submit(&h, &new_lease, new_version, "same", ExtensionAnswer::Cancel);
    h.worker.inner.run_once();
    assert_eq!(
        extension_error(&actual_replaced),
        ErrorCode::StaleGeneration
    );
    assert!(
        public_snapshot(&mut h, &key)
            .conversation
            .pending_extension_request
            .is_some()
    );
    assert!(h.trace.lock().unwrap().extension_responses.is_empty());
}
