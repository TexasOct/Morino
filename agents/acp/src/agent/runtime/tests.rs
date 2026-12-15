use octarium_domain::session::{
    history::{EntryMeta, SessionEntry, SessionEntryKind},
    message::{ContentBlock, MessageRole, NormalizedMessage},
};

mod queue;
mod usage;

#[test]
fn abort_uses_reserved_completion_even_when_the_runtime_output_queue_is_full() {
    use octarium_agent_protocol::*;
    let directory = tempfile::tempdir().unwrap();
    let config = crate::protocol::AcpAgentConfig::new("python3").args([
        format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR")),
        "cancel".into(),
    ]);
    let mut host = super::SessionHost::new(crate::agent::TEST_PRODUCT, config);
    let session = octarium_domain::SessionId::new("saturated-runtime");
    host.start(AgentLaunchRequest::new(session.clone(), directory.path()))
        .unwrap();
    host.send(
        &session,
        SessionIntent::Prompt {
            text: "wait for cancellation".into(),
            images: vec![],
            delivery: PromptDelivery::Now,
        },
    )
    .unwrap();
    let run = host.run.as_mut().unwrap();
    while run.queue.len() < super::CAPACITY {
        run.emit(AgentEvent::ForeignSession);
    }
    assert!(matches!(
        host.send(&session, SessionIntent::ReadSelection),
        Err(AgentCommandError::Backpressure { .. })
    ));
    let abort = host.send(&session, SessionIntent::Abort).unwrap();
    let events = host.poll();
    assert_eq!(events.iter().filter(|event| matches!(&event.kind, AgentEvent::Response(response) if response.id.as_deref() == Some(abort.0.as_str()))).count(), 1);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let already_settled = events.iter().any(|event| {
        matches!(
            &event.kind,
            AgentEvent::Session(octarium_domain::session::event::SessionEvent::AgentSettled)
        )
    });
    if !already_settled {
        loop {
            if host.poll().iter().any(|event| {
                matches!(
                    &event.kind,
                    AgentEvent::Session(
                        octarium_domain::session::event::SessionEvent::AgentSettled
                    )
                )
            }) {
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    host.stop(&session, std::time::Duration::from_secs(3));
}

#[test]
fn stopped_leaf_reclaims_heavy_state_only_after_terminal_drain_custody_and_holds() {
    use std::time::{Duration, Instant};

    use octarium_agent_protocol::*;
    let directory = tempfile::tempdir().unwrap();
    let config = crate::protocol::AcpAgentConfig::new("python3").args([
        format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR")),
        "complete".into(),
    ]);
    let mut host = super::SessionHost::new(crate::agent::TEST_PRODUCT, config);
    let session = octarium_domain::SessionId::new("retired-leaf");
    host.start(AgentLaunchRequest::new(session.clone(), directory.path()))
        .unwrap();
    let hold = host.hold_dispatch(&session, 1).unwrap();
    assert!(host.reserve(&session, 1));
    let receipt = host.send(&session, SessionIntent::ReadSelection).unwrap();
    assert!(host.stop(&session, Duration::from_secs(3)).is_terminal());
    assert!(host.run.is_some(), "stop is not semantic output drain");
    let mut events = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !host.drained(&session, 1) {
        events.extend(host.poll());
        assert!(Instant::now() < deadline);
    }
    assert!(events.iter().any(|event| matches!(&event.kind,
        AgentEvent::Response(response) if response.id.as_deref() == Some(&receipt.0))));
    assert!(
        host.run.is_some(),
        "response custody retains the joined leaf"
    );
    host.release(&octarium_domain::SessionId::new("foreign"), 1);
    host.release(&session, 2);
    assert!(
        host.run.is_some(),
        "foreign releases cannot retire the leaf"
    );
    host.release(&session, 1);
    assert!(
        host.run.is_some(),
        "the outstanding dispatch hold still owns state"
    );
    drop(hold);
    assert!(host.poll().is_empty());
    assert!(host.run.is_none(), "drained heavy buffers are reclaimed");
    assert!(host.retired.is_some());
    assert!(matches!(host.status(&session), AgentStatus::NotRunning));
    assert!(
        matches!(host.stop(&session, Duration::ZERO), AgentStopOutcome::Forced {
        session_id, generation: 1, ..
    } if session_id == session)
    );
    assert!(!host.reserve(&session, 1));
    assert!(
        !host.drained(&session, 1),
        "a tombstone invents no custody proof"
    );
    assert!(matches!(
        host.start(AgentLaunchRequest::new(session, directory.path())),
        Err(AgentStartError::InvalidResume { .. })
    ));
}

#[test]
fn retained_history_spills_large_normalized_content_without_a_session_lifetime_limit() {
    let store = crate::storage::Store::default();
    for index in 0..5 {
        let id = format!("large-{index}");
        let mut message = NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::Text("x".repeat(2 * 1024 * 1024))],
            serde_json::Value::Null,
        );
        message.source_entry_id = Some(id.clone());
        let entry = SessionEntry {
            meta: EntryMeta::new(Some(id.clone()), None, None, serde_json::Value::Null),
            kind: SessionEntryKind::Message(message),
        };
        store.put_entry(&entry).unwrap();
        assert_eq!(store.entry(&id).unwrap().as_ref(), Some(&entry));
    }
    let full = store.entries(None).unwrap().unwrap();
    assert_eq!(full.len(), 5);
    assert_eq!(store.entries(Some("large-2")).unwrap().unwrap(), full[3..]);
    assert!(store.entries(Some("missing")).unwrap().is_none());
}

#[test]
fn stream_prompt_error_preserves_disconnected_and_backpressure_classification() {
    use octarium_agent_protocol::AgentCommandError;

    let session = octarium_domain::SessionId::new("acp-stream-error");
    assert!(matches!(
        super::stream_prompt_error(
            crate::StreamError::Connection(crate::ConnectionError::Closed),
            &session
        ),
        AgentCommandError::Disconnected { session_id } if session_id == session
    ));
    assert!(matches!(
        super::stream_prompt_error(
            crate::StreamError::Connection(crate::ConnectionError::Backpressure),
            &session
        ),
        AgentCommandError::Backpressure { session_id, .. } if session_id == session
    ));
    assert!(matches!(
        super::stream_prompt_error(
            crate::StreamError::Connection(crate::ConnectionError::PromptTooLarge),
            &session
        ),
        AgentCommandError::Rejected {
            code: Some(code),
            message,
        } if code == "acp_refused" && message.contains("PromptTooLarge")
    ));
    assert!(matches!(
        super::stream_prompt_error(crate::StreamError::Busy, &session),
        AgentCommandError::Rejected {
            code: Some(code),
            message,
        } if code == "acp_prompt_refused" && !message.is_empty()
    ));
    assert!(matches!(
        super::stream_prompt_error(crate::StreamError::Capacity, &session),
        AgentCommandError::Rejected {
            code: Some(code),
            message,
        } if code == "acp_prompt_refused" && !message.is_empty()
    ));
    assert!(matches!(
        super::stream_prompt_error(crate::StreamError::InvalidContent, &session),
        AgentCommandError::Rejected {
            code: Some(code),
            message,
        } if code == "acp_prompt_refused" && !message.is_empty()
    ));
}

#[test]
fn abort_tracks_cancel_dispatched_until_prompt_finished_or_disconnect() {
    use super::{SessionHost, TurnCancelState};
    use crate::agent::{Catalog, KEY, Product};
    use octarium_agent_protocol::{
        AgentEvent, AgentLaunchRequest, AgentRuntimeHost, PromptDelivery, SessionIntent,
    };

    let dir = tempfile::tempdir().unwrap();
    let script = format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR"));
    let cfg = |mode: &str| {
        crate::protocol::AcpAgentConfig::new("python3").args([script.clone(), mode.to_owned()])
    };
    let catalog = Catalog::new(
        Product::new(KEY, ".codex", None, &["PATH", "HOME"]),
        cfg("cancel-streaming"),
    );

    // 1. Streaming cancel tracks CancelDispatched -> TurnCancelled and resets on next prompt.
    let mut host = SessionHost::with_catalog(cfg("cancel-streaming"), catalog);
    let (tx, rx) = std::sync::mpsc::channel();
    host.set_event_ready_wake(Some(std::sync::Arc::new(move || {
        let _ = tx.send(());
    })));
    let local = octarium_domain::SessionId::new("acp-cancel-state");
    host.start(AgentLaunchRequest::new(local.clone(), dir.path()))
        .unwrap();
    let _p1 = host
        .send(
            &local,
            SessionIntent::Prompt {
                text: "turn 1".into(),
                images: Vec::new(),
                delivery: PromptDelivery::Now,
            },
        )
        .unwrap();
    let _a1 = host.send(&local, SessionIntent::Abort).unwrap();
    assert!(matches!(
        host.turn_cancel_state(&local),
        Some(TurnCancelState::CancelDispatched { receipt: 1 })
    ));
    let mut seen_settled = false;
    for _ in 0..40 {
        let batch = host.poll();
        if batch.iter().any(|e| {
            matches!(
                e.kind,
                AgentEvent::Session(octarium_domain::session::event::SessionEvent::AgentSettled)
            )
        }) {
            seen_settled = true;
            break;
        }
        let _ = rx.recv_timeout(std::time::Duration::from_millis(50));
    }
    assert!(seen_settled);
    assert_eq!(
        host.turn_cancel_state(&local),
        Some(TurnCancelState::TurnCancelled { receipt: 1 })
    );
    let _p2 = host
        .send(
            &local,
            SessionIntent::Prompt {
                text: "turn 2".into(),
                images: Vec::new(),
                delivery: PromptDelivery::Now,
            },
        )
        .unwrap();
    assert_eq!(
        host.turn_cancel_state(&local),
        None,
        "stale cancel state must clear when a new prompt starts"
    );
    assert!(
        host.stop(&local, std::time::Duration::from_secs(2))
            .is_terminal()
    );

    // 2. Disconnect mid-cancel transitions to CancellationUnknown and emits advisory.
    let catalog_disc = Catalog::new(
        Product::new(KEY, ".codex", None, &["PATH", "HOME"]),
        cfg("cancel-disconnect"),
    );
    let mut disc_host = SessionHost::with_catalog(cfg("cancel-disconnect"), catalog_disc);
    let (tx2, rx2) = std::sync::mpsc::channel();
    disc_host.set_event_ready_wake(Some(std::sync::Arc::new(move || {
        let _ = tx2.send(());
    })));
    let local2 = octarium_domain::SessionId::new("acp-cancel-disconnect");
    disc_host
        .start(AgentLaunchRequest::new(local2.clone(), dir.path()))
        .unwrap();
    disc_host
        .send(
            &local2,
            SessionIntent::Prompt {
                text: "turn disconnect".into(),
                images: Vec::new(),
                delivery: PromptDelivery::Now,
            },
        )
        .unwrap();
    disc_host.send(&local2, SessionIntent::Abort).unwrap();
    let mut all = Vec::new();
    for _ in 0..40 {
        all.extend(disc_host.poll());
        if all
            .iter()
            .any(|e| matches!(e.kind, AgentEvent::Exited { .. }))
        {
            break;
        }
        let _ = rx2.recv_timeout(std::time::Duration::from_millis(50));
    }
    assert!(all.iter().any(|e| matches!(
        &e.kind,
        AgentEvent::Diagnostic(octarium_agent_protocol::AgentDiagnostic::Advisory { code, .. })
            if code == "acp_cancellation_unknown"
    )));
}
