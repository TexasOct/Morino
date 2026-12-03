use std::{
    num::NonZeroUsize,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use octarium_api::{
    events::EventHub,
    requests::{RequestPhase, RequestQueue},
    *,
};

#[test]
fn extension_versions_are_required_nonzero_values_and_observation_retains_the_token() {
    use octarium_api::{
        commands::ExtensionAnswer,
        identity::{ExtensionRequestVersion, RuntimeLease},
    };
    use serde::{
        Deserialize,
        de::value::{Error, I64Deserializer, StrDeserializer, U64Deserializer, UnitDeserializer},
    };
    let version = ExtensionRequestVersion::new(std::num::NonZeroU64::new(7).unwrap());
    assert_eq!(version.get(), 7);
    assert_eq!(
        ExtensionRequestVersion::deserialize(U64Deserializer::<Error>::new(7)).unwrap(),
        version
    );
    assert!(ExtensionRequestVersion::deserialize(U64Deserializer::<Error>::new(0)).is_err());
    assert!(ExtensionRequestVersion::deserialize(UnitDeserializer::<Error>::new()).is_err());
    assert!(ExtensionRequestVersion::deserialize(I64Deserializer::<Error>::new(-1)).is_err());
    assert!(ExtensionRequestVersion::deserialize(StrDeserializer::<Error>::new("7")).is_err());
    let key = SessionKey {
        workspace: WorkspaceKey {
            backend: service(91).backend.clone(),
            workspace: octarium_domain::workspace::WorkspaceId::parse("extension").unwrap(),
        },
        session: octarium_domain::SessionId::new("dialog"),
    };
    let lease = RuntimeLease {
        service: service(91),
        session: key.clone(),
        generation: 3,
    };
    let command = Command::RespondToExtension {
        lease: lease.clone(),
        request: "request".into(),
        version,
        answer: ExtensionAnswer::Cancel,
    };
    assert!(
        matches!(command, Command::RespondToExtension { version: current, lease: current_lease, .. } if current == version && current_lease == lease)
    );
    let summary = octarium_domain::SessionSummary {
        id: key.session.clone(),
        session_file: None,
        workspace_root: "/isolated".into(),
        name: None,
        name_display: None,
        first_message: None,
        last_activity: 0,
        runtime_state: octarium_domain::RuntimeState::WaitingForInput,
        unread_activity: false,
    };
    let snapshot = octarium_api::snapshots::SessionSnapshot {
        reading_window: None,
        read_state: Default::default(),
        queue: Vec::new(),
        queue_state: None,
        key,
        summary,
        opening: None,
        generation: Some(3),
        input_capabilities: None,
        permissions: Vec::new(),
        permission_timeout: None,
        commands: None,
        transition_prepared: false,
        extension_request_version: Some(version),
        editor_text: None,
        revision: 0,
        transcript: Default::default(),
        conversation: octarium_domain::ConversationSnapshot::from(
            &octarium_domain::ConversationState::default(),
        ),
        settings: Default::default(),
        runtime: octarium_domain::RuntimeState::WaitingForInput,
    };
    let hub = EventHub::new(service(91), snapshot);
    let first = hub.snapshot_subscribe(capacity(1), None).unwrap();
    for _ in 0..2 {
        hub.publish(|snapshot| snapshot.clone()).unwrap();
    }
    assert!(matches!(
        first.subscription.try_poll().unwrap(),
        SubscriptionPoll::ResyncRequired { .. }
    ));
    let fresh = hub.snapshot_subscribe(capacity(1), None).unwrap();
    assert_eq!(fresh.snapshot.extension_request_version, Some(version));
    assert_eq!(fresh.snapshot.generation, Some(3));
}

fn service(epoch: u128) -> ServiceId {
    ServiceId {
        backend: BackendId::parse("local-test").unwrap(),
        epoch,
    }
}
fn capacity(n: usize) -> NonZeroUsize {
    NonZeroUsize::new(n).unwrap()
}

#[test]
fn shared_service_sequence_separates_interleaved_command_query_admissions_and_refusals() {
    use octarium_api::requests::RequestSequence;
    let identity = service(55);
    let sequence = RequestSequence::new(identity.clone());
    let (commands, command_rx) =
        RequestQueue::<_, CommandResult>::bounded_with_sequence(sequence.clone(), capacity(1));
    let (queries, query_rx) =
        RequestQueue::<_, QueryResult>::bounded_with_sequence(sequence, capacity(1));
    let first = commands.submit(Command::FlushPersistence).unwrap();
    assert_eq!(
        commands
            .submit(Command::FlushPersistence)
            .err()
            .unwrap()
            .code,
        ErrorCode::QueueFull
    );
    let query = queries.submit(Query::Registry).unwrap();
    assert_eq!(first.id().service, identity);
    assert_eq!(query.id().service, identity);
    assert_eq!(first.id().sequence, 1);
    assert_eq!(query.id().sequence, 2);
    assert_ne!(first.id(), query.id());
    let admitted = command_rx.try_recv().unwrap();
    assert_eq!(admitted.completion.id(), first.id());
    assert!(admitted.completion.begin_execution().unwrap());
    admitted
        .completion
        .complete(Ok(CommandResult::Applied { revision: 8 }))
        .unwrap();
    let second = commands.submit(Command::FlushPersistence).unwrap();
    assert_eq!(second.id().sequence, 3);
    let admitted_query = query_rx.try_recv().unwrap();
    assert_eq!(admitted_query.completion.id(), query.id());
    assert_eq!(
        admitted_query.completion.cancel().unwrap(),
        Cancellation::CancelledBeforeExecution
    );
    assert!(!admitted_query.completion.begin_execution().unwrap());
    drop(command_rx);
    assert_eq!(
        commands
            .submit(Command::FlushPersistence)
            .err()
            .unwrap()
            .code,
        ErrorCode::Closed
    );
    let second_query = queries.submit(Query::Registry).unwrap();
    assert_eq!(second_query.id().sequence, 4);
    assert!(matches!(
        first.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Applied { revision: 8 }))
    ));
}

#[test]
fn shared_counter_keeps_service_ids_distinct_and_allocates_for_direct_requests() {
    use octarium_api::requests::{RequestCounter, RequestSequence};
    let counter = RequestCounter::default();
    let service_a = service(55);
    let service_b = service(56);
    let (a, _a_rx) = RequestQueue::<_, CommandResult>::bounded_with_sequence(
        RequestSequence::with_counter(service_a.clone(), counter.clone()),
        capacity(1),
    );
    let (b, _b_rx) = RequestQueue::<_, QueryResult>::bounded_with_sequence(
        RequestSequence::with_counter(service_b.clone(), counter.clone()),
        capacity(1),
    );

    let first = a.submit(Command::FlushPersistence).unwrap();
    assert_eq!(
        a.submit(Command::FlushPersistence).err().unwrap().code,
        ErrorCode::QueueFull
    );
    let direct = counter.reserve().unwrap();
    let third = b.submit(Query::Registry).unwrap();

    assert_eq!(first.id().service, service_a);
    assert_eq!(third.id().service, service_b);
    assert_eq!(
        [first.id().sequence, direct, third.id().sequence],
        [1, 2, 3]
    );
}

#[test]
fn queue_receipts_keep_original_api_identity_and_partial_text_through_observer_drop() {
    use octarium_api::identity::{RuntimeLease, SessionKey, WorkspaceKey};
    let (queue, receiver) = RequestQueue::<_, CommandResult>::bounded(service(31), capacity(2));
    let (first, retained) = queue.admit(()).unwrap();
    let original = first.id().clone();
    let second = queue.submit(()).unwrap();
    drop(first);
    let lease = RuntimeLease {
        service: service(31),
        session: SessionKey {
            workspace: WorkspaceKey {
                backend: service(31).backend,
                workspace: octarium_domain::workspace::WorkspaceId::parse("ws-queue").unwrap(),
            },
            session: octarium_domain::SessionId::new("session-queue"),
        },
        generation: 7,
    };
    let text = QueuedText {
        steering: vec!["".into(), " \t\n".into(), "後で 🦀".into()],
        follow_up: vec!["é".into()],
        ..Default::default()
    };
    for _ in 0..2 {
        let request = receiver.try_recv().unwrap();
        assert!(request.completion.begin_execution().unwrap());
        request.completion.downstream_accepted().unwrap();
        let result = QueueControlReceipt {
            kind: QueueControlKind::StopWork,
            recovery: octarium_api::QueueControlRecovery::ControlClear,
            lease: lease.clone(),
            request: request.completion.id().clone(),
            operation: original.clone(),
            clear: Ok(text.clone()),
            abort: Some(Err(BackendError::new(
                ErrorCode::Rejected,
                "abort rejected",
            ))),
        };
        assert!(
            request
                .completion
                .complete(Ok(CommandResult::QueueControlled(result)))
                .unwrap()
        );
    }
    for handle in [retained.handle(), second] {
        for _ in 0..2 {
            let RequestPoll::Ready(Ok(CommandResult::QueueControlled(receipt))) =
                handle.try_poll().unwrap()
            else {
                panic!("typed terminal queue evidence");
            };
            assert_eq!(receipt.request, *handle.id());
            assert_eq!(receipt.operation, original);
            assert_eq!(receipt.lease, lease);
            assert_eq!(
                receipt.recovery,
                octarium_api::QueueControlRecovery::ControlClear
            );
            assert_eq!(receipt.clear.unwrap(), text);
            assert_eq!(
                receipt.abort.unwrap().unwrap_err().code,
                ErrorCode::Rejected
            );
        }
    }
    assert!(receiver.try_recv().is_err());
}

#[test]
fn admission_rejection_is_not_an_operation_and_closed_is_explicit() {
    let (queue, receiver) = RequestQueue::<_, u64>::bounded(service(1), capacity(1));
    let first = queue.submit("first").unwrap();
    assert_eq!(
        queue.submit("full").err().unwrap().code,
        ErrorCode::QueueFull
    );
    let request = receiver.try_recv().unwrap();
    assert_eq!(request.payload, "first");
    assert_eq!(request.completion.id(), first.id());
    let second = queue.submit("second").unwrap();
    assert_eq!(second.id().sequence, first.id().sequence + 1);
    drop(receiver);
    assert_eq!(
        queue.submit("closed").err().unwrap().code,
        ErrorCode::Closed
    );
}

#[test]
fn pre_execution_cancellation_prevents_effects_and_cannot_be_overwritten() {
    let (queue, receiver) = RequestQueue::<_, u64>::bounded(service(1), capacity(1));
    let (handle, control) = queue.admit("mutation").unwrap();
    assert_eq!(
        control.cancel().unwrap(),
        Cancellation::CancelledBeforeExecution
    );
    let request = receiver.try_recv().unwrap();
    let mut effects = 0;
    if request.completion.begin_execution().unwrap() {
        effects += 1;
    }
    assert_eq!(effects, 0);
    assert!(!request.completion.complete(Ok(42)).unwrap());
    assert!(
        matches!(handle.try_poll().unwrap(),RequestPoll::Ready(Err(e)) if e.code == ErrorCode::Cancelled)
    );
}

#[test]
fn executing_and_accepted_cancellation_do_not_claim_to_undo_mutations() {
    let (queue, receiver) = RequestQueue::<_, u64>::bounded(service(1), capacity(1));
    let handle = queue.submit(()).unwrap();
    let request = receiver.try_recv().unwrap();
    assert!(request.completion.begin_execution().unwrap());
    assert!(!request.completion.begin_execution().unwrap());
    assert_eq!(
        request.completion.cancel().unwrap(),
        Cancellation::OutcomeUncertain
    );
    request.completion.downstream_accepted().unwrap();
    assert_eq!(request.completion.cancel().unwrap(), Cancellation::TooLate);
    assert!(request.completion.complete(Ok(7)).unwrap());
    assert!(!request.completion.complete(Ok(8)).unwrap());
    assert_eq!(
        request.completion.cancel().unwrap(),
        Cancellation::AlreadyCompleted
    );
    assert!(matches!(
        handle.try_poll().unwrap(),
        RequestPoll::Ready(Ok(7))
    ));
}

#[test]
fn dropping_a_ticket_keeps_admitted_work_and_retained_outcome() {
    let (queue, receiver) = RequestQueue::<_, u64>::bounded(service(1), capacity(1));
    let (handle, retained) = queue.admit(41).unwrap();
    drop(handle);
    let request = receiver.try_recv().unwrap();
    assert!(request.completion.begin_execution().unwrap());
    request
        .completion
        .complete(Ok(request.payload + 1))
        .unwrap();
    assert!(matches!(
        retained.handle().try_poll().unwrap(),
        RequestPoll::Ready(Ok(42))
    ));
    assert!(
        receiver.try_recv().is_err(),
        "accepted mutation must not replay"
    );
}

#[test]
fn result_wait_timeout_does_not_cancel_and_worker_completion_wakes_waiter() {
    let (queue, receiver) = RequestQueue::<_, u64>::bounded(service(1), capacity(1));
    let handle = queue.submit(()).unwrap();
    assert!(matches!(
        handle.wait_timeout(Duration::ZERO).unwrap(),
        RequestPoll::Pending
    ));
    let request = receiver.try_recv().unwrap();
    assert_eq!(request.completion.phase().unwrap(), RequestPhase::Queued);
    let worker = std::thread::spawn(move || {
        assert!(request.completion.begin_execution().unwrap());
        request.completion.complete(Ok(9)).unwrap();
    });
    assert!(matches!(
        handle.wait_timeout(Duration::from_secs(2)).unwrap(),
        RequestPoll::Ready(Ok(9))
    ));
    worker.join().unwrap();
}

#[test]
fn snapshot_and_subscription_share_one_revision_barrier() {
    let hub = EventHub::<u64, u64>::new(service(1), 0);
    hub.publish(|state| {
        *state += 1;
        *state
    })
    .unwrap();
    let bootstrap = hub.snapshot_subscribe(capacity(3), None).unwrap();
    assert_eq!(bootstrap.snapshot, 1);
    assert_eq!(bootstrap.cursor.revision, 1);
    assert!(matches!(
        bootstrap.subscription.try_poll().unwrap(),
        SubscriptionPoll::Empty
    ));
    hub.publish(|state| {
        *state += 1;
        *state
    })
    .unwrap();
    assert!(
        matches!(bootstrap.subscription.try_poll().unwrap(),SubscriptionPoll::Event(e) if e.cursor.revision == 2 && e.value == 2)
    );
}

#[test]
fn overflow_is_sticky_resync_and_does_not_erase_request_outcomes() {
    let hub = EventHub::<u64, u64>::new(service(1), 0);
    let slow = hub.snapshot_subscribe(capacity(1), None).unwrap();
    let fast = hub.snapshot_subscribe(capacity(3), None).unwrap();
    for n in 1..=3 {
        hub.publish(|s| {
            *s = n;
            n
        })
        .unwrap();
    }
    for _ in 0..2 {
        assert!(
            matches!(slow.subscription.try_poll().unwrap(),SubscriptionPoll::ResyncRequired { cursor } if cursor.revision == 3)
        );
    }
    for n in 1..=3 {
        assert!(
            matches!(fast.subscription.try_poll().unwrap(),SubscriptionPoll::Event(e) if e.value == n)
        );
    }
    let fresh = hub.snapshot_subscribe(capacity(1), None).unwrap();
    assert_eq!(fresh.snapshot, 3);
    assert_eq!(fresh.cursor.revision, 3);
    let (queue, receiver) = RequestQueue::<_, u64>::bounded(service(1), capacity(1));
    let ticket = queue.submit(()).unwrap();
    let stop = receiver.try_recv().unwrap();
    assert!(stop.completion.begin_execution().unwrap());
    stop.completion.complete(Ok(10)).unwrap();
    assert!(matches!(
        ticket.try_poll().unwrap(),
        RequestPoll::Ready(Ok(10))
    ));
}

#[test]
fn wake_runs_outside_locks_and_unsubscription_has_no_state_effect() {
    let hub = Arc::new(EventHub::<u64, u64>::new(service(1), 0));
    let wakes = Arc::new(AtomicUsize::new(0));
    let weak = Arc::downgrade(&hub);
    let count = wakes.clone();
    let bootstrap = hub
        .snapshot_subscribe(
            capacity(1),
            Some(Arc::new(move || {
                let hub = weak.upgrade().unwrap();
                assert!(
                    hub.snapshot_subscribe(capacity(1), None).is_ok(),
                    "wake must not hold hub lock"
                );
                count.fetch_add(1, Ordering::SeqCst);
            })),
        )
        .unwrap();
    hub.publish(|s| {
        *s = 1;
        1
    })
    .unwrap();
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    drop(bootstrap);
    hub.publish(|s| {
        *s += 1;
        *s
    })
    .unwrap();
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    assert_eq!(
        hub.snapshot_subscribe(capacity(1), None).unwrap().snapshot,
        2
    );
}

#[test]
fn service_epochs_and_backend_scopes_disambiguate_equal_resource_names() {
    let workspace = octarium_domain::workspace::WorkspaceId::parse("ws-test").unwrap();
    let first = WorkspaceKey {
        backend: BackendId::parse("a").unwrap(),
        workspace: workspace.clone(),
    };
    let second = WorkspaceKey {
        backend: BackendId::parse("b").unwrap(),
        workspace,
    };
    assert_ne!(first, second);
    let (one, _receiver_one) = RequestQueue::<(), u64>::bounded(service(1), capacity(1));
    let (two, _receiver_two) = RequestQueue::<(), u64>::bounded(service(2), capacity(1));
    let one = one.submit(()).unwrap();
    let two = two.submit(()).unwrap();
    assert_eq!(one.id().sequence, two.id().sequence);
    assert_ne!(one.id(), two.id());
}

#[test]
fn closed_stream_drains_queued_events_then_reports_closed() {
    let hub = EventHub::<(), u64>::new(service(1), ());
    let bootstrap = hub.snapshot_subscribe(capacity(2), None).unwrap();
    hub.publish(|_| 1).unwrap();
    hub.close().unwrap();
    assert!(matches!(
        bootstrap.subscription.try_poll().unwrap(),
        SubscriptionPoll::Event(_)
    ));
    assert!(matches!(
        bootstrap.subscription.try_poll().unwrap(),
        SubscriptionPoll::Closed
    ));
    assert_eq!(
        hub.snapshot_subscribe(capacity(1), None)
            .err()
            .unwrap()
            .code,
        ErrorCode::Closed
    );
    assert_eq!(hub.publish(|_| 2).err().unwrap().code, ErrorCode::Closed);
}

#[test]
fn concurrent_bootstrap_cannot_lose_a_committed_update() {
    let hub = Arc::new(EventHub::<u64, u64>::new(service(1), 0));
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let publisher = hub.clone();
    let ready = barrier.clone();
    let worker = std::thread::spawn(move || {
        ready.wait();
        for n in 1..=100 {
            publisher
                .publish(|s| {
                    *s = n;
                    n
                })
                .unwrap();
        }
    });
    barrier.wait();
    let bootstrap = loop {
        match hub.snapshot_subscribe(capacity(101), None) {
            Ok(bootstrap) => break bootstrap,
            Err(error) if error.code == ErrorCode::Busy => std::thread::yield_now(),
            Err(error) => panic!("unexpected bootstrap error: {error}"),
        }
    };
    worker.join().unwrap();
    assert_eq!(bootstrap.snapshot, bootstrap.cursor.revision);
    let mut expected = bootstrap.snapshot + 1;
    while let SubscriptionPoll::Event(event) = bootstrap.subscription.try_poll().unwrap() {
        assert_eq!(event.value, expected);
        assert_eq!(event.cursor.revision, expected);
        expected += 1;
    }
    assert_eq!(expected, 101, "every post-barrier update must be delivered");
}

#[test]
fn authoritative_projection_keeps_history_and_queue_without_client_drafts() {
    use octarium_domain::{ConversationSnapshot, ConversationState, session::event::SessionEvent};
    let mut state = ConversationState::default();
    state.drafts.prompt = "private unsubmitted client text".into();
    // Drive the existing reducer, not a manufactured API backend state.
    state.apply(SessionEvent::ThinkingLevelChanged {
        level: "future-level".into(),
    });
    let snapshot = ConversationSnapshot::from(&state);
    assert_eq!(
        snapshot.current_thinking_level.as_deref(),
        Some("future-level")
    );
    assert_eq!(snapshot.timeline.len(), state.timeline.len());
    assert_eq!(state.drafts.prompt, "private unsubmitted client text");
    assert!(!format!("{snapshot:?}").contains("private unsubmitted client text"));
}

#[test]
fn desktop_policy_preserves_existing_deadlines() {
    let policy = LocalLifetimePolicy::desktop();
    assert_eq!(policy.idle_grace, Duration::from_secs(5));
    assert_eq!(policy.stop_timeout, Duration::from_secs(10));
    assert_eq!(policy.settings_deadline, Duration::from_secs(30));
    assert_eq!(policy.persistence_coalescing, Duration::from_millis(300));
    assert_eq!(policy.finalization_deadline, Duration::from_secs(2));
}

#[test]
fn exact_release_validation_rejects_old_lifetimes_generations_and_owners() {
    use octarium_api::identity::RuntimeLease;
    let current = RuntimeLease {
        service: service(2),
        session: SessionKey {
            workspace: WorkspaceKey {
                backend: service(2).backend,
                workspace: octarium_domain::workspace::WorkspaceId::parse("ws").unwrap(),
            },
            session: octarium_domain::SessionId::new("session"),
        },
        generation: 7,
    };
    assert!(current.validate_current(&current).is_ok());
    let mut stale = current.clone();
    stale.service.epoch = 1;
    assert_eq!(
        stale.validate_current(&current).unwrap_err().code,
        ErrorCode::StaleService
    );
    stale = current.clone();
    stale.generation = 6;
    assert_eq!(
        stale.validate_current(&current).unwrap_err().code,
        ErrorCode::StaleGeneration
    );
    stale = current.clone();
    stale.session.workspace.backend = BackendId::parse("other").unwrap();
    assert_eq!(
        stale.validate_current(&current).unwrap_err().code,
        ErrorCode::WrongBackend
    );
}

#[test]
fn settings_projection_metadata_and_progress_survive_overflow_rebootstrap() {
    use octarium_api::{
        commands::{ModelChoice, ThinkingChoice},
        snapshots::{SelectedModel, Selection, SettingsProgress, SettingsSnapshot, SettingsStage},
    };
    let identity = ModelChoice {
        provider: "missing-provider".into(),
        id: "selected".into(),
    };
    let selected = SelectedModel {
        identity: identity.clone(),
        name: " Exact display 🦀 ".into(),
        reasoning: false,
        context_window: None,
    };
    let settings = SettingsSnapshot {
        local: Some(Selection {
            model: Some(identity),
            selected_model: Some(selected.clone()),
            thinking: Some(ThinkingChoice("off".into())),
        }),
        local_explicit: true,
        ..Default::default()
    };
    let hub = EventHub::<SettingsSnapshot, SettingsSnapshot>::new(service(90), settings);
    let slow = hub.snapshot_subscribe(capacity(1), None).unwrap();
    for stage in [
        SettingsStage::Loading,
        SettingsStage::Setting,
        SettingsStage::Synchronizing,
    ] {
        hub.publish(|snapshot| {
            snapshot.operation = Some(SettingsProgress {
                stage,
                state_done: true,
                levels_done: false,
                history_done: stage == SettingsStage::Loading,
            });
            snapshot.pending = true;
            snapshot.clone()
        })
        .unwrap();
    }
    assert!(matches!(
        slow.subscription.try_poll().unwrap(),
        SubscriptionPoll::ResyncRequired { .. }
    ));
    let fresh = hub.snapshot_subscribe(capacity(1), None).unwrap();
    assert_eq!(fresh.cursor.service, service(90));
    assert_eq!(fresh.cursor.revision, 3);
    assert_eq!(
        fresh.snapshot.local.unwrap().selected_model.unwrap(),
        selected
    );
    assert!(fresh.snapshot.local_explicit);
    assert!(fresh.snapshot.models.is_empty());
    let progress = fresh.snapshot.operation.unwrap();
    assert_eq!(progress.stage, SettingsStage::Synchronizing);
    assert!(progress.state_done && !progress.levels_done && !progress.history_done);
    assert!(matches!(
        fresh.subscription.try_poll().unwrap(),
        SubscriptionPoll::Empty
    ));
}

#[test]
fn context_window_capacity_and_usage_remain_independent_through_atomic_rebootstrap() {
    use octarium_api::{
        commands::ModelChoice,
        snapshots::{ModelOption, SelectedModel, Selection, SettingsSnapshot},
    };
    for capacity_value in [None, Some(0), Some(u64::MAX)] {
        let identity = ModelChoice {
            provider: "p".into(),
            id: "shared".into(),
        };
        let selected = SelectedModel {
            identity: identity.clone(),
            name: " Exact selected 🦀 ".into(),
            reasoning: false,
            context_window: capacity_value,
        };
        let settings = SettingsSnapshot {
            local: Some(Selection {
                model: Some(identity.clone()),
                selected_model: Some(selected.clone()),
                thinking: None,
            }),
            models: vec![ModelOption {
                supports_image_input: false,
                identity,
                name: "Catalog".into(),
                reasoning: true,
                context_window: Some(256),
                levels: vec![],
            }],
            local_explicit: true,
            ..Default::default()
        };
        let mut conversation = octarium_domain::ConversationSnapshot::from(
            &octarium_domain::ConversationState::default(),
        );
        conversation.context_tokens = Some(0);
        let hub = EventHub::new(service(92), (settings, conversation));
        let slow = hub.snapshot_subscribe(capacity(1), None).unwrap();
        for used in [None, Some(0), Some(123)] {
            hub.publish(|snapshot| {
                snapshot.1.context_tokens = used;
                snapshot.clone()
            })
            .unwrap();
        }
        assert!(matches!(
            slow.subscription.try_poll().unwrap(),
            SubscriptionPoll::ResyncRequired { .. }
        ));
        let fresh = hub.snapshot_subscribe(capacity(1), None).unwrap();
        assert_eq!(fresh.cursor.service, service(92));
        assert_eq!(fresh.cursor.revision, 3);
        assert_eq!(
            fresh
                .snapshot
                .0
                .local
                .as_ref()
                .unwrap()
                .selected_model
                .as_ref()
                .unwrap(),
            &selected
        );
        assert_eq!(fresh.snapshot.0.models[0].context_window, Some(256));
        assert_eq!(fresh.snapshot.1.context_tokens, Some(123));
        hub.publish(|snapshot| {
            snapshot.1.context_tokens = Some(0);
            snapshot.clone()
        })
        .unwrap();
        let SubscriptionPoll::Event(event) = fresh.subscription.try_poll().unwrap() else {
            panic!("atomic successor event")
        };
        assert_eq!(event.cursor.revision, 4);
        assert_eq!(
            event
                .value
                .0
                .local
                .unwrap()
                .selected_model
                .unwrap()
                .context_window,
            capacity_value
        );
        assert_eq!(event.value.1.context_tokens, Some(0));
        assert_eq!(
            hub.snapshot_subscribe(capacity(1), None)
                .unwrap()
                .snapshot
                .1
                .context_tokens,
            Some(0)
        );
    }
}

#[test]
fn editor_text_versions_are_nonzero_and_latest_empty_intent_survives_resync() {
    use octarium_api::{
        identity::{EditorTextVersion, RuntimeLease},
        snapshots::EditorTextObservation,
    };
    use serde::{
        Deserialize,
        de::value::{Error, I64Deserializer, U64Deserializer},
    };
    let version = EditorTextVersion::new(std::num::NonZeroU64::new(u64::MAX).unwrap());
    assert_eq!(version.get(), u64::MAX);
    assert_eq!(
        EditorTextVersion::deserialize(U64Deserializer::<Error>::new(u64::MAX)).unwrap(),
        version
    );
    assert!(EditorTextVersion::deserialize(U64Deserializer::<Error>::new(0)).is_err());
    assert!(EditorTextVersion::deserialize(I64Deserializer::<Error>::new(-1)).is_err());
    let lease = RuntimeLease {
        service: service(93),
        session: SessionKey {
            workspace: WorkspaceKey {
                backend: service(93).backend,
                workspace: octarium_domain::workspace::WorkspaceId::parse("editor").unwrap(),
            },
            session: octarium_domain::SessionId::new("editor"),
        },
        generation: 1,
    };
    let hub = EventHub::new(service(93), None::<EditorTextObservation>);
    let initial = hub.snapshot_subscribe(capacity(1), None).unwrap();
    assert!(initial.snapshot.is_none());
    for text in [" exact 🦀\n", ""] {
        hub.publish(|state| {
            *state = Some(EditorTextObservation {
                lease: lease.clone(),
                version,
                text: text.into(),
            });
            state.clone()
        })
        .unwrap();
    }
    assert!(matches!(
        initial.subscription.try_poll().unwrap(),
        SubscriptionPoll::ResyncRequired { .. }
    ));
    let fresh = hub.snapshot_subscribe(capacity(1), None).unwrap();
    let observation = fresh.snapshot.unwrap();
    assert_eq!(observation.lease, lease);
    assert_eq!(observation.version, version);
    assert_eq!(observation.text, "");
    assert!(matches!(
        fresh.subscription.try_poll().unwrap(),
        SubscriptionPoll::Empty
    ));
}
