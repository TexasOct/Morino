use octarium_api::{
    BackendId, MessageKey, ServiceId, SessionKey, WorkspaceKey,
    identity::EventCursor,
    snapshots::{BackendSnapshot, SessionCommandInventory, SessionSnapshot},
};
use octarium_domain::{
    ConversationState, RuntimeState, SessionId, SessionSummary, workspace::WorkspaceId,
};
use octarium_protocol::OperationRequest;
use octarium_transport::UnixTransport;
use octarium_wire::session::WireSessionUpdate;

use super::*;

pub(super) fn snapshot() -> SessionSnapshot {
    let key = SessionKey {
        workspace: WorkspaceKey {
            backend: BackendId::parse("local").unwrap(),
            workspace: WorkspaceId::new(),
        },
        session: SessionId::new("session"),
    };
    SessionSnapshot {
        reading_window: None,
        read_state: Default::default(),
        summary: SessionSummary {
            id: key.session.clone(),
            session_file: None,
            workspace_root: "/tmp/session-update".into(),
            name: None,
            name_display: None,
            first_message: None,
            last_activity: 0,
            runtime_state: RuntimeState::Idle,
            unread_activity: false,
        },
        key,
        opening: None,
        generation: Some(1),
        input_capabilities: None,
        permissions: vec![],
        permission_timeout: None,
        commands: None,
        transition_prepared: false,
        extension_request_version: None,
        editor_text: None,
        revision: 1,
        transcript: Default::default(),
        conversation: (&ConversationState::default()).into(),
        settings: Default::default(),
        runtime: RuntimeState::Idle,
        queue: vec![],
        queue_state: None,
    }
}

fn backend(session: SessionSnapshot) -> BackendSnapshot {
    BackendSnapshot {
        cursor: EventCursor {
            service: ServiceId {
                backend: session.key.workspace.backend.clone(),
                epoch: 7,
            },
            revision: 10,
        },
        registry: Default::default(),
        sessions: vec![Arc::new(session)],
        terminal_agents: vec![],
        queue_recoveries: vec![],
    }
}

#[test]
fn wrong_control_patch_cursor_recovers_from_a_fresh_workspace_control_snapshot() {
    exercise_control_patch_recovery(false);
}

#[test]
fn wrong_control_patch_cursor_recovery_frees_the_old_subscription_at_capacity() {
    exercise_control_patch_recovery(true);
}

fn exercise_control_patch_recovery(at_capacity: bool) {
    use std::time::Instant;

    use octarium_protocol::{ChannelId, FrameKind, encode};
    use octarium_transport::Transport;
    use octarium_wire::{
        catalog::WireRegistrySnapshot,
        error::{WireBackendError, WireErrorCode},
        lifecycle::{
            OPERATION_SUBSCRIBE, OPERATION_UNSUBSCRIBE, WireSubscribeReply, WireSubscriptionEvent,
            WireSubscriptionSnapshot, WireUnsubscribed,
        },
        session::WireSessionSnapshot,
    };

    use super::permission_tests::{pair, reply, request, workspace};

    let mut before = snapshot();
    before.key.workspace = workspace().to_api().unwrap();
    let mut after = before.clone();
    after.summary.unread_activity = true;
    after.revision += 1;
    // This patch names a baseline the client has never observed.
    let bad = WireSessionUpdate::between_with_stream_delta(&before, &after, 9, None).unwrap();
    let seed = backend(before.clone());
    let service = seed.cursor.service.clone();
    let expected = after.clone();
    let (allow_refresh, permitted) = std::sync::mpsc::channel();
    let (refresh_requested, observed_refresh) = std::sync::mpsc::channel();
    let (finish, finished) = std::sync::mpsc::channel();
    let (client, server) = pair(move |mut lane, link| {
        let send_snapshot =
            |lane: &mut UnixTransport, call: OperationRequest, revision, row: &SessionSnapshot| {
                assert_eq!(call.name.as_str(), OPERATION_SUBSCRIBE);
                assert_eq!(call.arguments["mode"], "workspace_control");

                let id = call.arguments["subscription"].as_u64().unwrap();
                reply(
                    lane,
                    &link,
                    call,
                    serde_json::to_value(WireSubscribeReply {
                        subscription: id,
                        result: WireSubscribeResult::Snapshot {
                            snapshot: Box::new(WireSubscriptionSnapshot {
                                subscription: id,
                                workspace: workspace(),
                                service: (&seed.cursor.service).into(),
                                revision,
                                registry: WireRegistrySnapshot::from(&seed.registry),
                                terminal_agents: vec![],
                                queue_recoveries: vec![],
                                sessions: vec![WireSessionSnapshot::try_from(row).unwrap()],
                            }),
                        },
                    })
                    .unwrap(),
                );
                id
            };
        let call = request(&mut lane, &link);
        let id = send_snapshot(&mut lane, call, 10, &before);
        lane.send(
            &encode(
                FrameKind::Event,
                ChannelId::CONTROL,
                &WireSubscriptionEvent {
                    subscription: id,
                    revision: 12,
                    event: WireSubscriptionEventBody::SessionUpdated {
                        update: Box::new(bad),
                    },
                },
                &link.limits,
            )
            .unwrap(),
        )
        .unwrap();
        let mut recovery = request(&mut lane, &link);
        if at_capacity {
            assert_eq!(recovery.name.as_str(), OPERATION_SUBSCRIBE);
            let rejected = recovery.arguments["subscription"].as_u64().unwrap();
            reply(
                &mut lane,
                &link,
                recovery,
                serde_json::to_value(WireSubscribeReply {
                    subscription: rejected,
                    result: WireSubscribeResult::Failed {
                        error: WireBackendError::new(
                            WireErrorCode::Backpressure,
                            "subscription capacity",
                        ),
                    },
                })
                .unwrap(),
            );
            let retire = request(&mut lane, &link);
            assert_eq!(retire.name.as_str(), OPERATION_UNSUBSCRIBE);
            assert_eq!(retire.arguments["subscription"], id);
            reply(
                &mut lane,
                &link,
                retire,
                serde_json::to_value(WireUnsubscribed {
                    subscription: id,
                    removed: true,
                })
                .unwrap(),
            );
            recovery = request(&mut lane, &link);
            assert_ne!(recovery.arguments["subscription"], rejected);
        }
        refresh_requested.send(()).unwrap();
        permitted.recv_timeout(Duration::from_secs(5)).unwrap();
        send_snapshot(&mut lane, recovery, 12, &after);
        finished.recv_timeout(Duration::from_secs(5)).unwrap();
    });
    let (initial, subscription) = client
        .subscribe_workspace_control(&workspace(), all_subscription_resources(&workspace()))
        .unwrap();
    let WireSubscribeResult::Snapshot { snapshot: initial } = initial.result else {
        panic!("snapshot")
    };
    let initial = initial.to_api().unwrap();
    let cache = Arc::new(Mutex::new(initial.clone()));
    let events = Arc::new(SubscriptionSource::new(initial.cursor.clone()));
    let stop = Arc::new(AtomicBool::new(false));
    let worker = crate::async_runtime::spawn({
        let (client, cache, stop) = (client.clone(), cache.clone(), stop.clone());
        async move {
            event_loop_async(
                client,
                workspace(),
                workspace().to_api().unwrap(),
                service,
                events,
                cache,
                Arc::new(tokio::sync::Mutex::new(Some(subscription))),
                stop,
                Arc::new(Mutex::new(None)),
                Default::default(),
            )
            .await
        }
    });
    observed_refresh
        .recv_timeout(Duration::from_secs(5))
        .unwrap();
    assert_eq!(cache.lock().unwrap().cursor.revision, 10);
    assert_eq!(cache.lock().unwrap().sessions, initial.sessions);
    allow_refresh.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if cache.lock().unwrap().cursor.revision == 12 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "authoritative recovery did not publish"
        );
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(*cache.lock().unwrap().sessions[0], expected);
    stop.store(true, Ordering::Release);
    crate::async_runtime::runtime().block_on(worker).unwrap();
    finish.send(()).unwrap();
    server.join().unwrap();
}

#[test]
fn partial_events_merge_without_losing_independent_state() {
    let before = snapshot();
    let mut cache = backend(before.clone());
    let mut after = before.clone();
    after.commands = Some(SessionCommandInventory::new(1, vec![]));
    let patch = WireSessionUpdate::between_with_stream_delta(&before, &after, 10, None).unwrap();
    assert!(matches!(
        apply_event(
            &mut cache,
            WireSubscriptionEventBody::SessionUpdated {
                update: Box::new(patch)
            }
        )
        .unwrap(),
        Some(BackendEvent::SessionChanged(_))
    ));
    assert_eq!(*cache.sessions[0], after);
    assert_eq!(
        cache.cursor.revision, 10,
        "only the caller commits the event cursor"
    );
    cache.cursor.revision = 14;
    let mut thinking = after.clone();
    thinking.settings.context = 3;
    let patch = WireSessionUpdate::between_with_stream_delta(&after, &thinking, 14, None).unwrap();
    apply_event(
        &mut cache,
        WireSubscriptionEventBody::SessionUpdated {
            update: Box::new(patch),
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(*cache.sessions[0], thinking);
}

#[test]
fn missing_or_wrong_cursor_baseline_requests_resync_without_mutation() {
    let before = snapshot();
    for missing in [false, true] {
        let mut cache = backend(before.clone());
        if missing {
            cache.sessions.clear();
        }
        let patch = WireSessionUpdate::between_with_stream_delta(
            &before,
            &before,
            if missing { 10 } else { 9 },
            None,
        )
        .unwrap();
        assert!(
            apply_event(
                &mut cache,
                WireSubscriptionEventBody::SessionUpdated {
                    update: Box::new(patch)
                }
            )
            .unwrap()
            .is_none()
        );
        assert_eq!(cache.cursor.revision, 10);
        assert_eq!(cache.sessions.len(), usize::from(!missing));
        if !missing {
            assert_eq!(*cache.sessions[0], before);
        }
    }
}

#[test]
fn resubscription_cannot_mix_service_lifetimes_or_rewind_the_baseline() {
    let before = backend(snapshot());
    let mut fresh = before.clone();
    assert!(validate_fresh_snapshot(&before, &fresh, 0).is_ok());
    assert!(validate_fresh_snapshot(&before, &fresh, 11).is_err());
    fresh.cursor.revision = 9;
    assert!(validate_fresh_snapshot(&before, &fresh, 0).is_err());
    fresh.cursor.revision = 11;
    assert!(validate_fresh_snapshot(&before, &fresh, 11).is_ok());
    fresh.cursor.service.epoch += 1;
    assert!(validate_fresh_snapshot(&before, &fresh, 11).is_err());
}

#[test]
fn workspace_release_removes_cached_sessions() {
    let before = snapshot();
    let mut cache = backend(before.clone());
    apply_event(
        &mut cache,
        WireSubscriptionEventBody::WorkspaceReleased {
            workspace: WireWorkspaceKey::from(&before.key.workspace),
        },
    )
    .unwrap()
    .unwrap();
    assert!(cache.sessions.is_empty());
}

#[test]
fn conversation_timeline_append_merges_into_the_cached_session_and_rejects_bad_anchors() {
    use octarium_domain::{
        TimelineItem,
        session::message::{ContentBlock, MessageRole, NormalizedMessage},
    };
    use octarium_wire::conversation::WireTimelinePatch;

    fn timeline_message(id: &str) -> TimelineItem {
        let mut message = NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::Text(id.into())],
            serde_json::json!({}),
        );
        message.source_entry_id = Some(id.into());
        TimelineItem::Message(message)
    }

    let mut before = snapshot();
    before.conversation.timeline = vec![timeline_message("a"), timeline_message("b")];
    before.conversation.timeline_sequences = vec![Some(1), Some(2)];
    let mut cache = backend(before.clone());

    let mut after = before.clone();
    after.conversation.timeline.push(timeline_message("c"));
    after.conversation.timeline_sequences.push(Some(3));
    let patch = WireSessionUpdate::between_with_stream_delta(&before, &after, 10, None).unwrap();
    assert!(matches!(
        patch.conversation.as_ref().unwrap().timeline,
        WireTimelinePatch::Append(_)
    ));
    assert!(
        apply_event(
            &mut cache,
            WireSubscriptionEventBody::SessionUpdated {
                update: Box::new(patch)
            }
        )
        .unwrap()
        .is_some()
    );
    assert_eq!(*cache.sessions[0], after);
    assert_eq!(cache.cursor.revision, 10);

    cache.cursor.revision = 11;
    let mut third = after.clone();
    third.conversation.timeline.push(timeline_message("d"));
    third.conversation.timeline_sequences.push(Some(4));
    let mut bad = WireSessionUpdate::between_with_stream_delta(&after, &third, 11, None).unwrap();
    let Some(conversation) = bad.conversation.as_mut() else {
        panic!("conversation patch")
    };
    let WireTimelinePatch::Append(append) = &mut conversation.timeline else {
        panic!("append")
    };
    append.after.sequence = 99;
    assert!(
        apply_event(
            &mut cache,
            WireSubscriptionEventBody::SessionUpdated {
                update: Box::new(bad)
            }
        )
        .is_err()
    );
    assert_eq!(
        *cache.sessions[0], after,
        "a rejected append must not mutate the cached baseline"
    );
    assert_eq!(cache.cursor.revision, 11);
}

#[test]
fn workspace_control_accepts_composite_entry_ids_above_256_utf16_units() {
    let before = snapshot();
    let mut cache = backend(before.clone());
    let mut after = before.clone();
    let long_id = format!(
        "[\"01a2191f-6b10-7e53-8b3b-da5d5a208936\",\"turn_{}\",\"item_{}\",0]",
        "a".repeat(120),
        "b".repeat(160)
    );
    assert!(long_id.encode_utf16().count() > 256);
    after.read_state.latest = Some(MessageKey {
        session: after.key.clone(),
        source_epoch: 1,
        native_session: SessionId::new("01a2191f-6b10-7e53-8b3b-da5d5a208936"),
        entry_id: long_id,
    });
    after.revision += 1;

    let patch = WireSessionUpdate::between_with_stream_delta(
        &before.workspace_control(),
        &after.workspace_control(),
        10,
        None,
    )
    .unwrap();
    let applied = apply_event(
        &mut cache,
        WireSubscriptionEventBody::SessionUpdated {
            update: Box::new(patch),
        },
    )
    .expect("composite entry_id update must decode cleanly");
    assert!(applied.is_some());
    assert_eq!(cache.sessions[0].read_state, after.read_state);
}
