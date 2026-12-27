//! Actual Desktop registration → Backend queue custody → SDK peer controls.
use morino_api::{
    BackendHandle, SessionKey,
    commands::{
        ModelChoice, QueueItemAction, QueueItemDisposition, SessionSettingsFence, SettingsChange,
        SettingsIntent,
    },
    identity::RuntimeLease,
    snapshots::{SessionSnapshot, SettingsSnapshot},
};
use morino_domain::session::{
    conversation::TimelineItem,
    message::{ContentBlock, MessageRole},
    queue::QueuePauseReason,
};

use super::*;

fn snapshot(handle: &BackendHandle, session: &SessionKey) -> Box<SessionSnapshot> {
    let query = retry(|| {
        handle.query(Query::Session {
            session: session.clone(),
        })
    });
    let RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) =
        query.wait_timeout(Duration::from_secs(3)).unwrap()
    else {
        panic!("session unavailable")
    };
    snapshot
}
fn until(
    handle: &BackendHandle,
    session: &SessionKey,
    ready: impl Fn(&SessionSnapshot) -> bool,
) -> Box<SessionSnapshot> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let snapshot = snapshot(handle, session);
        if ready(&snapshot) {
            return snapshot;
        }
        assert!(
            Instant::now() < deadline,
            "queue snapshot did not settle: {snapshot:?}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}
fn users(snapshot: &SessionSnapshot) -> Vec<String> {
    snapshot
        .conversation
        .timeline
        .iter()
        .filter_map(|item| match item {
            TimelineItem::Message(message) | TimelineItem::HistoryMessage(message)
                if message.role == MessageRole::User =>
            {
                Some(
                    message
                        .blocks
                        .iter()
                        .filter_map(|block| match block {
                            ContentBlock::Text(text) => Some(text.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join(""),
                )
            }
            _ => None,
        })
        .collect()
}
fn connect(handle: &BackendHandle, session: &SessionKey) -> SettingsSnapshot {
    let request = retry(|| {
        handle.command(Command::EnsureSessionRuntime {
            session: session.clone(),
        })
    });
    let result = request.wait_timeout(Duration::from_secs(5)).unwrap();
    assert!(
        matches!(
            result,
            RequestPoll::Ready(Ok(CommandResult::RuntimeAttached { .. }))
        ),
        "connect: {result:?}"
    );
    let settings = await_settings(handle, session, |s| {
        s.confirmed_lease.is_some() && s.operation.is_none() && s.failure.is_none()
    });
    let snapshot = snapshot(handle, session);
    let caps = snapshot.input_capabilities.unwrap();
    assert!(caps.queue_follow_up && caps.queue_resume);
    assert!(!caps.queue_steering);
    assert!(users(&snapshot).is_empty(), "Connect never submits input");
    settings
}
fn send(handle: &BackendHandle, session: &SessionKey, text: &str, mode: PromptMode) {
    let request = retry(|| {
        handle.command(Command::Prompt {
            session: session.clone(),
            text: text.into(),
            mode,
        })
    });
    let result = request.wait_timeout(Duration::from_secs(5)).unwrap();
    assert!(
        matches!(result, RequestPoll::Ready(Ok(CommandResult::Delivered(_)))),
        "delivery: {result:?}"
    );
}

#[test]
fn registered_fifo_keeps_queued_occurrences_out_of_history_and_resumes_only_the_paused_head() {
    for (mode, changed) in [
        ("fifo-same-settings", false),
        ("fifo-changed-settings", true),
    ] {
        let config = AcpAgentConfig::new("python3").args([
            format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR")),
            mode.into(),
        ]);
        with_session(config, |handle, session| {
            let settings = connect(handle, session);
            let lease = settings.confirmed_lease.clone().unwrap();
            let revision = settings.session_settings.as_ref().unwrap().revision;
            send(handle, session, "active", PromptMode::Prompt);
            send(handle, session, "identical", PromptMode::FollowUp);
            send(handle, session, "identical", PromptMode::FollowUp);
            let queued = until(handle, session, |s| {
                s.queue.len() == 2 && s.queue.iter().all(|item| item.mutable)
            });
            assert_eq!(users(&queued), ["active"]);
            assert_ne!(queued.queue[0].item, queued.queue[1].item);
            let ids: Vec<_> = queued.queue.iter().map(|item| item.item.clone()).collect();
            let setter = retry(|| {
                handle.command(Command::Settings {
                    session: session.clone(),
                    intent: SettingsIntent::Fenced {
                        fence: SessionSettingsFence::new(lease.clone(), revision),
                        change: SettingsChange::Model(ModelChoice {
                            provider: agent::KEY.into(),
                            id: "model-a".into(),
                        }),
                    },
                })
            });
            let result = setter.wait_timeout(Duration::from_secs(3)).unwrap();
            assert!(
                matches!(
                    result,
                    RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
                ),
                "setter: {result:?}"
            );
            let after = await_settings(handle, session, |s| {
                s.operation.is_none() && s.failure.is_none()
            });
            assert_eq!(
                after.session_settings.as_ref().unwrap().revision != revision,
                changed
            );
            if changed {
                let paused = until(handle, session, |s| {
                    s.queue_state
                        .is_some_and(|state| state.pause == Some(QueuePauseReason::SettingsChanged))
                        && s.queue.iter().all(|item| item.mutable)
                });
                assert_eq!(users(&paused), ["active"]);
                assert_eq!(
                    paused
                        .queue
                        .iter()
                        .map(|item| item.item.clone())
                        .collect::<Vec<_>>(),
                    ids
                );
                let wrong = retry(|| {
                    handle.command(Command::ChangeQueueItem {
                        lease: lease.clone(),
                        item: ids[1].clone(),
                        action: QueueItemAction::Resume,
                    })
                });
                assert!(matches!(
                    wrong.wait_timeout(Duration::from_secs(3)).unwrap(),
                    RequestPoll::Ready(Err(_))
                ));
                let resume = retry(|| {
                    handle.command(Command::ChangeQueueItem {
                        lease: lease.clone(),
                        item: ids[0].clone(),
                        action: QueueItemAction::Resume,
                    })
                });
                let result = resume.wait_timeout(Duration::from_secs(5)).unwrap();
                assert!(
                    matches!(result, RequestPoll::Ready(Ok(CommandResult::QueueItemChanged(ref receipt))) if receipt.action == QueueItemAction::Resume && receipt.disposition == QueueItemDisposition::Applied && receipt.error.is_none() && receipt.recovery.is_empty()),
                    "resume: {result:?}"
                );
            }
            let done = until(handle, session, |s| {
                s.queue.is_empty()
                    && s.conversation.phase == ConversationPhase::Settled
                    && users(s).len() == 3
            });
            assert_eq!(users(&done), ["active", "identical", "identical"]);
        });
    }
}

#[test]
fn one_registration_isolates_new_sessions_settings_history_and_physical_stop() {
    let config = AcpAgentConfig::new("python3").args([
        format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR")),
        "isolated-config-settings".into(),
    ]);
    with_session(config, |handle, a| {
        let created = retry(|| {
            handle.command(Command::CreateSession {
                workspace: a.workspace.clone(),
            })
        });
        let RequestPoll::Ready(Ok(CommandResult::SessionCreated(b))) =
            created.wait_timeout(Duration::from_secs(25)).unwrap()
        else {
            panic!("second session creation incomplete")
        };
        assert_ne!(a, &b);
        await_settings(handle, &b, |settings| settings.catalog_loaded);
        let before_a = connect(handle, a);
        let before_b = connect(handle, &b);
        let lease_a = before_a.confirmed_lease.clone().unwrap();
        let lease_b = before_b.confirmed_lease.clone().unwrap();
        assert_eq!(&lease_a.session, a);
        assert_eq!(lease_b.session, b);
        let model = |settings: &SettingsSnapshot| {
            settings
                .confirmed
                .as_ref()
                .and_then(|selection| selection.model.as_ref())
                .map(|model| model.id.clone())
                .unwrap()
        };
        assert_eq!(model(&before_a), "model-b");
        assert_eq!(model(&before_b), "model-b");
        let change = retry(|| {
            handle.command(Command::Settings {
                session: a.clone(),
                intent: SettingsIntent::Fenced {
                    fence: SessionSettingsFence::new(
                        lease_a.clone(),
                        before_a.session_settings.as_ref().unwrap().revision,
                    ),
                    change: SettingsChange::Model(ModelChoice {
                        provider: agent::KEY.into(),
                        id: "model-a".into(),
                    }),
                },
            })
        });
        let outcome = change.wait_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            matches!(
                outcome,
                RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
            ),
            "A setter: {outcome:?}"
        );
        await_settings(handle, a, |settings| {
            model(settings) == "model-a" && settings.operation.is_none()
        });
        let unchanged_b = read_settings(handle, &b);
        assert_eq!(model(&unchanged_b), "model-b");
        assert_eq!(unchanged_b.confirmed_lease.as_ref(), Some(&lease_b));
        assert_eq!(
            unchanged_b.session_settings.as_ref().unwrap().revision,
            before_b.session_settings.as_ref().unwrap().revision
        );
        send(handle, a, "A private prompt", PromptMode::Prompt);
        send(handle, &b, "B private prompt", PromptMode::Prompt);
        let done_a = until(handle, a, |snapshot| {
            snapshot.conversation.phase == ConversationPhase::Settled && users(snapshot).len() == 1
        });
        let done_b = until(handle, &b, |snapshot| {
            snapshot.conversation.phase == ConversationPhase::Settled && users(snapshot).len() == 1
        });
        assert_eq!(users(&done_a), ["A private prompt"]);
        assert_eq!(users(&done_b), ["B private prompt"]);
        let released = retry(|| {
            handle.command(Command::ReleaseSession {
                lease: lease_a.clone(),
            })
        });
        let result = released.wait_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            matches!(result, RequestPoll::Ready(Ok(CommandResult::Released { lease })) if lease == lease_a)
        );
        send(handle, &b, "B after A stopped", PromptMode::Prompt);
        let after = until(handle, &b, |snapshot| {
            snapshot.conversation.phase == ConversationPhase::Settled && users(snapshot).len() == 2
        });
        assert_eq!(users(&after), ["B private prompt", "B after A stopped"]);
        let still_b = read_settings(handle, &b);
        assert_eq!(still_b.confirmed_lease.as_ref(), Some(&lease_b));
        assert_eq!(model(&still_b), "model-b");
    });
}

#[test]
fn registered_stop_clears_original_queue_before_abort_and_does_not_admit_queued_history() {
    let config = AcpAgentConfig::new("python3").args([
        format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR")),
        "cancel".into(),
    ]);
    with_session(config, |handle, session| {
        let settings = connect(handle, session);
        let lease: RuntimeLease = settings.confirmed_lease.unwrap();
        send(handle, session, "active", PromptMode::Prompt);
        send(handle, session, "first", PromptMode::FollowUp);
        send(handle, session, "second", PromptMode::FollowUp);
        until(handle, session, |s| {
            s.queue.len() == 2 && s.queue.iter().all(|item| item.mutable)
        });
        let stop = retry(|| {
            handle.command(Command::StopWork {
                lease: lease.clone(),
            })
        });
        let result = stop.wait_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            matches!(result, RequestPoll::Ready(Ok(CommandResult::QueueControlled(ref receipt))) if receipt.clear.as_ref().is_ok_and(|clear| clear.follow_up == ["first", "second"]) && matches!(receipt.abort, Some(Ok(())))),
            "stop: {result:?}"
        );
        let done = until(handle, session, |s| {
            s.queue.is_empty() && s.conversation.phase == ConversationPhase::Settled
        });
        assert_eq!(users(&done), ["active"]);
    });
}

#[test]
fn registered_steering_send_now_steers_active_turn_and_keeps_follow_up_queued() {
    let config = AcpAgentConfig::new("python3").args([
        format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR")),
        "steer".into(),
    ]);
    let product = agent::PRODUCT.with_prompt_steering();
    with_session_registration(
        agent::registration_with_product(config, product),
        |handle, session| {
            let request = retry(|| {
                handle.command(Command::EnsureSessionRuntime {
                    session: session.clone(),
                })
            });
            let result = request.wait_timeout(Duration::from_secs(5)).unwrap();
            assert!(matches!(
                result,
                RequestPoll::Ready(Ok(CommandResult::RuntimeAttached { .. }))
            ));
            let settings = await_settings(handle, session, |s| {
                s.confirmed_lease.is_some() && s.operation.is_none() && s.failure.is_none()
            });
            let lease: RuntimeLease = settings.confirmed_lease.unwrap();
            let initial = snapshot(handle, session);
            assert!(initial.input_capabilities.unwrap().queue_steering);

            send(handle, session, "active", PromptMode::Prompt);
            until(handle, session, |s| {
                s.conversation.phase == ConversationPhase::Streaming && users(s) == ["active"]
            });
            send(handle, session, "later", PromptMode::FollowUp);
            send(handle, session, "urgent", PromptMode::FollowUp);
            let queued = until(handle, session, |s| {
                s.queue.len() == 2 && s.queue.iter().all(|item| item.mutable)
            });
            let urgent_id = queued.queue[1].item.clone();
            let send_now = retry(|| {
                handle.command(Command::ChangeQueueItem {
                    lease: lease.clone(),
                    item: urgent_id.clone(),
                    action: QueueItemAction::SendNow,
                })
            });
            let result = send_now.wait_timeout(Duration::from_secs(5)).unwrap();
            assert!(
                matches!(
                    result,
                    RequestPoll::Ready(Ok(CommandResult::QueueItemChanged(ref receipt)))
                        if receipt.action == QueueItemAction::SendNow
                            && receipt.disposition == QueueItemDisposition::Applied
                            && receipt.error.is_none()
                ),
                "send_now: {result:?}"
            );
            let done = until(handle, session, |s| {
                s.queue.is_empty()
                    && s.conversation.phase == ConversationPhase::Settled
                    && users(s).len() == 3
            });
            assert_eq!(users(&done), ["active", "urgent", "later"]);
        },
    );
}
