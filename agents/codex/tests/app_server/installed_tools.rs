//! Real native execution and canonical tool recovery with a local scripted model peer.
use super::*;

#[test]
#[ignore = "explicit installed Codex command tool with isolated local provider; no credentials"]
fn installed_codex_default_workspace_write_executes_and_restores_a_real_command() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("codex-home");
    let evidence = root.path().join("requests.jsonl");
    let launcher = root.path().join("codex-local-tools");
    let provider =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/local-provider.py");
    let native = std::env::var("MORINO_CODEX_PATH").unwrap_or_else(|_| "codex".into());
    let quote = |value: &str| format!("'{}'", value.replace('\'', "'\\''"));
    std::fs::write(
        &launcher,
        format!(
            "#!/bin/sh\nexport MORINO_CODEX_FIXTURE_TOOLS=1\nexec python3 {} {} {} {} \"$@\"\n",
            quote(provider.to_str().unwrap()),
            quote(&native),
            quote(home.to_str().unwrap()),
            quote(evidence.to_str().unwrap())
        ),
    )
    .unwrap();
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut host =
        CodexHost::new(CodexConfig::new(launcher).with_startup_timeout(Duration::from_secs(20)));
    let (tx, wake) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let session = SessionId::new("codex-native-tools");
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let started = host
            .start(AgentLaunchRequest::new(session.clone(), root.path()))
            .unwrap();
        host.send(&session, prompt()).unwrap();
        let events = super::installed::native_wait(&mut host, &wake, settled);
        assert!(events.iter().any(|event| matches!(&event.kind, AgentEvent::Session(SessionEvent::ToolStart { tool_name, .. }) if tool_name=="shell")), "native command start missing: {events:?}");
        assert!(events.iter().any(|event| matches!(&event.kind, AgentEvent::Session(SessionEvent::ToolEnd { result, is_error:false, .. }) if result["content"][0]["text"].as_str().is_some_and(|text|text.contains("octarium_native_tool")))), "native command completion missing: {events:?}");
        assert!(
            !events.iter().any(|event| matches!(
                &event.kind,
                AgentEvent::Unknown { .. } | AgentEvent::Session(SessionEvent::Unknown { .. })
            )),
            "untranslated native tool notification: {events:?}"
        );
        assert_eq!(
            std::fs::read_to_string(root.path().join("octarium-native-write.txt")).unwrap(),
            "octarium_native_tool",
            "the default policy must permit an actual workspace write"
        );
        let mut conversation = octarium_domain::ConversationState::default();
        for event in &events {
            if let AgentEvent::Session(event) = &event.kind {
                conversation.apply(event.clone());
            }
        }
        assert_eq!(conversation.timeline.iter().filter(|row| matches!(row,octarium_domain::TimelineItem::HistoryMessage(message) if message.role==octarium_domain::session::message::MessageRole::ToolResult && message.plain_text().contains("octarium_native_tool"))).count(),1);
        assert!(!root.path().join(".morino").exists());
        assert!(host.stop(&session, Duration::from_secs(3)).is_terminal());
        host.start(
            AgentLaunchRequest::new(session.clone(), root.path()).resuming(started.native.locator),
        )
        .unwrap();
        let receipt = host
            .send(
                &session,
                SessionIntent::ReadHistory {
                    anchor: HistoryAnchor::Head,
                },
            )
            .unwrap();
        let events = super::installed::native_wait(&mut host, &wake, |events| {
            events.iter().any(|event|matches!(&event.kind,AgentEvent::Response(response) if response.id.as_deref()==Some(receipt.as_str())))
        });
        let batch = events
            .iter()
            .find_map(|event| match &event.kind {
                AgentEvent::Response(response) => match &response.payload {
                    ResponsePayload::History(Some(batch)) => Some(batch),
                    _ => None,
                },
                _ => None,
            })
            .unwrap();
        assert_eq!(batch.entries.iter().filter(|entry|matches!(&entry.kind, SessionEntryKind::Message(message) if message.role==octarium_domain::session::message::MessageRole::ToolResult && message.plain_text().contains("octarium_native_tool"))).count(),1,"native public history must retain the exact tool result: {batch:?}");
        assert_eq!(
            std::fs::read_to_string(evidence).unwrap().lines().count(),
            2,
            "one tool request and one post-tool answer"
        );
    }));
    assert!(host.stop(&session, Duration::from_secs(3)).is_terminal());
    if let Err(error) = outcome {
        std::panic::resume_unwind(error);
    }
}

#[test]
#[ignore = "explicit installed Codex hooks and background process with isolated local provider"]
fn installed_codex_internal_hook_does_not_escape_and_late_command_receipts_stay_owned() {
    let root = tempfile::tempdir().unwrap();
    let launcher = root.path().join("codex-local-background");
    let provider =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/local-provider.py");
    let native = std::env::var("MORINO_CODEX_PATH").unwrap_or_else(|_| "codex".into());
    let quote = |value: &str| format!("'{}'", value.replace('\'', "'\\''"));
    std::fs::write(&launcher, format!(
        "#!/bin/sh\nexport MORINO_CODEX_FIXTURE_TOOLS=background\nexport MORINO_CODEX_FIXTURE_HOOKS=1\nexec python3 {} {} {} {} \"$@\"\n",
        quote(provider.to_str().unwrap()), quote(&native),
        quote(root.path().join("home").to_str().unwrap()),
        quote(root.path().join("requests.jsonl").to_str().unwrap()),
    )).unwrap();
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut host =
        CodexHost::new(CodexConfig::new(launcher).with_startup_timeout(Duration::from_secs(20)));
    let (tx, wake) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let session = SessionId::new("codex-native-background");
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        host.start(AgentLaunchRequest::new(session.clone(), root.path()))
            .unwrap();
        host.send(&session, prompt()).unwrap();
        let events = super::installed::native_wait(&mut host, &wake, |events| {
            settled(events)
                && events.iter().any(|event| {
                    matches!(
                        &event.kind,
                        AgentEvent::Session(SessionEvent::ToolEnd {
                            execution_duration: Some(_),
                            ..
                        })
                    )
                })
        });
        let settled_at = events
            .iter()
            .position(|event| {
                matches!(&event.kind, AgentEvent::Session(SessionEvent::AgentSettled))
            })
            .unwrap();
        let ended_at = events
            .iter()
            .position(|event| {
                matches!(
                    &event.kind,
                    AgentEvent::Session(SessionEvent::ToolEnd {
                        is_error: false,
                        execution_duration: Some(_),
                        ..
                    })
                )
            })
            .unwrap();
        assert!(
            settled_at < ended_at,
            "fixture must exercise a real late command receipt"
        );
        let returned_at = events
            .iter()
            .position(|event| {
                matches!(
                    &event.kind,
                    AgentEvent::Session(SessionEvent::ToolEnd {
                        execution_duration: None,
                        ..
                    })
                )
            })
            .expect("the yielded invocation must return before the process exits");
        assert!(
            returned_at < settled_at,
            "tool completion must not wait for turn settlement"
        );
        assert!(!events[settled_at + 1..].iter().any(|event| matches!(
            &event.kind,
            AgentEvent::Session(SessionEvent::AgentStart | SessionEvent::TurnStart)
        )));
        let mut state = octarium_domain::ConversationState::default();
        for event in &events {
            if let AgentEvent::Session(event) = &event.kind {
                assert!(
                    !matches!(
                        event,
                        SessionEvent::HookObserved(_) | SessionEvent::HookRetentionUpdated(_)
                    ),
                    "native preToolUse must stay inside the Codex adapter"
                );
                state.apply(event.clone());
            }
        }
        assert_eq!(state.phase, octarium_domain::ConversationPhase::Settled);
        assert_eq!(state.activities.len(), 1);
        assert!(
            state
                .activities
                .values()
                .all(|activity| activity.state == octarium_domain::ActivityState::Succeeded)
        );
        assert!(!state.timeline.iter().any(|row| matches!(
            row,
            octarium_domain::TimelineItem::Hook(_)
                | octarium_domain::TimelineItem::HookRetention(_)
        )));
        assert_eq!(
            std::fs::read_to_string(root.path().join("octarium-native-write.txt")).unwrap(),
            "octarium_native_tool"
        );
        assert!(!events.iter().any(|event| matches!(
            &event.kind,
            AgentEvent::Unknown { .. } | AgentEvent::Session(SessionEvent::Unknown { .. })
        )));
    }));
    assert!(host.stop(&session, Duration::from_secs(3)).is_terminal());
    if let Err(error) = outcome {
        std::panic::resume_unwind(error);
    }
}
