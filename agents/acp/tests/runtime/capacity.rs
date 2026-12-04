use octarium_domain::session::{history::SessionEntryKind, message::ContentBlock};

use super::*;

#[test]
fn saved_history_retains_a_record_larger_than_the_live_update_limit() {
    let directory = tempfile::tempdir().unwrap();
    let registration = agent::registration(config("history-large-record"));
    let saved = registration
        .catalog
        .as_ref()
        .unwrap()
        .saved_sessions(directory.path(), directory.path())
        .unwrap();
    let mut host = registration.factory.host();
    let local = SessionId::new("large-history-record");
    let (tx, rx) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    host.start(
        AgentLaunchRequest::new(local.clone(), &saved[0].summary.workspace_root)
            .resuming(saved[0].native.clone()),
    )
    .unwrap();
    let request = host
        .send(
            &local,
            SessionIntent::ReadHistory {
                anchor: HistoryAnchor::Head,
            },
        )
        .unwrap();
    let events = pump(host.as_mut(), &rx, |events| {
        events.iter().any(|event| {
        matches!(&event.kind, AgentEvent::Response(response) if response.id.as_deref() == Some(request.as_str()))
    })
    });
    let ResponsePayload::History(Some(history)) = &response_for(&events, &request).payload else {
        panic!("expected loaded history");
    };
    assert_eq!(history.entries.len(), 2);
    let SessionEntryKind::Message(answer) = &history.entries[1].kind else {
        panic!("expected historical answer");
    };
    assert!(
        matches!(answer.blocks.as_slice(), [ContentBlock::Text(text)] if text == &"x".repeat(1024 * 1024 + 1))
    );
}

#[cfg(unix)]
#[test]
fn discovery_and_resume_agree_when_the_workspace_has_an_alias() {
    let directories = tempfile::tempdir().unwrap();
    let workspace = directories.path().join("workspace");
    let alias = directories.path().join("alias");
    let other = directories.path().join("other");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::create_dir(&other).unwrap();
    std::os::unix::fs::symlink(&workspace, &alias).unwrap();
    let registration = agent::registration(config("history"));
    let catalog = registration.catalog.as_ref().unwrap();
    let saved = catalog.saved_sessions(&alias, &alias).unwrap();
    let saved = &saved[0];
    let request = |workspace: &std::path::Path| {
        AgentLaunchRequest::new(saved.summary.id.clone(), workspace).resuming(saved.native.clone())
    };
    assert!(
        catalog
            .execution_source(&request(&alias))
            .unwrap()
            .is_some()
    );
    assert!(catalog.execution_source(&request(&other)).is_err());
    let mut host = registration.factory.host();
    assert!(host.start(request(&other)).is_err());
    assert_eq!(
        host.start(request(&alias)).unwrap().native.locator,
        saved.native
    );
}

#[test]
fn registered_load_crosses_old_notification_byte_and_history_entry_limits_without_loss() {
    let directory = tempfile::tempdir().unwrap();
    let registration = agent::registration(config("history-large"));
    let catalog = registration.catalog.as_ref().unwrap();
    let saved = catalog
        .saved_sessions(directory.path(), directory.path())
        .unwrap();
    let saved = saved
        .iter()
        .find(|saved| saved.summary.name.as_deref() == Some("Historical fixture"))
        .unwrap();
    let mut host = registration.factory.host();
    let local = SessionId::new("large-native-load");
    let (tx, rx) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let started = host
        .start(
            AgentLaunchRequest::new(local.clone(), &saved.summary.workspace_root)
                .resuming(saved.native.clone()),
        )
        .unwrap();
    assert_eq!(started.native.locator, saved.native);
    let head = host
        .send(
            &local,
            SessionIntent::ReadHistory {
                anchor: HistoryAnchor::Head,
            },
        )
        .unwrap();
    let events = pump(host.as_mut(), &rx, |events| {
        events.iter().any(|envelope| {
            matches!(&envelope.kind,
        AgentEvent::Response(response) if response.id.as_deref() == Some(head.as_str()))
        })
    });
    assert!(!events.iter().any(|envelope| matches!(
        &envelope.kind,
        AgentEvent::Exited { .. } | AgentEvent::Diagnostic(_)
    )));
    let response = response_for(&events, &head);
    let ResponsePayload::History(batch) = &response.payload else {
        panic!("history response required");
    };
    let batch = batch.as_ref().unwrap();
    assert_eq!(batch.entries.len(), 4402);
    let mut text_bytes = 0;
    for index in 0..2200 {
        for (offset, role, prefix) in [
            (
                0,
                octarium_domain::session::message::MessageRole::User,
                "history user",
            ),
            (
                1,
                octarium_domain::session::message::MessageRole::Assistant,
                "history answer",
            ),
        ] {
            let SessionEntryKind::Message(message) = &batch.entries[index * 2 + offset].kind else {
                panic!("message required");
            };
            assert_eq!(message.role, role);
            let expected = format!(
                "{prefix} {index}:{}{}",
                "x".repeat(2048),
                if index == 0 && offset == 1 {
                    " after load"
                } else {
                    ""
                }
            );
            assert_eq!(message.blocks, vec![ContentBlock::Text(expected.clone())]);
            text_bytes += expected.len();
        }
        if index > 0 {
            assert_eq!(
                batch.entries[index * 2].meta.parent_id,
                batch.entries[index * 2 - 1].meta.id
            );
        }
    }
    assert!(text_bytes > 8 * 1024 * 1024);
    let anchor = batch.entries[4095].meta.id.clone().unwrap();
    let tail = host
        .send(
            &local,
            SessionIntent::ReadHistory {
                anchor: HistoryAnchor::After(anchor),
            },
        )
        .unwrap();
    let events = pump(host.as_mut(), &rx, |events| {
        events.iter().any(|envelope| {
            matches!(&envelope.kind,
        AgentEvent::Response(response) if response.id.as_deref() == Some(tail.as_str()))
        })
    });
    let ResponsePayload::History(tail) = &response_for(&events, &tail).payload else {
        panic!("tail response required");
    };
    assert_eq!(tail.as_ref().unwrap().entries, batch.entries[4096..]);
    assert!(host.stop(&local, Duration::from_secs(3)).is_terminal());
}
