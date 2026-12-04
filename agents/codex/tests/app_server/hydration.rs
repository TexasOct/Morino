use super::*;

#[test]
fn resumes_recover_native_patch_without_inventing_unpersisted_live_output() {
    use octarium_domain::session::message::{ContentBlock, MessageRole};
    let (root, mut host, session, wake) = host("file-output");
    let started = host
        .start(AgentLaunchRequest::new(session.clone(), root.path()))
        .unwrap();
    host.send(&session, prompt()).unwrap();
    let live = wait(&mut host, &wake, settled);
    assert!(live.iter().any(|event| matches!(&event.kind,
        AgentEvent::Session(SessionEvent::ToolEnd { tool_name, result, .. })
        if tool_name == "apply_patch" && result["content"][0]["text"] == "first\nsecond\n"
            && result["content"][1]["text"] == "+terminal")));
    let native = started.native.locator.clone();
    for generation in 1..=3 {
        let receipt = host
            .send(
                &session,
                SessionIntent::ReadHistory {
                    anchor: HistoryAnchor::Head,
                },
            )
            .unwrap();
        let events = wait(&mut host, &wake, |events| {
            events.iter().any(|event| {
                matches!(&event.kind,
            AgentEvent::Response(response) if response.id.as_deref() == Some(receipt.as_str()))
            })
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
        assert_eq!(batch.entries.len(), 4);
        let results: Vec<_> = batch
            .entries
            .iter()
            .filter_map(|entry| match &entry.kind {
                SessionEntryKind::Message(message) if message.role == MessageRole::ToolResult => {
                    Some(message)
                }
                _ => None,
            })
            .collect();
        assert_eq!(results.len(), 1);
        assert_eq!(
            results[0].blocks,
            if generation == 1 {
                vec![
                    ContentBlock::Text("first\nsecond\n".into()),
                    ContentBlock::Text("+terminal".into()),
                ]
            } else {
                vec![ContentBlock::Text("+terminal".into())]
            }
        );
        assert!(results[0].raw.value()["item"].get("output").is_none());
        assert!(
            results[0].raw.value()["item"]
                .get("octariumObservedFileOutput")
                .is_none()
        );
        assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());
        let saved = registration::registration(CodexConfig::new(root.path().join("codex fixture")))
            .catalog
            .unwrap()
            .open_saved(root.path(), &started.native.session_id, &native)
            .unwrap();
        assert_eq!(saved.history.batch.entries.len(), batch.entries.len());
        let restored = saved
            .history
            .batch
            .entries
            .iter()
            .find_map(|entry| match &entry.kind {
                SessionEntryKind::Message(message) if message.role == MessageRole::ToolResult => {
                    Some(message)
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(
            restored.blocks,
            vec![ContentBlock::Text("+terminal".into())]
        );
        assert!(!root.path().join(".octarium").exists());
        if generation < 3 {
            assert_eq!(
                host.start(
                    AgentLaunchRequest::new(session.clone(), root.path()).resuming(native.clone())
                )
                .unwrap()
                .generation,
                generation + 1
            );
        }
    }
}

#[test]
fn hydration_overlap_is_idempotent_and_active_resume_refuses_instead_of_guessing() {
    for mode in ["replay-resume", "active-resume"] {
        let (root, mut host, session, wake) = host(mode);
        let started = host
            .start(AgentLaunchRequest::new(session.clone(), root.path()))
            .unwrap();
        host.send(&session, prompt()).unwrap();
        wait(&mut host, &wake, settled);
        let read = host.send(&session, SessionIntent::ReadSelection).unwrap();
        let events = wait(&mut host, &wake, |events| {
            events.iter().any(|event| {
                matches!(&event.kind,
            AgentEvent::Response(response) if response.id.as_deref()==Some(read.as_str()))
            })
        });
        assert!(events.iter().any(|event| matches!(&event.kind, AgentEvent::Response(response) if matches!(&response.payload, ResponsePayload::Selection(Ok(selection)) if selection.session_id == started.native.session_id.0 && selection.session_file.is_none()))));
        let native = started.native.locator;
        assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());
        let resumed =
            host.start(AgentLaunchRequest::new(session.clone(), root.path()).resuming(native));
        if mode == "active-resume" {
            assert!(
                matches!(resumed, Err(AgentStartError::Transport { ref detail, .. }) if detail.contains("live rejoin is not supported")),
                "{resumed:?}"
            );
        } else {
            assert_eq!(resumed.unwrap().generation, 2);
            let events = host.poll();
            assert!(
                !events.iter().any(|event| matches!(
                    event.kind,
                    AgentEvent::Session(SessionEvent::AgentStart)
                )),
                "hydrated turns must not restart: {events:?}"
            );
            let read = host
                .send(
                    &session,
                    SessionIntent::ReadHistory {
                        anchor: HistoryAnchor::Head,
                    },
                )
                .unwrap();
            let events = wait(&mut host, &wake, |events| {
                events.iter().any(|event| {
                    matches!(&event.kind,
                AgentEvent::Response(response) if response.id.as_deref()==Some(read.as_str()))
                })
            });
            assert!(events.iter().any(|event| matches!(&event.kind, AgentEvent::Response(response)
                if matches!(&response.payload, ResponsePayload::History(Some(batch)) if batch.entries.len()==2))));
        }
        assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());
    }
}
