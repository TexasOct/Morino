#![cfg(unix)]
//! Live host tests against a stream-json fixture of the real CLI vocabulary.
use std::{
    sync::{Arc, mpsc},
    time::Duration,
};

use morino_agent_protocol::{
    AgentCommandError, AgentEvent, AgentLaunchRequest, AgentResponse, AgentRuntimeHost,
    AgentStatus, AgentStopOutcome, Capability, HistoryAnchor, ModelIdentity, NativeSessionRef,
    ResponsePayload, SessionIntent, ThinkingLevel,
    intent::PromptDelivery,
    verify::{ProtocolTraceOracle, SubagentTraceOracle},
};
use morino_claude::ClaudeHost;
use morino_domain::{
    SessionId,
    session::{
        activity::ActivityState,
        event::SessionEvent,
        message::{MessageDelta, MessageRole},
        permission::{PermissionConsumer, PermissionDecision},
        settings::SessionOptionChange,
        subagents::{
            SubagentEvent, SubagentInspectionRequest,
            observation::{
                ControlDeliveryState, ObservationEvent, ObservationSteerRequest, ObservationTarget,
            },
        },
    },
};

#[path = "support/fixture.rs"]
mod fixture;
use fixture::{Fixture, SESSION, drain_until};

fn setting_response(host: &mut ClaudeHost, intent: SessionIntent) -> AgentResponse {
    let receipt = host
        .send(&SessionId::new(SESSION), intent)
        .expect("settings intent admitted");
    let event = drain_until(
        host,
        |event| {
            matches!(event, AgentEvent::Response(response)
        if response.id.as_deref() == Some(receipt.as_str()))
        },
        "settings response",
    )
    .pop()
    .unwrap();
    let AgentEvent::Response(response) = event else {
        unreachable!()
    };
    *response
}

#[test]
fn startup_effort_and_live_settings_use_native_readback() {
    let fixture = Fixture::new("rich");
    let mut host = ClaudeHost::new(fixture.config.clone());
    let mut request = fixture.request();
    request.selection.thinking = Some(ThinkingLevel::High);
    host.start(request).expect("started");
    let read = |host: &mut ClaudeHost| match setting_response(host, SessionIntent::ReadSelection)
        .payload
    {
        ResponsePayload::Selection(Ok(selection)) => selection,
        other => panic!("expected selection, got {other:?}"),
    };
    let initial = read(&mut host);
    assert_eq!(initial.thinking_level, Some(ThinkingLevel::High));
    let facts = initial.settings.unwrap();
    assert!(facts.thinking_available);
    assert_eq!(facts.options[0].current, "default");
    assert!(
        !setting_response(
            &mut host,
            SessionIntent::SetThinking {
                level: ThinkingLevel::Max
            }
        )
        .success
    );
    assert!(
        setting_response(
            &mut host,
            SessionIntent::SetThinking {
                level: ThinkingLevel::Low
            }
        )
        .success
    );
    assert!(
        setting_response(
            &mut host,
            SessionIntent::SetOption(SessionOptionChange::new("permissionMode", "plan"))
        )
        .success
    );
    assert!(
        setting_response(
            &mut host,
            SessionIntent::SetOption(SessionOptionChange::new(
                "permissionMode",
                "bypassPermissions"
            ))
        )
        .success
    );
    assert!(
        !setting_response(
            &mut host,
            SessionIntent::SetOption(SessionOptionChange::new("permissionMode", "invented"))
        )
        .success
    );
    let changed = read(&mut host);
    assert_eq!(changed.thinking_level, Some(ThinkingLevel::Low));
    let changed = changed.settings.unwrap();
    assert_eq!(changed.options[0].current, "bypassPermissions");
    assert!(changed.revision > facts.revision);
}

#[test]
fn effort_ack_without_matching_applied_value_is_not_success() {
    let mut host = start(&Fixture::new("ignore-effort"));
    assert!(setting_response(&mut host, SessionIntent::ReadSelection).success);
    let reply = setting_response(
        &mut host,
        SessionIntent::SetThinking {
            level: ThinkingLevel::Low,
        },
    );
    assert!(!reply.success);
    assert!(reply.error.unwrap().contains("did not apply"));
}

fn start(fixture: &Fixture) -> ClaudeHost {
    let mut host = ClaudeHost::new(fixture.config.clone());
    let started = host.start(fixture.request()).expect("started");
    // A fresh native id is minted by the adapter, not copied from the local key.
    assert_ne!(started.native.session_id.0, SESSION);
    assert!(started.native.session_id.0.len() >= 36);
    assert!(matches!(
        host.status(&SessionId::new(SESSION)),
        AgentStatus::Running { .. }
    ));
    host
}

fn prompt(host: &mut ClaudeHost, text: &str) {
    host.send(
        &SessionId::new(SESSION),
        SessionIntent::Prompt {
            text: text.into(),
            images: Vec::new(),
            delivery: PromptDelivery::Now,
        },
    )
    .expect("prompt accepted");
}

#[test]
fn startup_publishes_native_identity_commands_and_models() {
    let fixture = Fixture::new("rich");
    let mut host = ClaudeHost::new(fixture.config.clone());
    let started = host.start(fixture.request()).expect("started");
    assert_eq!(started.generation, 1);
    assert_eq!(
        started.native.locator,
        NativeSessionRef::opaque(
            "claude-code",
            serde_json::to_string(&(
                std::path::PathBuf::from(fixture.home.path()),
                started.native.session_id.0.clone()
            ))
            .expect("locator")
        )
    );
    let events = drain_until(
        &mut host,
        |event| matches!(event, AgentEvent::SelectionChanged(_)),
        "commands and selection",
    );
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::CommandsChanged(inventory)
            if inventory.commands.len() == 1 && inventory.revision == Some(1)
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::SelectionChanged(selection) if selection.session_id == started.native.session_id.0
    )));
}

#[test]
fn a_prompt_publishes_one_user_message_and_streams_one_reply() {
    let fixture = Fixture::new("rich");
    let mut host = start(&fixture);
    let receipt = host
        .send(
            &SessionId::new(SESSION),
            SessionIntent::Prompt {
                text: "hello".into(),
                images: Vec::new(),
                delivery: PromptDelivery::Now,
            },
        )
        .expect("prompt accepted");
    let events = drain_until(
        &mut host,
        |event| matches!(event, AgentEvent::Session(SessionEvent::AgentSettled)),
        "settled turn",
    );
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::Session(SessionEvent::MessageUpdate {
            delta: MessageDelta::Text { delta, .. }
        }) if delta == "hel"
    )));
    let rows: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::Session(SessionEvent::MessageEnd { message })
                if message.plain_text() == "hello" =>
            {
                Some(message.role.clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(rows, [MessageRole::User, MessageRole::Assistant]);
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::Session(SessionEvent::UsageUpdated(snapshot))
            if snapshot.last.input == 11 && snapshot.last.output == 7
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::Response(response)
            if response.id.as_deref() == Some(receipt.as_str())
                && response.success
                && matches!(response.payload, ResponsePayload::Prompt { queued: false })
    )));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, AgentEvent::Session(SessionEvent::AgentSettled)))
    );
}

#[test]
fn a_tool_call_gets_a_presentation_and_its_terminal_result() {
    let fixture = Fixture::new("rich");
    let mut host = start(&fixture);
    prompt(&mut host, "use a tool");
    let events = drain_until(
        &mut host,
        |event| matches!(event, AgentEvent::Session(SessionEvent::ToolEnd { .. })),
        "tool end",
    );
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::Session(SessionEvent::ToolStart { tool_name, args, .. })
            if tool_name == "Bash" && args["command"] == "echo hi"
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::Session(SessionEvent::ToolPresentationUpdated { presentation, .. })
            if presentation.command.as_deref() == Some("echo hi")
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::Session(SessionEvent::ToolEnd { state, is_error: false, .. })
            if *state == ActivityState::Succeeded
    )));
}

#[test]
fn selection_models_commands_and_renaming_answer_with_correlated_payloads() {
    let fixture = Fixture::new("rich");
    let mut host = start(&fixture);
    drain_until(
        &mut host,
        |event| matches!(event, AgentEvent::SelectionChanged(_)),
        "initialize",
    );

    let receipt = host
        .send(
            &SessionId::new(SESSION),
            SessionIntent::SetModel {
                model: ModelIdentity::new("claude", "default"),
            },
        )
        .expect("model accepted");
    let events = drain_until(
        &mut host,
        |event| matches!(event, AgentEvent::Response(response) if response.id.as_deref() == Some(receipt.as_str())),
        "model response",
    );
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::Response(response)
            if matches!(&response.payload, ResponsePayload::Model(Ok(model)) if model.id == "default")
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::SelectionChanged(selection)
            if selection.model.as_ref().is_some_and(|model| model.id == "default")
                && selection.thinking_level == Some(morino_domain::session::model::ThinkingLevel::Medium)
    )));

    assert_eq!(
        host.send(
            &SessionId::new(SESSION),
            SessionIntent::RenameSession {
                name: Some("release".into())
            }
        )
        .map(|_| ()),
        Ok(())
    );
    assert!(matches!(
        host.send(
            &SessionId::new(SESSION),
            SessionIntent::RenameSession { name: None }
        ),
        Err(AgentCommandError::Rejected { .. })
    ));

    let selection = host
        .send(&SessionId::new(SESSION), SessionIntent::ReadSelection)
        .expect("selection");
    let events = drain_until(
        &mut host,
        |event| matches!(event, AgentEvent::Response(response) if response.id.as_deref() == Some(selection.as_str())),
        "selection response",
    );
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::Response(response)
            if matches!(&response.payload, ResponsePayload::Selection(Ok(selection)) if selection.is_streaming == Some(false))
    )));

    let models = host
        .send(&SessionId::new(SESSION), SessionIntent::ReadModels)
        .expect("models");
    let events = drain_until(
        &mut host,
        |event| matches!(event, AgentEvent::Response(response) if response.id.as_deref() == Some(models.as_str())),
        "models response",
    );
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::Response(response)
            if matches!(&response.payload, ResponsePayload::Models(Ok(models)) if models.len() == 2)
    )));

    let commands = host
        .send(&SessionId::new(SESSION), SessionIntent::DiscoverCommands)
        .expect("commands");
    let events = drain_until(
        &mut host,
        |event| matches!(event, AgentEvent::Response(response) if response.id.as_deref() == Some(commands.as_str())),
        "commands response",
    );
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::Response(response)
            if matches!(&response.payload, ResponsePayload::Commands(Ok(inventory)) if inventory.commands.len() == 1)
    )));
}

#[test]
fn abort_interrupts_the_turn_without_reporting_a_failure() {
    let fixture = Fixture::new("rich");
    let mut host = start(&fixture);
    prompt(&mut host, "abort this turn");
    host.send(&SessionId::new(SESSION), SessionIntent::Abort)
        .expect("abort accepted");
    let events = drain_until(
        &mut host,
        |event| matches!(event, AgentEvent::Session(SessionEvent::TurnEnd { .. })),
        "interrupted turn",
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, AgentEvent::Diagnostic(_)))
    );
}

#[test]
fn permission_decisions_reach_the_agent_and_unmatched_ids_are_refused() {
    let fixture = Fixture::new("permission");
    let mut host = ClaudeHost::new(fixture.config.clone());
    let consumer = PermissionConsumer::default();
    host.set_permission_consumer(consumer.clone());
    let guard = consumer.acquire();
    host.start(fixture.request()).expect("started");
    prompt(&mut host, "use a tool");
    let events = drain_until(
        &mut host,
        |event| matches!(event, AgentEvent::PermissionRequested(_)),
        "permission request",
    );
    let request = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::PermissionRequested(request) => Some(request.clone()),
            _ => None,
        })
        .expect("permission request");
    assert!(request.tool.contains("Bash"));

    assert!(matches!(
        host.send(
            &SessionId::new(SESSION),
            SessionIntent::DecidePermission {
                request: "not-the-request".into(),
                decision: PermissionDecision::Select("allow".into()),
            }
        ),
        Err(AgentCommandError::InvalidCommand)
    ));
    host.send(
        &SessionId::new(SESSION),
        SessionIntent::DecidePermission {
            request: request.id.clone(),
            decision: PermissionDecision::Select("allow".into()),
        },
    )
    .expect("decision accepted");
    let events = drain_until(
        &mut host,
        |event| matches!(event, AgentEvent::Session(SessionEvent::ToolEnd { .. })),
        "allowed tool",
    );
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::Session(SessionEvent::ToolEnd {
            is_error: false,
            ..
        })
    )));
    drop(guard);
}

#[test]
fn permission_requests_wait_without_consumer_and_settle_after_reattach() {
    let fixture = Fixture::new("permission");
    let mut host = ClaudeHost::new(fixture.config.clone());
    let consumer = PermissionConsumer::default();
    host.set_permission_consumer(consumer.clone());
    host.start(fixture.request()).expect("started");
    prompt(&mut host, "use a tool");
    let events = drain_until(
        &mut host,
        |event| matches!(event, AgentEvent::PermissionRequested(_)),
        "permission request without consumer",
    );
    let request = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::PermissionRequested(request) => Some(request.clone()),
            _ => None,
        })
        .expect("permission request");
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, AgentEvent::PermissionSettled { .. }))
    );

    // Submitting a decision while no consumer is attached fails without dropping it.
    let refused_receipt = host
        .send(
            &SessionId::new(SESSION),
            SessionIntent::DecidePermission {
                request: request.id.clone(),
                decision: PermissionDecision::Select("deny".into()),
            },
        )
        .expect("command queued for worker refusal");
    let refused = drain_until(
        &mut host,
        |event| matches!(event, AgentEvent::Response(r) if r.id.as_deref() == Some(refused_receipt.as_str()) && !r.success),
        "refused without consumer",
    );
    assert!(
        !refused
            .iter()
            .any(|event| matches!(event, AgentEvent::PermissionSettled { .. }))
    );

    // Once a consumer attaches, one decision settles the pending request.
    let _guard = consumer.acquire();
    host.send(
        &SessionId::new(SESSION),
        SessionIntent::DecidePermission {
            request: request.id.clone(),
            decision: PermissionDecision::Select("deny".into()),
        },
    )
    .expect("decision accepted after attach");
    let events = drain_until(
        &mut host,
        |event| matches!(event, AgentEvent::Session(SessionEvent::ToolEnd { .. })),
        "denied tool",
    );
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::PermissionSettled {
            timed_out: false,
            ..
        }
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::Session(SessionEvent::ToolEnd { is_error: true, .. })
    )));
    assert!(matches!(
        host.send(
            &SessionId::new(SESSION),
            SessionIntent::DecidePermission {
                request: request.id,
                decision: PermissionDecision::Select("allow".into()),
            },
        ),
        Err(AgentCommandError::InvalidCommand)
    ));
}

#[test]
fn concurrent_permission_requests_are_queued_and_answered_out_of_order() {
    let fixture = Fixture::new("permission-concurrent");
    let mut host = ClaudeHost::new(fixture.config.clone());
    let consumer = PermissionConsumer::default();
    host.set_permission_consumer(consumer.clone());
    let guard = consumer.acquire();
    host.start(fixture.request()).expect("started");
    prompt(&mut host, "use a tool");

    let mut requests = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while requests.len() < 2 {
        assert!(
            std::time::Instant::now() < deadline,
            "expected two concurrent Claude permission requests, got {requests:?}"
        );
        for envelope in host.poll() {
            if let AgentEvent::PermissionRequested(request) = envelope.kind {
                requests.push(request);
            }
        }
        if requests.len() < 2 {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    let first = requests
        .iter()
        .find(|request| request.title.contains("echo hi"))
        .expect("first permission")
        .clone();
    let second = requests
        .iter()
        .find(|request| request.title.contains("echo bye"))
        .expect("second permission")
        .clone();
    assert_ne!(first.id, second.id);

    // Answer second first (deny), then first (allow).
    host.send(
        &SessionId::new(SESSION),
        SessionIntent::DecidePermission {
            request: second.id.clone(),
            decision: PermissionDecision::Select("deny".into()),
        },
    )
    .expect("second decision accepted");
    host.send(
        &SessionId::new(SESSION),
        SessionIntent::DecidePermission {
            request: first.id.clone(),
            decision: PermissionDecision::Select("allow".into()),
        },
    )
    .expect("first decision accepted");

    let events = drain_until(
        &mut host,
        |event| matches!(event, AgentEvent::Session(SessionEvent::TurnEnd { .. })),
        "concurrent tool turn end",
    );
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::PermissionSettled { request, timed_out: false } if request == &first.id
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::PermissionSettled { request, timed_out: false } if request == &second.id
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::Session(SessionEvent::ToolEnd { is_error: true, .. })
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::Session(SessionEvent::ToolEnd {
            is_error: false,
            ..
        })
    )));
    drop(guard);
}

#[test]
fn prepare_start_and_install_start_transfer_events_and_permission_channel() {
    use morino_agent_protocol::{AgentKey, PreparedStart, StartPreparation};
    let fixture = Fixture::new("permission");
    let consumer = PermissionConsumer::default();
    let guard = consumer.acquire();

    // Prepare on a temporary host instance, matching AgentDirectory::prepare_start.
    let temp = ClaudeHost::new(fixture.config.clone());
    let request = fixture.request();
    let payload = temp
        .prepare_start(
            &request,
            StartPreparation {
                permission_consumer: consumer.clone(),
                event_ready_wake: None,
                logger: None,
                identity: None,
            },
        )
        .expect("Claude participates in lock-free prepare_start")
        .expect("prepared Claude session");
    drop(temp);

    // Install into a separate real host with its own sink and permission consumer.
    let mut host = ClaudeHost::new(fixture.config.clone());
    host.set_permission_consumer(consumer.clone());
    let prepared = PreparedStart::new(AgentKey::new("claude"), request.session.clone(), payload);
    let started = host.install_start(request, prepared).expect("installed");
    assert_eq!(started.generation, 1);

    // Pre-install startup events (commands/selection) are flushed with the installed generation.
    let initial = host.poll();
    assert!(
        initial
            .iter()
            .all(|envelope| envelope.generation == started.generation)
    );
    assert!(
        initial
            .iter()
            .any(|envelope| matches!(envelope.kind, AgentEvent::CommandsChanged(_)))
    );

    // Live prompts and permission decisions work on the installed host.
    prompt(&mut host, "use a tool");
    let events = drain_until(
        &mut host,
        |event| matches!(event, AgentEvent::PermissionRequested(_)),
        "permission after install_start",
    );
    let perm = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::PermissionRequested(request) => Some(request.clone()),
            _ => None,
        })
        .expect("permission request");
    host.send(
        &SessionId::new(SESSION),
        SessionIntent::DecidePermission {
            request: perm.id,
            decision: PermissionDecision::Select("allow".into()),
        },
    )
    .expect("permission decision accepted on installed host");
    let settled = drain_until(
        &mut host,
        |event| matches!(event, AgentEvent::Session(SessionEvent::ToolEnd { .. })),
        "tool end after install_start",
    );
    assert!(settled.iter().any(|event| matches!(
        event,
        AgentEvent::Session(SessionEvent::ToolEnd {
            is_error: false,
            ..
        })
    )));
    assert!(
        host.stop(&SessionId::new(SESSION), Duration::from_secs(2))
            .is_terminal()
    );
    drop(guard);
}

#[test]
fn read_history_returns_the_native_transcript_after_a_turn() {
    let fixture = Fixture::new("rich");
    let mut host = start(&fixture);
    prompt(&mut host, "use a tool");
    drain_until(
        &mut host,
        |event| matches!(event, AgentEvent::Session(SessionEvent::TurnEnd { .. })),
        "turn end",
    );
    let receipt = host
        .send(
            &SessionId::new(SESSION),
            SessionIntent::ReadHistory {
                anchor: HistoryAnchor::Head,
            },
        )
        .expect("history accepted");
    let events = drain_until(
        &mut host,
        |event| matches!(event, AgentEvent::Response(response) if response.id.as_deref() == Some(receipt.as_str())),
        "history response",
    );
    let batch = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::Response(response) => match &response.payload {
                ResponsePayload::History(Some(batch)) => Some(batch.clone()),
                _ => None,
            },
            _ => None,
        })
        .expect("history batch");
    assert!(batch.entries.len() >= 3);
    assert!(batch.leaf_id.is_some());
}

#[test]
fn stop_is_bounded_and_releases_the_session() {
    let fixture = Fixture::new("rich");
    let mut host = start(&fixture);
    let outcome = host.stop(&SessionId::new(SESSION), Duration::from_secs(5));
    assert!(matches!(
        outcome,
        AgentStopOutcome::Stopped { .. } | AgentStopOutcome::Forced { .. }
    ));
    assert_eq!(
        host.status(&SessionId::new(SESSION)),
        AgentStatus::NotRunning
    );
    assert!(!host.has_pending_cleanup());
    assert!(matches!(
        host.stop(&SessionId::new(SESSION), Duration::from_secs(1)),
        AgentStopOutcome::NotRunning { .. }
    ));
    assert!(matches!(
        host.send(&SessionId::new(SESSION), SessionIntent::ReadSelection),
        Err(AgentCommandError::NotRunning { .. })
    ));
}

#[test]
fn resume_requires_this_agents_own_locator() {
    let fixture = Fixture::new("rich");
    let locator = NativeSessionRef::opaque(
        "claude-code",
        serde_json::to_string(&(fixture.home.path().to_path_buf(), SESSION.to_owned()))
            .expect("locator"),
    );
    let mut host = ClaudeHost::new(fixture.config.clone());
    let started = host
        .start(
            AgentLaunchRequest::new(SessionId::new(SESSION), &fixture.workspace).resuming(locator),
        )
        .expect("resumed");
    assert_eq!(started.native.session_id.0, SESSION);

    let mut host = ClaudeHost::new(fixture.config.clone());
    let foreign = NativeSessionRef::opaque("codex-app-server", "[]");
    assert!(matches!(
        host.start(
            AgentLaunchRequest::new(SessionId::new("other"), &fixture.workspace).resuming(foreign)
        ),
        Err(morino_agent_protocol::AgentStartError::InvalidResume { .. })
    ));
    let _ = Capability::Approvals;
}

#[test]
fn event_ready_wake_fires_for_accepted_events() {
    let fixture = Fixture::new("rich");
    let mut host = ClaudeHost::new(fixture.config.clone());
    let (wake, signalled) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = wake.send(());
    })));
    host.start(fixture.request()).expect("started");
    signalled
        .recv_timeout(Duration::from_secs(10))
        .expect("wake after enqueue");
    assert!(!host.poll().is_empty());
}

fn observation_events(events: &[AgentEvent]) -> Vec<&ObservationEvent> {
    events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::Session(SessionEvent::Subagents(SubagentEvent::Observation(
                observation,
            ))) => Some(observation),
            _ => None,
        })
        .collect()
}

#[test]
fn subagent_frames_publish_a_native_snapshot() {
    let fixture = Fixture::new("subagent");
    let mut host = start(&fixture);
    prompt(&mut host, "use a subagent");
    let events = drain_until(
        &mut host,
        |event| matches!(event, AgentEvent::Session(SessionEvent::AgentSettled)),
        "settled turn",
    );
    let snapshots: Vec<_> = observation_events(&events)
        .into_iter()
        .filter_map(|observation| match observation {
            ObservationEvent::Snapshot(Some(snapshot)) => Some(snapshot.clone()),
            _ => None,
        })
        .collect();
    let snapshot = snapshots.last().expect("snapshot");
    assert_eq!(snapshot.roots.len(), 1);
    let node = &snapshot.roots[0];
    assert_eq!(node.identity.run_id, "child1");
    assert_eq!(node.label, "probe");
    assert_eq!(node.mode.as_deref(), Some("Explore"));
    assert_eq!(
        node.state,
        morino_domain::session::subagents::SubagentState::Complete
    );
    assert_eq!(
        node.activity
            .as_ref()
            .and_then(|activity| activity.tool_count),
        Some(1)
    );
    // Progress is observable while the child runs; completion clears its tool.
    assert!(
        snapshots
            .iter()
            .any(|snapshot| snapshot.roots.iter().any(|node| {
                node.activity
                    .as_ref()
                    .and_then(|activity| activity.current_tool.as_deref())
                    == Some("Bash")
            }))
    );
}

#[test]
fn the_observation_port_discovers_refreshes_and_inspects() {
    let fixture = Fixture::new("subagent");
    let mut host = start(&fixture);
    prompt(&mut host, "use a subagent");
    let events = drain_until(
        &mut host,
        |event| matches!(event, AgentEvent::Session(SessionEvent::AgentSettled)),
        "settled turn",
    );
    let snapshot = observation_events(&events)
        .into_iter()
        .filter_map(|observation| match observation {
            ObservationEvent::Snapshot(Some(snapshot)) => Some(snapshot.clone()),
            _ => None,
        })
        .next_back()
        .expect("snapshot");

    // Discovery publishes the port's own capabilities, not a product branch.
    let receipt = {
        let port = host.subagents().expect("observation port");
        port.discover(&SessionId::new(SESSION)).expect("discovery")
    };
    let events = drain_until(
        &mut host,
        |event| matches!(event, AgentEvent::Response(response) if response.id.as_deref() == Some(receipt.as_str())),
        "discovery response",
    );
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::Response(response)
            if matches!(&response.payload, ResponsePayload::Commands(Ok(inventory))
                if inventory.subagents.inspect
                    && inventory.subagents.refresh
                    && inventory.subagents.steer)
    )));

    // Refresh reads the agent's own files and never claims a complete inventory.
    let receipt = {
        let port = host.subagents().expect("observation port");
        port.refresh(&SessionId::new(SESSION)).expect("refresh")
    };
    assert!(!receipt.as_str().is_empty());
    let events = drain_until(
        &mut host,
        |event| {
            matches!(
                event,
                AgentEvent::Session(SessionEvent::Subagents(SubagentEvent::Observation(
                    ObservationEvent::Snapshot(Some(_))
                )))
            )
        },
        "refresh snapshot",
    );
    let refreshed = observation_events(&events)
        .into_iter()
        .find_map(|observation| match observation {
            ObservationEvent::Snapshot(Some(snapshot)) => Some(snapshot.clone()),
            _ => None,
        })
        .expect("refreshed snapshot");
    assert_eq!(refreshed.roots.len(), 1);
    assert!(!refreshed.coverage.complete);

    let target = ObservationTarget {
        identity: snapshot.roots[0].identity.clone(),
        epoch: snapshot.epoch.clone(),
    };
    let request = morino_claude::new_subagent_inspection(target, 50).expect("inspection request");
    let expected_request = request.request_id.clone();
    {
        let port = host.subagents().expect("observation port");
        port.inspect(
            &SessionId::new(SESSION),
            SubagentInspectionRequest::Observation(request),
        )
        .expect("inspection");
    }
    let events = drain_until(
        &mut host,
        |event| {
            matches!(
                event,
                AgentEvent::Session(SessionEvent::Subagents(SubagentEvent::Observation(
                    ObservationEvent::Inspection(Some(_))
                )))
            )
        },
        "inspection",
    );
    let inspection = observation_events(&events)
        .into_iter()
        .find_map(|observation| match observation {
            ObservationEvent::Inspection(Some(inspection)) => Some(inspection.clone()),
            _ => None,
        })
        .expect("inspection reply");
    assert_eq!(inspection.reply.kind, "morino.subagents.inspect-reply");
    assert_eq!(inspection.reply.request_id, expected_request);
    assert_eq!(inspection.reply.target.identity.run_id, "child1");
    assert_eq!(inspection.reply.final_output.as_deref(), Some("one file"));
    assert_eq!(inspection.reply.task.as_deref(), Some("List the files"));
    assert!(inspection.reply.messages.len() >= 3);
    let history = inspection.reply.history.as_ref().expect("child history");
    assert!(history.locator.is_some());
    assert_eq!(history.leaf_id.as_deref(), Some("child-a2"));
    assert!(inspection.history.is_some());
}

#[test]
fn steering_is_delivered_at_the_childs_next_tool_boundary() {
    let fixture = Fixture::new("steer");
    let mut host = start(&fixture);
    prompt(&mut host, "use a subagent");
    let events = drain_until(
        &mut host,
        |event| {
            matches!(
                event,
                AgentEvent::Session(SessionEvent::Subagents(SubagentEvent::Observation(
                    ObservationEvent::Snapshot(Some(snapshot))
                ))) if snapshot.roots.iter().any(|node| node.mode.is_some())
            )
        },
        "native task snapshot",
    );
    let snapshot = observation_events(&events)
        .into_iter()
        .filter_map(|observation| match observation {
            ObservationEvent::Snapshot(Some(snapshot)) => Some(snapshot.clone()),
            _ => None,
        })
        .next_back()
        .expect("snapshot");
    let node = snapshot.roots[0].clone();
    assert_eq!(
        node.controls.as_ref().map(|controls| controls.steer),
        Some(true)
    );

    let target = ObservationTarget {
        identity: node.identity.clone(),
        epoch: snapshot.epoch.clone(),
    };
    let steer = ObservationSteerRequest {
        request_id: "steer-deliver".into(),
        target,
        message: "also list hidden files".into(),
        receipt_only: false,
    };
    {
        let port = host.subagents().expect("observation port");
        port.steer(&SessionId::new(SESSION), steer)
            .expect("steer accepted");
    }
    let events = drain_until(
        &mut host,
        |event| {
            matches!(
                event,
                AgentEvent::Session(SessionEvent::Subagents(SubagentEvent::Observation(
                    ObservationEvent::Control(Some(receipt))
                ))) if receipt.state == ControlDeliveryState::Delivered
            )
        },
        "delivered receipt",
    );
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::Session(SessionEvent::Subagents(SubagentEvent::Observation(
            ObservationEvent::Control(Some(receipt))
        ))) if receipt.request_id == "steer-deliver"
            && receipt.state == ControlDeliveryState::Delivered
    )));
    let log = std::fs::read_to_string(fixture.home.path().join("steer.log")).expect("steer log");
    assert!(
        log.contains("also list hidden files"),
        "the child received: {log:?}"
    );
    let mut oracle = SubagentTraceOracle::new(morino_claude::capabilities());
    for observation in observation_events(&events) {
        oracle
            .record_observation(observation)
            .expect("delivered steer trace satisfies oracle");
    }
    oracle
        .record_process_exit()
        .expect("delivered steer settles cleanly");
}

#[test]
fn a_child_that_finishes_before_a_boundary_refuses_the_message() {
    let fixture = Fixture::new("steer-noboundary");
    let mut host = start(&fixture);
    prompt(&mut host, "use a subagent");
    let events = drain_until(
        &mut host,
        |event| {
            matches!(
                event,
                AgentEvent::Session(SessionEvent::Subagents(SubagentEvent::Observation(
                    ObservationEvent::Snapshot(Some(_))
                )))
            )
        },
        "running snapshot",
    );
    let snapshot = observation_events(&events)
        .into_iter()
        .filter_map(|observation| match observation {
            ObservationEvent::Snapshot(Some(snapshot)) => Some(snapshot.clone()),
            _ => None,
        })
        .next_back()
        .expect("snapshot");
    let steer = ObservationSteerRequest {
        request_id: "steer-refused".into(),
        target: ObservationTarget {
            identity: snapshot.roots[0].identity.clone(),
            epoch: snapshot.epoch.clone(),
        },
        message: "too late".into(),
        receipt_only: false,
    };
    {
        let port = host.subagents().expect("observation port");
        port.steer(&SessionId::new(SESSION), steer)
            .expect("steer accepted");
    }
    let events = drain_until(
        &mut host,
        |event| {
            matches!(
                event,
                AgentEvent::Session(SessionEvent::Subagents(SubagentEvent::Observation(
                    ObservationEvent::Control(Some(receipt))
                ))) if receipt.state == ControlDeliveryState::Refused
            )
        },
        "refused receipt",
    );
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::Session(SessionEvent::Subagents(SubagentEvent::Observation(
            ObservationEvent::Control(Some(receipt))
        ))) if receipt.request_id == "steer-refused"
            && receipt.state == ControlDeliveryState::Refused
            && receipt.reason.as_deref().is_some_and(|reason| reason.contains("boundary"))
    )));
    assert!(!fixture.home.path().join("steer.log").exists());
    let mut oracle = SubagentTraceOracle::new(morino_claude::capabilities());
    for observation in observation_events(&events) {
        oracle
            .record_observation(observation)
            .expect("refused steer trace satisfies oracle");
    }
    oracle
        .record_process_exit()
        .expect("refused steer settles cleanly");
}

#[test]
fn interactive_permission_mode_can_be_restored_after_plan() {
    let mut host = start(&Fixture::new("permission"));
    for target in [
        "plan",
        "manual",
        "acceptEdits",
        "dontAsk",
        "bypassPermissions",
        "default",
    ] {
        let ResponsePayload::Selection(Ok(selection)) =
            setting_response(&mut host, SessionIntent::ReadSelection).payload
        else {
            panic!("missing selection")
        };
        assert!(selection.settings.unwrap().options[0].accepts(target));
        assert!(
            setting_response(
                &mut host,
                SessionIntent::SetOption(SessionOptionChange::new("permissionMode", target))
            )
            .success
        );
    }
}

#[test]
fn initial_permission_option_is_applied_before_the_first_prompt() {
    let fixture = Fixture::new("rich");
    let mut host = ClaudeHost::new(fixture.config.clone());
    let mut request = fixture.request();
    request.selection.options = vec![SessionOptionChange::new("permissionMode", "plan")];
    host.start(request)
        .expect("started with initial permission option");
    let ResponsePayload::Selection(Ok(selection)) =
        setting_response(&mut host, SessionIntent::ReadSelection).payload
    else {
        panic!("missing selection")
    };
    let option = selection
        .settings
        .unwrap()
        .options
        .into_iter()
        .find(|option| option.id == "permissionMode")
        .expect("permission mode option");
    assert_eq!(option.current, "plan");
}

#[test]
fn formal_protocol_oracle_verifies_claude_host_session() {
    let fixture = Fixture::new("rich");
    let mut host = ClaudeHost::new(fixture.config.clone());
    let started = host
        .start(fixture.request())
        .expect("claude rich session started");
    let mut oracle = ProtocolTraceOracle::new(morino_claude::capabilities());
    oracle
        .record_start(&SessionId::new(SESSION), &started)
        .expect("valid start");
    let receipt = host
        .send(
            &SessionId::new(SESSION),
            SessionIntent::Prompt {
                text: "hello".into(),
                images: Vec::new(),
                delivery: PromptDelivery::Now,
            },
        )
        .expect("prompt admitted");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let mut events = Vec::new();
    let mut settled = false;
    while std::time::Instant::now() < deadline && !settled {
        for envelope in host.poll() {
            let done = matches!(
                envelope.kind,
                AgentEvent::Session(SessionEvent::AgentSettled)
            ) || matches!(
                &envelope.kind,
                AgentEvent::Response(r) if r.id.as_deref() == Some(receipt.as_str()) && !r.success
            );
            events.push(envelope);
            if done {
                settled = true;
                break;
            }
        }
        if !settled {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    assert!(settled, "timed out waiting for settled turn: {events:#?}");
    for envelope in &events {
        oracle
            .record_envelope(envelope)
            .expect("claude envelope satisfies protocol oracle");
    }
    assert!(
        host.stop(&SessionId::new(SESSION), Duration::from_secs(2))
            .is_terminal()
    );
    for envelope in host.poll() {
        oracle
            .record_envelope(&envelope)
            .expect("claude shutdown envelope satisfies protocol oracle");
    }
}

#[test]
fn mid_turn_thinking_switch_succeeds_when_upstream_rewrites_message_model() {
    use morino_agent_protocol::verify::UiDeliveryOracle;

    let fixture = Fixture::new("routed-thinking");
    let mut host = ClaudeHost::new(fixture.config.clone());
    let started = host.start(fixture.request()).expect("started");
    let mut proto_oracle = ProtocolTraceOracle::new(morino_claude::capabilities());
    let mut ui_oracle = UiDeliveryOracle::new();
    proto_oracle
        .record_start(&SessionId::new(SESSION), &started)
        .expect("valid start");

    let ResponsePayload::Selection(Ok(initial)) =
        setting_response(&mut host, SessionIntent::ReadSelection).payload
    else {
        panic!("missing initial selection")
    };
    ui_oracle
        .record_selection(&initial)
        .expect("initial selection satisfies UI oracle");

    host.send(
        &SessionId::new(SESSION),
        SessionIntent::Prompt {
            text: "analyze".into(),
            images: Vec::new(),
            delivery: PromptDelivery::Now,
        },
    )
    .expect("prompt admitted");
    let events = drain_until(
        &mut host,
        |event| {
            matches!(
                event,
                AgentEvent::Session(SessionEvent::MessageEnd { message })
                    if message.role == MessageRole::Assistant
            )
        },
        "mid-turn routed assistant message",
    );
    for event in &events {
        match event {
            AgentEvent::Session(session_event) => ui_oracle
                .record_session_event(session_event)
                .expect("streamed event satisfies UI oracle"),
            AgentEvent::SelectionChanged(selection) => ui_oracle
                .record_selection(selection)
                .expect("streaming selection keeps thinking levels"),
            _ => {}
        }
    }

    // While the turn is still running after upstream rewrote message.model,
    // switching effort must still succeed and match advertised choices.
    for target in [ThinkingLevel::Low, ThinkingLevel::Xhigh] {
        let intent = SessionIntent::SetThinking { level: target };
        let response = setting_response(&mut host, intent.clone());
        assert!(
            response.success,
            "mid-turn SetThinking failed: {:?}",
            response.error
        );
        ui_oracle
            .record_setting_intent_outcome(&intent, response.success)
            .expect("advertised effort outcome matches UI oracle");
    }

    let ResponsePayload::Selection(Ok(after)) =
        setting_response(&mut host, SessionIntent::ReadSelection).payload
    else {
        panic!("missing selection after mid-turn switch")
    };
    assert_eq!(after.thinking_level, Some(ThinkingLevel::Xhigh));
    ui_oracle
        .record_selection(&after)
        .expect("updated selection satisfies UI oracle");
    assert!(
        host.stop(&SessionId::new(SESSION), Duration::from_secs(2))
            .is_terminal()
    );
}

#[test]
fn bypass_permission_mode_works_at_launch_and_live_round_trip() {
    use morino_agent_protocol::verify::UiDeliveryOracle;

    let fixture = Fixture::new("rich");
    let mut host = ClaudeHost::new(fixture.config.clone());
    let mut request = fixture.request();
    request.selection.options = vec![SessionOptionChange::new(
        "permissionMode",
        "bypassPermissions",
    )];
    host.start(request).expect("started with bypassPermissions");
    let mut ui_oracle = UiDeliveryOracle::new();

    let read = |host: &mut ClaudeHost| match setting_response(host, SessionIntent::ReadSelection)
        .payload
    {
        ResponsePayload::Selection(Ok(selection)) => selection,
        other => panic!("expected selection, got {other:?}"),
    };
    let initial = read(&mut host);
    ui_oracle
        .record_selection(&initial)
        .expect("initial bypass selection valid");
    assert_eq!(
        initial.settings.unwrap().options[0].current,
        "bypassPermissions"
    );

    for target in ["plan", "default", "bypassPermissions"] {
        let intent = SessionIntent::SetOption(SessionOptionChange::new("permissionMode", target));
        let response = setting_response(&mut host, intent.clone());
        assert!(
            response.success,
            "failed switching to {target}: {response:?}"
        );
        ui_oracle
            .record_setting_intent_outcome(&intent, response.success)
            .expect("advertised permission mode matches outcome");
        let updated = read(&mut host);
        ui_oracle
            .record_selection(&updated)
            .expect("updated selection valid");
        assert_eq!(updated.settings.unwrap().options[0].current, target);
    }
    assert!(
        host.stop(&SessionId::new(SESSION), Duration::from_secs(2))
            .is_terminal()
    );
}

#[test]
fn multiturn_delayed_history_read_does_not_duplicate_previous_assistant_body() {
    use morino_agent_protocol::verify::UiDeliveryOracle;
    use morino_domain::session::conversation::HistoryApplyMode;

    let fixture = Fixture::new("multi-turn-thinking");
    let mut host = ClaudeHost::new(fixture.config.clone());
    host.start(fixture.request()).expect("started");
    let mut ui_oracle = UiDeliveryOracle::new();

    let run_prompt = |host: &mut ClaudeHost, ui_oracle: &mut UiDeliveryOracle, text: &str| {
        host.send(
            &SessionId::new(SESSION),
            SessionIntent::Prompt {
                text: text.into(),
                images: Vec::new(),
                delivery: PromptDelivery::Now,
            },
        )
        .expect("prompt admitted");
        let events = drain_until(
            host,
            |event| matches!(event, AgentEvent::Session(SessionEvent::AgentSettled)),
            "settled turn",
        );
        for event in &events {
            if let AgentEvent::Session(session_event) = event {
                ui_oracle
                    .record_session_event(session_event)
                    .expect("live event keeps UI timeline clean");
            }
        }
    };

    run_prompt(&mut host, &mut ui_oracle, "first-question");
    run_prompt(&mut host, &mut ui_oracle, "second-question");

    let head = setting_response(
        &mut host,
        SessionIntent::ReadHistory {
            anchor: HistoryAnchor::Head,
        },
    );
    let ResponsePayload::History(Some(batch)) = head.payload else {
        panic!("expected history batch");
    };
    let anchor = batch
        .entries
        .first()
        .and_then(|entry| entry.meta.id.clone())
        .expect("first entry id");
    ui_oracle
        .record_history_batch(batch, HistoryApplyMode::Incremental)
        .expect("delayed incremental head read reconciles without duplication");
    ui_oracle
        .assert_chronological_subsequence(&[
            "first-question",
            "Thinking: thought-1",
            "reply-1",
            "second-question",
            "Thinking: thought-2",
            "reply-2",
        ])
        .expect("turns stay in strict chronological order");

    let after = setting_response(
        &mut host,
        SessionIntent::ReadHistory {
            anchor: HistoryAnchor::After(anchor),
        },
    );
    let ResponsePayload::History(Some(after_batch)) = after.payload else {
        panic!("expected anchored history batch");
    };
    ui_oracle
        .record_history_batch(after_batch, HistoryApplyMode::Incremental)
        .expect("anchored incremental read reconciles without duplication");
    ui_oracle
        .assert_chronological_subsequence(&[
            "first-question",
            "Thinking: thought-1",
            "reply-1",
            "second-question",
            "Thinking: thought-2",
            "reply-2",
        ])
        .expect("turns remain ordered after anchored read");

    assert!(
        host.stop(&SessionId::new(SESSION), Duration::from_secs(2))
            .is_terminal()
    );
}

#[test]
fn interrupted_and_meta_synthetic_user_records_are_filtered_from_ui_timeline() {
    use morino_agent_protocol::verify::UiDeliveryOracle;
    use morino_domain::session::conversation::{HistoryApplyMode, TimelineItem};

    let fixture = Fixture::new("multi-turn-thinking");
    let mut host = ClaudeHost::new(fixture.config.clone());
    host.start(fixture.request()).expect("started");
    let mut ui_oracle = UiDeliveryOracle::new();

    let send_and_collect = |host: &mut ClaudeHost, ui_oracle: &mut UiDeliveryOracle, text: &str| {
        host.send(
            &SessionId::new(SESSION),
            SessionIntent::Prompt {
                text: text.into(),
                images: Vec::new(),
                delivery: PromptDelivery::Now,
            },
        )
        .expect("prompt admitted");
        let events = drain_until(
            host,
            |event| matches!(event, AgentEvent::Session(SessionEvent::AgentSettled)),
            "settled turn",
        );
        for event in &events {
            if let AgentEvent::Session(session_event) = event {
                ui_oracle
                    .record_session_event(session_event)
                    .expect("live event satisfies UI oracle");
            }
        }
    };

    send_and_collect(&mut host, &mut ui_oracle, "first-real");
    let abort_receipt = host
        .send(&SessionId::new(SESSION), SessionIntent::Abort)
        .expect("abort admitted");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let mut saw_abort_ack = false;
    let mut saw_settled = false;
    while std::time::Instant::now() < deadline && !(saw_abort_ack && saw_settled) {
        let batch = host.poll();
        for envelope in &batch {
            if matches!(
                &envelope.kind,
                AgentEvent::Response(r) if r.id.as_deref() == Some(abort_receipt.as_str()) && r.success
            ) {
                saw_abort_ack = true;
            }
            if matches!(
                &envelope.kind,
                AgentEvent::Session(SessionEvent::AgentSettled)
            ) {
                saw_settled = true;
            }
            if let AgentEvent::Session(session_event) = &envelope.kind {
                ui_oracle
                    .record_session_event(session_event)
                    .expect("abort event satisfies UI oracle");
            }
        }
        if !(saw_abort_ack && saw_settled) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    assert!(
        saw_abort_ack && saw_settled,
        "timed out waiting for abort ack ({saw_abort_ack}) and settled ({saw_settled})"
    );
    send_and_collect(&mut host, &mut ui_oracle, "second-real");

    let head = setting_response(
        &mut host,
        SessionIntent::ReadHistory {
            anchor: HistoryAnchor::Head,
        },
    );
    let ResponsePayload::History(Some(batch)) = head.payload else {
        panic!("expected history batch");
    };
    ui_oracle
        .record_history_batch(batch, HistoryApplyMode::Full)
        .expect("full history filters synthetic harness/meta user rows");

    let visible_users: Vec<String> = ui_oracle
        .conversation()
        .timeline
        .iter()
        .filter_map(|item| match item {
            TimelineItem::Message(msg) | TimelineItem::HistoryMessage(msg)
                if msg.role == MessageRole::User =>
            {
                Some(msg.plain_text())
            }
            _ => None,
        })
        .collect();
    assert_eq!(visible_users, vec!["first-real", "second-real"]);
    assert!(
        host.stop(&SessionId::new(SESSION), Duration::from_secs(2))
            .is_terminal()
    );
}

#[test]
fn mid_turn_steer_writes_user_frame_without_duplicate_turn_start_and_reconciles_ui() {
    use morino_agent_protocol::verify::UiDeliveryOracle;
    use morino_domain::session::conversation::HistoryApplyMode;

    let fixture = Fixture::new("follow-up-send-now");
    let mut host = ClaudeHost::new(fixture.config.clone());
    let started = host.start(fixture.request()).expect("started");
    let mut proto_oracle = ProtocolTraceOracle::new(morino_claude::capabilities());
    let mut ui_oracle = UiDeliveryOracle::new();
    proto_oracle
        .record_start(&SessionId::new(SESSION), &started)
        .expect("valid start");

    let drain_envelopes = |host: &mut ClaudeHost,
                           predicate: &dyn Fn(&AgentEvent) -> bool,
                           label: &str| {
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        let mut envelopes = Vec::new();
        while std::time::Instant::now() < deadline {
            for envelope in host.poll() {
                let done = predicate(&envelope.kind);
                envelopes.push(envelope);
                if done {
                    return envelopes;
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("timed out waiting for {label}: {envelopes:#?}");
    };

    // Idle steering must be refused without starting a turn.
    let idle_steer_intent = SessionIntent::Prompt {
        text: "too early".into(),
        images: Vec::new(),
        delivery: PromptDelivery::Steer,
    };
    let idle_steer_receipt = host
        .send(&SessionId::new(SESSION), idle_steer_intent.clone())
        .expect("idle steer intent admitted");
    proto_oracle
        .record_intent(&idle_steer_intent, Ok(&idle_steer_receipt))
        .expect("idle steer intent recorded");
    let idle_steer_envelopes = drain_envelopes(
        &mut host,
        &|event| {
            matches!(event, AgentEvent::Response(response)
                if response.id.as_deref() == Some(idle_steer_receipt.as_str()))
        },
        "idle steer response",
    );
    let mut idle_steer = None;
    for envelope in &idle_steer_envelopes {
        proto_oracle
            .record_envelope(envelope)
            .expect("idle steer envelope satisfies protocol oracle");
        if let AgentEvent::Response(response) = &envelope.kind
            && response.id.as_deref() == Some(idle_steer_receipt.as_str())
        {
            idle_steer = Some(response.as_ref().clone());
        }
    }
    let idle_steer = idle_steer.expect("idle steer response");
    assert!(
        !idle_steer.success,
        "steering while idle must fail: {idle_steer:?}"
    );

    // Start turn 1 (held open until continue-turn-1 is created).
    let first_intent = SessionIntent::Prompt {
        text: "first".into(),
        images: Vec::new(),
        delivery: PromptDelivery::Now,
    };
    let first_receipt = host
        .send(&SessionId::new(SESSION), first_intent.clone())
        .expect("turn 1 admitted");
    proto_oracle
        .record_intent(&first_intent, Ok(&first_receipt))
        .expect("turn 1 recorded");
    let start_envelopes = drain_envelopes(
        &mut host,
        &|event| {
            matches!(
                event,
                AgentEvent::Session(SessionEvent::MessageEnd { message })
                    if message.role == MessageRole::Assistant
            )
        },
        "turn 1 assistant streamed",
    );
    let mut agent_starts = 0usize;
    let mut turn_starts = 0usize;
    for envelope in &start_envelopes {
        proto_oracle
            .record_envelope(envelope)
            .expect("turn 1 envelope satisfies protocol oracle");
        if let AgentEvent::Session(session_event) = &envelope.kind {
            if matches!(session_event, SessionEvent::AgentStart) {
                agent_starts += 1;
            }
            if matches!(session_event, SessionEvent::TurnStart) {
                turn_starts += 1;
            }
            ui_oracle
                .record_session_event(session_event)
                .expect("turn 1 event satisfies UI oracle");
        }
    }
    assert_eq!(agent_starts, 1);
    assert_eq!(turn_starts, 1);

    // Send mid-turn steer while turn 1 is active.
    let steer_intent = SessionIntent::Prompt {
        text: "redirect now".into(),
        images: Vec::new(),
        delivery: PromptDelivery::Steer,
    };
    let steer_receipt = host
        .send(&SessionId::new(SESSION), steer_intent.clone())
        .expect("steer admitted");
    proto_oracle
        .record_intent(&steer_intent, Ok(&steer_receipt))
        .expect("steer recorded");
    let steer_envelopes = drain_envelopes(
        &mut host,
        &|event| {
            matches!(
                event,
                AgentEvent::Session(SessionEvent::MessageEnd { message })
                    if message.role == MessageRole::Assistant
                        && message.plain_text().contains("steered:redirect now")
            )
        },
        "steered assistant response",
    );
    assert!(steer_envelopes.iter().any(|envelope| matches!(
        &envelope.kind,
        AgentEvent::Response(response)
            if response.id.as_deref() == Some(steer_receipt.as_str())
                && response.success
                && matches!(response.payload, ResponsePayload::Prompt { queued: false })
    )));
    for envelope in &steer_envelopes {
        proto_oracle
            .record_envelope(envelope)
            .expect("steer envelope satisfies protocol oracle");
        if let AgentEvent::Session(session_event) = &envelope.kind {
            assert!(
                !matches!(
                    session_event,
                    SessionEvent::AgentStart | SessionEvent::TurnStart
                ),
                "mid-turn steer must not emit duplicate AgentStart/TurnStart: {session_event:?}"
            );
            ui_oracle
                .record_session_event(session_event)
                .expect("steer event satisfies UI oracle");
        }
    }

    // Release turn 1 -> exactly one AgentSettled.
    std::fs::write(fixture.workspace.join("continue-turn-1"), "ok").expect("release turn 1");
    let settle_envelopes = drain_envelopes(
        &mut host,
        &|event| matches!(event, AgentEvent::Session(SessionEvent::AgentSettled)),
        "steered turn settled",
    );
    assert_eq!(
        settle_envelopes
            .iter()
            .filter(|envelope| matches!(
                envelope.kind,
                AgentEvent::Session(SessionEvent::AgentSettled)
            ))
            .count(),
        1
    );
    for envelope in &settle_envelopes {
        proto_oracle
            .record_envelope(envelope)
            .expect("settle envelope satisfies protocol oracle");
        if let AgentEvent::Session(session_event) = &envelope.kind {
            ui_oracle
                .record_session_event(session_event)
                .expect("settle event satisfies UI oracle");
        }
    }

    let head = setting_response(
        &mut host,
        SessionIntent::ReadHistory {
            anchor: HistoryAnchor::Head,
        },
    );
    let ResponsePayload::History(Some(batch)) = head.payload else {
        panic!("expected history batch");
    };
    ui_oracle
        .record_history_batch(batch, HistoryApplyMode::Full)
        .expect("full history reconciles steered turn cleanly");
    ui_oracle
        .assert_chronological_subsequence(&["first", "redirect now", "steered:redirect now"])
        .expect("steered messages stay in chronological order");
    assert!(
        host.stop(&SessionId::new(SESSION), Duration::from_secs(2))
            .is_terminal()
    );
}
