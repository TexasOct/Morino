#![cfg(unix)]
use std::{
    fs::Permissions,
    os::unix::fs::PermissionsExt as _,
    path::Path,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use tokio::runtime::Builder;
#[path = "app_server/history_pages.rs"]
mod history_pages;
#[path = "app_server/hooks.rs"]
mod hooks;
#[path = "app_server/hydration.rs"]
mod hydration;
#[path = "app_server/installed.rs"]
mod installed;
#[path = "app_server/installed_tools.rs"]
mod installed_tools;
#[path = "app_server/policy.rs"]
mod policy;
#[path = "support/registration.rs"]
mod registration;
#[path = "app_server/resume_home.rs"]
mod resume_home;
#[path = "app_server/settings.rs"]
mod settings;
#[path = "app_server/terminal.rs"]
mod terminal;

use morino_agent_protocol::{
    AgentCatalog, AgentCommandError, AgentDiagnostic, AgentEnvelope, AgentEvent,
    AgentLaunchRequest, AgentRuntimeHost, AgentStartError, AgentStatus, AgentStopOutcome,
    Capability, ExtensionReply, HistoryAnchor, HistoryOpenLimits, HistoryPageError,
    HistoryPageLimits, ModelIdentity, NativeSessionIdentity, NativeSessionRef, PromptDelivery,
    RecordedSelection, ResponsePayload, SessionIntent, SessionSelection, ThinkingLevel,
};
use morino_codex::{CodexConfig, CodexHost};
use morino_domain::{
    SessionId,
    session::{event::SessionEvent, history::SessionEntryKind},
};

fn host(mode: &str) -> (tempfile::TempDir, CodexHost, SessionId, mpsc::Receiver<()>) {
    let root = tempfile::tempdir().unwrap();
    let launcher = root.path().join("codex fixture");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/app-server.mjs");
    std::fs::write(
        &launcher,
        format!("#!/bin/sh\nexec node '{}' '{}'\n", script.display(), mode),
    )
    .unwrap();
    std::fs::set_permissions(&launcher, Permissions::from_mode(0o700)).unwrap();
    // Keep the bounded-startup test on its own short deadline.
    let timeout = if matches!(mode, "silent" | "unsafe-read-only") {
        2
    } else {
        8
    };
    let mut config = CodexConfig::new(launcher).with_startup_timeout(Duration::from_secs(timeout));
    if mode.contains("read-only") {
        config = config.with_read_only();
    }
    let mut host = CodexHost::new(config);
    let (tx, rx) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    (root, host, SessionId::new("local-session"), rx)
}
fn wait(
    host: &mut CodexHost,
    wake: &mpsc::Receiver<()>,
    done: impl Fn(&[AgentEnvelope]) -> bool,
) -> Vec<AgentEnvelope> {
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut events = vec![];
    loop {
        events.extend(host.poll());
        if done(&events) {
            return events;
        }
        assert!(Instant::now() < deadline, "event deadline: {events:?}");
        let _ = wake.recv_timeout(deadline.saturating_duration_since(Instant::now()));
    }
}
fn prompt() -> SessionIntent {
    SessionIntent::Prompt {
        text: "hello Codex".into(),
        images: vec![],
        delivery: PromptDelivery::Now,
    }
}
fn settled(events: &[AgentEnvelope]) -> bool {
    events
        .iter()
        .any(|e| matches!(e.kind, AgentEvent::Session(SessionEvent::AgentSettled)))
}

#[test]
fn public_host_correlates_receipts_streams_history_and_wakes_without_poll_timer() {
    let (root, mut host, session, wake) = host("normal");
    let started = host
        .start(AgentLaunchRequest::new(session.clone(), root.path()))
        .unwrap();
    let generation = started.generation;
    assert_eq!(generation, 1);
    assert_eq!(started.native.session_id.0, "native-thread");
    assert_ne!(started.native.session_id, session);
    assert!(matches!(
        started.native.locator,
        NativeSessionRef::Opaque { .. }
    ));
    assert_eq!(
        host.start(AgentLaunchRequest::new(session.clone(), root.path()))
            .unwrap(),
        started
    );
    let receipt = host.send(&session, prompt()).unwrap();
    let events = wait(&mut host, &wake, settled);
    let accepted = events.iter().position(|event| matches!(&event.kind, AgentEvent::Response(r) if r.id.as_deref() == Some(receipt.as_str()) && r.success)).unwrap();
    let stream_start = events
        .iter()
        .position(|event| matches!(event.kind, AgentEvent::Session(SessionEvent::AgentStart)))
        .unwrap();
    assert!(accepted < stream_start);
    assert!(
        events
            .iter()
            .all(|e| e.session_id == session && e.generation == generation)
    );
    assert!(events.iter().any(|event| matches!(&event.kind, AgentEvent::Response(response) if response.id.as_deref()==Some(receipt.as_str()) && response.success)));
    assert!(events.iter().any(|event| matches!(
        event.kind,
        AgentEvent::Session(SessionEvent::MessageUpdate { .. })
    )));
    let history = host
        .send(
            &session,
            SessionIntent::ReadHistory {
                anchor: HistoryAnchor::Head,
            },
        )
        .unwrap();
    let events = wait(&mut host, &wake, |events| {
        events.iter().any(|e| matches!(&e.kind, AgentEvent::Response(r) if r.id.as_deref()==Some(history.as_str())))
    });
    let batch = events
        .iter()
        .find_map(|e| match &e.kind {
            AgentEvent::Response(r) => match &r.payload {
                ResponsePayload::History(Some(batch)) => Some(batch),
                _ => None,
            },
            _ => None,
        })
        .unwrap();
    assert_eq!(batch.entries.len(), 2);
    assert!(
        matches!(&batch.entries[1].kind, SessionEntryKind::Message(m) if m.plain_text()=="Codex fixture reply")
    );
    // A second turn on the same physical thread retains both native turns,
    // even when their item IDs are identical within their separate scopes.
    host.send(&session, prompt()).unwrap();
    wait(&mut host, &wake, settled);
    let selection = host.send(&session, SessionIntent::ReadSelection).unwrap();
    let events = wait(&mut host, &wake, |events| {
        events.iter().any(|event| matches!(&event.kind, AgentEvent::Response(response) if response.id.as_deref()==Some(selection.as_str())))
    });
    assert!(events.iter().any(|event| matches!(&event.kind, AgentEvent::Response(response)
        if matches!(&response.payload, ResponsePayload::Selection(Ok(selection)) if selection.is_streaming==Some(false)))));
    assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());
    assert_eq!(host.status(&session), AgentStatus::NotRunning);
    assert!(
        matches!(
            host.start(AgentLaunchRequest::new(session.clone(), root.path())),
            Err(AgentStartError::InvalidResume { .. })
        ),
        "never silently replace lost ephemeral context with a fresh thread"
    );
    let native = started.native.locator.clone();
    assert!(
        !root.path().join(".morino").exists(),
        "no descriptor or transcript sidecar"
    );
    assert_eq!(
        host.start(AgentLaunchRequest::new(session.clone(), root.path()).resuming(native.clone()))
            .unwrap()
            .generation,
        2
    );
    host.send(&session, prompt()).unwrap();
    wait(&mut host, &wake, settled);
    let history = host
        .send(
            &session,
            SessionIntent::ReadHistory {
                anchor: HistoryAnchor::Head,
            },
        )
        .unwrap();
    let restored = wait(&mut host, &wake, |events| {
        events.iter().any(|event|matches!(&event.kind,AgentEvent::Response(response) if response.id.as_deref()==Some(history.as_str())))
    });
    assert!(restored.iter().any(|event|matches!(&event.kind,AgentEvent::Response(response) if matches!(&response.payload,ResponsePayload::History(Some(batch)) if batch.entries.len()==6))), "resume hydrates and extends the same native thread");
    host.stop(&session, Duration::from_secs(1));
    let registration =
        registration::registration(CodexConfig::new(root.path().join("codex fixture")));
    let saved = registration
        .catalog
        .as_ref()
        .unwrap()
        .open_saved(root.path(), &started.native.session_id, &native)
        .unwrap();
    assert_eq!(saved.history.batch.entries.len(), 6);
    let fresh = SessionId::new("new-local-session");
    assert_eq!(
        host.start(AgentLaunchRequest::new(fresh.clone(), root.path()))
            .unwrap()
            .generation,
        1
    );
    host.stop(&fresh, Duration::from_secs(1));
}

#[test]
fn interrupt_uses_exact_turn_and_does_not_claim_queue_or_approval_support() {
    let (root, mut host, session, wake) = host("active");
    host.start(AgentLaunchRequest::new(session.clone(), root.path()))
        .unwrap();
    host.send(&session, prompt()).unwrap();
    wait(&mut host, &wake, |e| {
        e.iter().any(|e| {
            matches!(
                e.kind,
                AgentEvent::Session(SessionEvent::MessageUpdate { .. })
            )
        })
    });
    let abort = host.send(&session, SessionIntent::Abort).unwrap();
    let events = wait(&mut host, &wake, |events| {
        settled(events) && events.iter().any(|e| matches!(&e.kind, AgentEvent::Response(r) if r.id.as_deref()==Some(abort.as_str())))
    });
    assert!(settled(&events));
    assert!(events.iter().any(|event| matches!(&event.kind,
        AgentEvent::Session(SessionEvent::MessageEnd { message }) if message.was_aborted() && message.plain_text()=="Codex fixture reply")), "interruption preserves actual streamed evidence");
    assert!(matches!(
        host.send(&session, SessionIntent::ClearQueue),
        Err(AgentCommandError::Unsupported {
            capability: Capability::QueueControl
        })
    ));
    assert!(host.queue_custody().is_none());
    assert!(host.subagents().is_some());
    host.stop(&session, Duration::from_secs(1));
}

#[test]
fn failed_protocol_preserves_every_accepted_receipt_before_exit() {
    let (root, mut host, session, wake) = host("malformed");
    host.start(AgentLaunchRequest::new(session.clone(), root.path()))
        .unwrap();
    let prompt = host.send(&session, prompt()).unwrap();
    let reads: Vec<_> = (0..20)
        .filter_map(|_| host.send(&session, SessionIntent::ReadSelection).ok())
        .collect();
    let events = wait(&mut host, &wake, |events| {
        events
            .iter()
            .any(|e| matches!(e.kind, AgentEvent::Exited { .. }))
    });
    for receipt in std::iter::once(prompt).chain(reads) {
        assert_eq!(events.iter().filter(|e| matches!(&e.kind, AgentEvent::Response(r) if r.id.as_deref()==Some(receipt.as_str()))).count(), 1, "one terminal outcome per accepted receipt");
    }
    assert!(!host.status(&session).is_running());
}

#[test]
fn unsafe_effective_policy_and_silent_start_are_refused_with_bounded_cleanup() {
    for mode in ["unsafe-read-only", "silent"] {
        let (root, mut host, session, _) = host(mode);
        let start = Instant::now();
        assert!(
            host.start(AgentLaunchRequest::new(session.clone(), root.path()))
                .is_err()
        );
        assert!(start.elapsed() < Duration::from_secs(3));
        assert_eq!(host.status(&session), AgentStatus::NotRunning);
    }
}

#[test]
fn unresolved_turn_abort_is_refused_and_oversized_input_is_never_admitted() {
    let (root, mut host, session, wake) = host("pending");
    host.start(AgentLaunchRequest::new(session.clone(), root.path()))
        .unwrap();
    assert!(matches!(
        host.send(
            &session,
            SessionIntent::Prompt {
                text: "x".repeat(64 * 1024 + 1),
                images: vec![],
                delivery: PromptDelivery::Now,
            }
        ),
        Err(AgentCommandError::Rejected { .. })
    ));
    let accepted = host.send(&session, prompt()).unwrap();
    let abort = host.send(&session, SessionIntent::Abort).unwrap();
    let events = wait(&mut host, &wake, |events| {
        events.iter().any(|event| {
            matches!(&event.kind,
        AgentEvent::Response(response) if response.id.as_deref()==Some(abort.as_str()))
        })
    });
    assert!(
        events
            .iter()
            .any(|event| matches!(&event.kind, AgentEvent::Response(response)
        if response.id.as_deref()==Some(abort.as_str()) && !response.success)),
        "unresolved native turn cannot claim cancellation"
    );
    assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());
    let events = host.poll();
    let response = events
        .iter()
        .find_map(|event| match &event.kind {
            AgentEvent::Response(response) if response.id.as_deref() == Some(accepted.as_str()) => {
                Some(response)
            }
            _ => None,
        })
        .expect("stop settles pending prompt uncertainty");
    assert!(!response.success);
    assert_eq!(response.payload, ResponsePayload::UnknownOutcome);
}

#[test]
fn completed_tail_is_drained_before_observed_exit() {
    let (root, mut host, session, wake) = host("exit");
    host.start(AgentLaunchRequest::new(session.clone(), root.path()))
        .unwrap();
    let receipt = host.send(&session, prompt()).unwrap();
    let events = wait(&mut host, &wake, |events| {
        events
            .iter()
            .any(|e| matches!(e.kind, AgentEvent::Exited { .. }))
    });
    assert!(settled(&events));
    assert!(events.iter().any(|e| matches!(&e.kind, AgentEvent::Response(r) if r.id.as_deref()==Some(receipt.as_str()) && r.success)));
    assert!(!events.iter().any(|e| matches!(&e.kind, AgentEvent::Diagnostic(AgentDiagnostic::Advisory { code, .. }) if code=="codex_transport")), "normal exit is not transport failure: {events:?}");
    assert!(matches!(
        events.last().map(|e| &e.kind),
        Some(AgentEvent::Exited { .. })
    ));
}

#[test]
fn stop_forces_only_the_owned_process_when_stdin_close_does_not_exit() {
    let (root, mut host, session, _) = host("ignore-eof");
    host.start(AgentLaunchRequest::new(session.clone(), root.path()))
        .unwrap();
    let start = Instant::now();
    let outcome = host.stop(&session, Duration::from_secs(1));
    assert!(
        matches!(outcome, AgentStopOutcome::Forced { .. }),
        "{outcome:?}"
    );
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
fn injected_runtime_drives_codex_worker_task_and_stops_cleanly() {
    let runtime = Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("codex-test-injected")
        .enable_all()
        .build()
        .unwrap();
    let (root, host_without_rt, session, wake) = host("normal");
    let mut host = host_without_rt.with_runtime(runtime.handle().clone());
    host.start(AgentLaunchRequest::new(session.clone(), root.path()))
        .unwrap();
    let receipt = host.send(&session, prompt()).unwrap();
    let events = wait(&mut host, &wake, settled);
    assert!(
        events.iter().any(
            |e| matches!(&e.kind, AgentEvent::Response(r) if r.id.as_deref() == Some(receipt.as_str()) && r.success),
        )
    );
    let outcome = host.stop(&session, Duration::from_secs(1));
    assert!(
        matches!(outcome, AgentStopOutcome::Stopped { .. }),
        "{outcome:?}"
    );
}

#[test]
fn rejected_first_send_does_not_start_a_stream_or_leak_into_retry() {
    let (root, mut host, session, wake) = host("reject-first");
    host.start(AgentLaunchRequest::new(session.clone(), root.path()))
        .unwrap();
    let receipt = host.send(&session, prompt()).unwrap();
    let events = wait(&mut host, &wake, |events| {
        events.iter().any(|event| matches!(&event.kind,
        AgentEvent::Response(response) if response.id.as_deref()==Some(receipt.as_str()) && !response.success))
    });
    assert!(!events.iter().any(|event| matches!(
        event.kind,
        AgentEvent::Session(SessionEvent::AgentStart | SessionEvent::EntryAppended { .. })
    )));
    host.send(&session, prompt()).unwrap();
    let events = wait(&mut host, &wake, settled);
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e.kind, AgentEvent::Session(SessionEvent::AgentStart)))
            .count(),
        1
    );
    assert!(!format!("{events:?}").contains("not accepted"));
    assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());
}

#[test]
fn out_of_order_tool_progress_is_buffered_without_transport_failure() {
    let transport_advisory = |events: &[AgentEnvelope]| {
        events.iter().any(|event| {
            matches!(
                &event.kind,
                AgentEvent::Diagnostic(AgentDiagnostic::Advisory { code, .. })
                    if code == "codex_transport"
            )
        })
    };
    let (root, mut host, session, wake) = host("out-of-order-tools");
    host.start(AgentLaunchRequest::new(session.clone(), root.path()))
        .unwrap();
    let first = host.send(&session, prompt()).unwrap();
    let first_events = wait(&mut host, &wake, settled);
    assert!(
        first_events.iter().any(|event| matches!(
            &event.kind,
            AgentEvent::Response(response)
                if response.id.as_deref() == Some(first.as_str()) && response.success
        )),
        "first prompt must be accepted: {first_events:?}"
    );
    assert!(!transport_advisory(&first_events), "{first_events:?}");
    assert!(first_events.iter().any(|event| matches!(
        &event.kind,
        AgentEvent::Session(SessionEvent::MessageEnd { message })
            if message.plain_text() == "Codex ordered fixture reply"
    )));

    let command_updates: Vec<_> = first_events
        .iter()
        .filter_map(|event| match &event.kind {
            AgentEvent::Session(SessionEvent::ToolUpdate {
                tool_call_id,
                partial_result,
                ..
            }) if tool_call_id.contains("early-shell") => partial_result["content"][0]["text"]
                .as_str()
                .map(str::to_owned),
            _ => None,
        })
        .collect();
    assert_eq!(
        command_updates,
        [
            "early command\n",
            "early command\nearly command 2\n",
            "early command\nearly command 2\nlive command\n"
        ]
    );
    let patch_end = first_events
        .iter()
        .find_map(|event| match &event.kind {
            AgentEvent::Session(SessionEvent::ToolEnd {
                tool_call_id,
                result,
                ..
            }) if tool_call_id.contains("early-patch") => Some(result),
            _ => None,
        })
        .expect("file tool completion");
    assert_eq!(patch_end["content"][0]["text"], "early patch\n");
    assert_eq!(patch_end["content"][1]["text"], "+terminal patch");

    // Drain the late post-settlement progress through a correlated round-trip
    // before starting a second turn.
    let read = host.send(&session, SessionIntent::ReadModels).unwrap();
    let drained = wait(&mut host, &wake, |events| {
        events.iter().any(|event| {
            matches!(
                &event.kind,
                AgentEvent::Response(response) if response.id.as_deref() == Some(read.as_str())
            )
        })
    });
    assert!(!transport_advisory(&drained), "{drained:?}");
    assert!(!format!("{drained:?}").contains("late after completed turn"));

    let second = host.send(&session, prompt()).unwrap();
    let second_events = wait(&mut host, &wake, settled);
    assert!(
        second_events.iter().any(|event| matches!(
            &event.kind,
            AgentEvent::Response(response)
                if response.id.as_deref() == Some(second.as_str()) && response.success
        )),
        "second prompt must be accepted: {second_events:?}"
    );
    assert!(!transport_advisory(&second_events), "{second_events:?}");
    assert!(second_events.iter().any(|event| matches!(
        &event.kind,
        AgentEvent::Session(SessionEvent::MessageEnd { message })
            if message.plain_text() == "Codex ordered fixture reply"
    )));
    let second_command_updates = second_events
        .iter()
        .filter(|event| {
            matches!(
                &event.kind,
                AgentEvent::Session(SessionEvent::ToolUpdate { tool_call_id, .. })
                    if tool_call_id.contains("turn-2") && tool_call_id.contains("early-shell")
            )
        })
        .count();
    assert_eq!(second_command_updates, 3);
    assert!(
        !format!("{first_events:?}{drained:?}{second_events:?}").contains("late prior turn output")
    );
    assert!(host.status(&session).is_running());
    assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());
}

#[test]
fn stderr_flood_keeps_failed_tool_and_next_turn_live() {
    let (root, mut host, session, wake) = host("stderr-flood");
    host.start(AgentLaunchRequest::new(session.clone(), root.path()))
        .unwrap();
    for turn in 1..=2 {
        let receipt = host.send(&session, prompt()).unwrap();
        let events = wait(&mut host, &wake, settled);
        assert!(
            !events
                .iter()
                .any(|e| matches!(&e.kind, AgentEvent::Stderr(_) | AgentEvent::Exited { .. }))
        );
        assert!(events.iter().any(|e| matches!(&e.kind, AgentEvent::Response(r) if r.id.as_deref() == Some(receipt.as_str()) && r.success)));
        if turn == 1 {
            assert!(events.iter().any(|e| matches!(&e.kind,
                AgentEvent::Session(SessionEvent::ToolEnd { state: morino_domain::ActivityState::Failed, result, .. })
                if result["exitCode"] == 1 && result["content"][0]["text"] == "command failed")));
        }
    }
    assert!(host.stop(&session, Duration::from_secs(1)).is_terminal());
}

#[test]
fn stderr_on_startup_exit_reaches_launch_error() {
    let (root, mut host, session, _) = host("stderr-startup-exit");
    let error = host
        .start(AgentLaunchRequest::new(session, root.path()))
        .unwrap_err();
    assert!(
        matches!(&error, AgentStartError::Transport { detail, .. }
        if detail.contains("fixture initialization failure")),
        "{error:?}"
    );
}

#[test]
fn stderr_on_abnormal_exit_is_bounded_and_precedes_exit() {
    let (root, mut host, session, wake) = host("stderr-exit");
    host.start(AgentLaunchRequest::new(session.clone(), root.path()))
        .unwrap();
    host.send(&session, prompt()).unwrap();
    let events = wait(&mut host, &wake, |events| {
        events
            .iter()
            .any(|e| matches!(e.kind, AgentEvent::Exited { .. }))
    });
    assert!(matches!(
        events.last().map(|e| &e.kind),
        Some(AgentEvent::Exited { code: Some(23) })
    ));
    let details: Vec<_> = events
        .iter()
        .filter_map(|e| match &e.kind {
            AgentEvent::Diagnostic(AgentDiagnostic::Advisory { code, detail })
                if code == "codex_transport" =>
            {
                Some(detail)
            }
            _ => None,
        })
        .collect();
    assert_eq!(details.len(), 1);
    assert_eq!(
        details[0],
        &format!(
            "Codex exited with status 23\nCodex stderr: {}final marker",
            "界".repeat(500)
        )
    );
}

#[test]
fn formal_protocol_oracle_verifies_codex_rich_session() {
    use morino_agent_protocol::{AgentCapabilities, verify::ProtocolTraceOracle};

    let (root, mut host, session, wake) = host("rich");
    let started = host
        .start(AgentLaunchRequest::new(session.clone(), root.path()))
        .expect("codex rich session started");
    let caps = AgentCapabilities::none()
        .with(Capability::StreamingDeltas)
        .with(Capability::UsageReporting)
        .with(Capability::SavedHistory)
        .with(Capability::ToolEvents)
        .with(Capability::ModelSwitch)
        .with(Capability::ThinkingLevels)
        .with(Capability::SessionRename)
        .with(Capability::OfflineModelCatalog)
        .with(Capability::Approvals)
        .with(Capability::SessionOptions)
        .with(Capability::ExtensionUi)
        .with(Capability::QueueSteering);
    let mut oracle = ProtocolTraceOracle::new(caps);
    oracle
        .record_start(&session, &started)
        .expect("valid start");
    host.send(&session, prompt()).expect("prompt admitted");
    let mid_events = wait(&mut host, &wake, |events| {
        events
            .iter()
            .any(|e| matches!(e.kind, AgentEvent::Session(SessionEvent::UsageUpdated(_))))
    });
    for envelope in &mid_events {
        oracle
            .record_envelope(envelope)
            .expect("codex mid-turn envelope satisfies protocol oracle");
    }
    std::fs::write(root.path().join("continue-turn-1"), "go").unwrap();
    let events = wait(&mut host, &wake, |events| {
        events
            .iter()
            .any(|e| matches!(e.kind, AgentEvent::Session(SessionEvent::AgentSettled)))
    });
    for envelope in &events {
        oracle
            .record_envelope(envelope)
            .expect("codex envelope satisfies protocol oracle");
    }
    assert!(host.stop(&session, Duration::from_secs(2)).is_terminal());
    for envelope in host.poll() {
        oracle
            .record_envelope(&envelope)
            .expect("codex shutdown envelope satisfies protocol oracle");
    }
}

#[test]
fn subagents_observation_refresh_inspect_and_disconnect_verified_by_formal_oracle() {
    use morino_agent_protocol::{
        AgentCapabilities, SubagentAction, SubagentCapabilities, verify::SubagentTraceOracle,
    };
    use morino_domain::session::subagents::{
        SubagentEvent, SubagentInspectionRequest,
        observation::{
            ObservationEvent, ObservationFreshness, ObservationIdentity, ObservationSteerRequest,
            ObservationTarget,
        },
    };

    let (root, mut host, session, wake) = host("subagents");
    let started = host
        .start(AgentLaunchRequest::new(session.clone(), root.path()))
        .unwrap();
    let caps = AgentCapabilities::none()
        .with(Capability::SubagentEvents)
        .with(Capability::SubagentControl);
    let mut oracle = SubagentTraceOracle::new(caps);

    let discover = host.subagents().unwrap().discover(&session).unwrap();
    let discovered = wait(&mut host, &wake, |events| {
        events.iter().any(|e| {
            matches!(&e.kind, AgentEvent::Response(r) if r.id.as_deref() == Some(discover.as_str()))
        })
    });
    let subagent_caps = discovered
        .iter()
        .find_map(|e| match &e.kind {
            AgentEvent::Response(r) if r.id.as_deref() == Some(discover.as_str()) => {
                match &r.payload {
                    ResponsePayload::Commands(Ok(inv)) => Some(inv.subagents.clone()),
                    _ => None,
                }
            }
            _ => None,
        })
        .expect("discover response with subagent capabilities");
    assert_eq!(
        subagent_caps,
        SubagentCapabilities {
            refresh: true,
            inspect: true,
            steer: false,
        }
    );
    oracle.record_discovered(subagent_caps).unwrap();

    host.send(&session, prompt()).unwrap();
    let events = wait(&mut host, &wake, settled);
    let mut last_snapshot = None;
    let mut liveness_events = Vec::new();
    for env in &events {
        match &env.kind {
            AgentEvent::Session(SessionEvent::Subagents(SubagentEvent::Observation(obs))) => {
                oracle.record_observation(obs).unwrap();
                if let ObservationEvent::Snapshot(Some(snap)) = obs {
                    last_snapshot = Some(snap.clone());
                }
            }
            AgentEvent::Session(SessionEvent::SessionLiveness(liveness)) => {
                liveness_events.push(*liveness);
            }
            _ => {}
        }
    }
    let snap = last_snapshot.expect("expected live codex subagent snapshot");
    assert_eq!(snap.roots.len(), 1);
    assert_eq!(snap.roots[0].identity.run_id, "sub-thread-1");
    assert_eq!(
        liveness_events,
        vec![
            morino_domain::session::subagents::SessionLiveness {
                active: true,
                subagents_registered: true,
            },
            morino_domain::session::subagents::SessionLiveness {
                active: false,
                subagents_registered: true,
            },
        ],
        "expected Codex subagent active/idle SessionLiveness transitions"
    );

    let refresh_receipt = host.subagents().unwrap().refresh(&session);
    oracle
        .record_action_attempt(
            &SubagentAction::Refresh,
            refresh_receipt.as_ref().map(|_| ()),
        )
        .unwrap();
    let refresh_id = refresh_receipt.expect("codex refresh succeeds");
    let refreshed = wait(&mut host, &wake, |events| {
        events.iter().any(|e| {
            matches!(&e.kind, AgentEvent::Response(r) if r.id.as_deref() == Some(refresh_id.as_str()))
        })
    });
    for env in &refreshed {
        if let AgentEvent::Session(SessionEvent::Subagents(SubagentEvent::Observation(obs))) =
            &env.kind
        {
            oracle.record_observation(obs).unwrap();
        }
    }

    let target = ObservationTarget {
        identity: ObservationIdentity {
            owner_session_uuid: started.native.session_id.to_string(),
            provider_id: morino_codex::KEY.into(),
            run_id: "sub-thread-1".into(),
            node_id: "sub-thread-1".into(),
        },
        epoch: snap.epoch.clone(),
    };
    let req = morino_codex::new_subagent_inspection(target.clone(), 10).unwrap();
    let inspect_action =
        SubagentAction::Inspect(SubagentInspectionRequest::Observation(req.clone()));
    let inspect_res = host
        .subagents()
        .unwrap()
        .inspect(&session, SubagentInspectionRequest::Observation(req));
    oracle
        .record_action_attempt(&inspect_action, inspect_res.as_ref().map(|_| ()))
        .unwrap();
    let inspect_id = inspect_res.expect("codex inspect admitted");
    let inspected = wait(&mut host, &wake, |events| {
        events.iter().any(|e| {
            matches!(&e.kind, AgentEvent::Response(r) if r.id.as_deref() == Some(inspect_id.as_str()))
        })
    });
    let mut saw_output = false;
    for env in &inspected {
        if let AgentEvent::Session(SessionEvent::Subagents(SubagentEvent::Observation(obs))) =
            &env.kind
        {
            oracle.record_observation(obs).unwrap();
            if let ObservationEvent::Inspection(Some(inspection)) = obs
                && inspection.reply.final_output.as_deref() == Some("No issues found")
            {
                saw_output = true;
            }
        }
    }
    assert!(saw_output, "expected thread/read final output");

    let steer_req = ObservationSteerRequest {
        request_id: "steer-1".into(),
        target,
        message: "hi".into(),
        receipt_only: false,
    };
    let steer_err = host
        .subagents()
        .unwrap()
        .steer(&session, steer_req.clone())
        .unwrap_err();
    oracle
        .record_action_attempt(&SubagentAction::Steer(steer_req), Err(&steer_err))
        .unwrap();

    assert!(host.stop(&session, Duration::from_secs(2)).is_terminal());
    let mut saw_disconnected = false;
    for env in host.poll() {
        if let AgentEvent::Session(SessionEvent::Subagents(SubagentEvent::Observation(obs))) =
            &env.kind
        {
            oracle.record_observation(obs).unwrap();
            if let ObservationEvent::Snapshot(Some(snap)) = obs
                && snap.roots.iter().all(|root| {
                    root.freshness == Some(ObservationFreshness::Disconnected)
                        && root.controls.is_none()
                })
            {
                saw_disconnected = true;
            }
        }
    }
    assert!(saw_disconnected, "expected disconnected final snapshot");
    oracle.record_process_exit().unwrap();
}
