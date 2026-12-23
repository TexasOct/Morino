#![cfg(unix)]
//! Explicit installed-binary control. Not model-quality acceptance, not CI.
use std::time::{Duration, Instant};

use octarium_agent_protocol::{
    AgentEnvelope, AgentEvent, AgentLaunchRequest, AgentRuntimeHost, HistoryAnchor, ModelIdentity,
    RecordedSelection, ResponsePayload, SessionIntent, intent::PromptDelivery,
};
use octarium_claude::{ClaudeConfig, ClaudeHost};
use octarium_domain::{
    SessionId,
    session::{
        event::SessionEvent,
        message::MessageRole,
        subagents::{
            SubagentEvent, SubagentInspectionRequest, SubagentState,
            observation::{ControlDeliveryState, ObservationEvent, ObservationTarget},
        },
    },
};

fn wait(host: &mut ClaudeHost, done: impl Fn(&[AgentEvent]) -> bool) -> Vec<AgentEvent> {
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut events = Vec::new();
    loop {
        for AgentEnvelope { kind, .. } in host.poll() {
            events.push(kind);
        }
        if done(&events) {
            return events;
        }
        assert!(
            Instant::now() < deadline,
            "native event deadline: {events:#?}"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
#[ignore = "explicit installed Claude Code; consumes one short turn"]
fn installed_claude_streams_a_turn_and_reads_its_own_transcript() {
    let root = tempfile::tempdir().expect("root");
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    // Credentials and provider settings live in the ambient configuration home;
    // isolating it would test a login failure rather than this adapter.
    let config = ClaudeConfig::default().with_startup_timeout(Duration::from_secs(120));
    let mut host = ClaudeHost::new(config.clone());
    let local = SessionId::new_provisional();
    let request =
        AgentLaunchRequest::new(local.clone(), &workspace).with_selection(RecordedSelection {
            model: Some(ModelIdentity::new("claude", "haiku")),
            ..RecordedSelection::default()
        });
    let started = host.start(request).expect("installed claude starts");
    assert!(started.native.session_id.0.len() >= 8);

    let events = wait(&mut host, |events| {
        events
            .iter()
            .any(|event| matches!(event, AgentEvent::CommandsChanged(_)))
    });
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::CommandsChanged(inventory) if !inventory.commands.is_empty()
    )));

    let models = host
        .send(&local, SessionIntent::ReadModels)
        .expect("read models");
    let events = wait(&mut host, |events| {
        events.iter().any(|event| {
            matches!(event, AgentEvent::Response(response) if response.id.as_deref() == Some(models.as_str()))
        })
    });
    let model_count = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::Response(response) => match &response.payload {
                ResponsePayload::Models(Ok(models)) => Some(models.len()),
                _ => None,
            },
            _ => None,
        })
        .expect("model payload");
    assert!(model_count > 0);

    host.send(
        &local,
        SessionIntent::Prompt {
            text: "Reply with exactly: ok".into(),
            images: Vec::new(),
            delivery: PromptDelivery::Now,
        },
    )
    .expect("prompt accepted");
    let events = wait(&mut host, |events| {
        events
            .iter()
            .any(|event| matches!(event, AgentEvent::Session(SessionEvent::AgentSettled)))
    });
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::Session(SessionEvent::MessageEnd { message })
            if message.role == MessageRole::Assistant && !message.blocks.is_empty()
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::Session(SessionEvent::UsageUpdated(snapshot))
            if snapshot.last.output > 0
    )));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, AgentEvent::Diagnostic(_))),
        "a clean turn must not produce diagnostics: {events:#?}"
    );

    let history = host
        .send(
            &local,
            SessionIntent::ReadHistory {
                anchor: HistoryAnchor::Head,
            },
        )
        .expect("history accepted");
    let events = wait(&mut host, |events| {
        events.iter().any(|event| {
            matches!(event, AgentEvent::Response(response) if response.id.as_deref() == Some(history.as_str()))
        })
    });
    let entries = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::Response(response) => match &response.payload {
                ResponsePayload::History(Some(batch)) => Some(batch.entries.len()),
                _ => None,
            },
            _ => None,
        })
        .expect("history payload");
    assert!(
        entries >= 2,
        "native transcript has the user turn and reply"
    );

    let outcome = host.stop(&local, Duration::from_secs(10));
    assert!(outcome.is_terminal());
}

#[test]
#[ignore = "explicit installed Claude Code; consumes one short turn and asks for Bash"]
fn installed_claude_delegates_a_permission_request_to_its_host() {
    use octarium_domain::session::permission::{PermissionConsumer, PermissionDecision};

    let root = tempfile::tempdir().expect("root");
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let settings = root.path().join("settings.json");
    std::fs::write(
        &settings,
        r#"{"permissions":{"allow":[],"deny":[],"ask":["Bash"]}}"#,
    )
    .expect("settings");
    let config = ClaudeConfig::default()
        .with_startup_timeout(Duration::from_secs(120))
        .with_argument("--settings")
        .with_argument(&settings)
        .with_argument("--permission-mode")
        .with_argument("manual");
    let mut host = ClaudeHost::new(config);
    let consumer = PermissionConsumer::default();
    host.set_permission_consumer(consumer.clone());
    let _guard = consumer.acquire();
    let local = SessionId::new_provisional();
    host.start(
        AgentLaunchRequest::new(local.clone(), &workspace).with_selection(RecordedSelection {
            model: Some(ModelIdentity::new("claude", "haiku")),
            ..RecordedSelection::default()
        }),
    )
    .expect("installed claude starts");
    wait(&mut host, |events| {
        events
            .iter()
            .any(|event| matches!(event, AgentEvent::CommandsChanged(_)))
    });
    host.send(
        &local,
        SessionIntent::Prompt {
            text: "Use the Bash tool to run: echo permission-ok".into(),
            images: Vec::new(),
            delivery: PromptDelivery::Now,
        },
    )
    .expect("prompt accepted");
    let events = wait(&mut host, |events| {
        events
            .iter()
            .any(|event| matches!(event, AgentEvent::PermissionRequested(_)))
    });
    let request = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::PermissionRequested(request) => Some(request.clone()),
            _ => None,
        })
        .expect("permission request");
    host.send(
        &local,
        SessionIntent::DecidePermission {
            request: request.id,
            decision: PermissionDecision::Select("allow".into()),
        },
    )
    .expect("decision accepted");
    let events = wait(&mut host, |events| {
        events
            .iter()
            .any(|event| matches!(event, AgentEvent::Session(SessionEvent::ToolEnd { .. })))
    });
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::Session(SessionEvent::ToolEnd {
                is_error: false,
                ..
            })
        )),
        "allowed tool must not fail: {events:#?}"
    );
    host.stop(&local, Duration::from_secs(10));
}

#[test]
#[ignore = "explicit installed Claude Code; one short subagent turn"]
fn installed_claude_publishes_a_native_subagent_snapshot_and_its_child_transcript() {
    let root = tempfile::tempdir().expect("root");
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    std::fs::write(workspace.join("a.txt"), "a").expect("fixture file");
    let config = ClaudeConfig::default().with_startup_timeout(Duration::from_secs(120));
    let mut host = ClaudeHost::new(config);
    let local = SessionId::new_provisional();
    let started = host
        .start(
            AgentLaunchRequest::new(local.clone(), &workspace).with_selection(RecordedSelection {
                model: Some(ModelIdentity::new("claude", "haiku")),
                ..RecordedSelection::default()
            }),
        )
        .expect("installed claude starts");
    wait(&mut host, |events| {
        events
            .iter()
            .any(|event| matches!(event, AgentEvent::CommandsChanged(_)))
    });
    host.send(
        &local,
        SessionIntent::Prompt {
            text: "Use the Agent tool exactly once with subagent_type Explore and description 'probe' \
                   and prompt 'List the file names in the current directory'. Then reply with the single word done."
                .into(),
            images: Vec::new(),
            delivery: PromptDelivery::Now,
        },
    )
    .expect("prompt accepted");
    let events = wait(&mut host, |events| {
        events
            .iter()
            .any(|event| matches!(event, AgentEvent::Session(SessionEvent::AgentSettled)))
    });
    let snapshot = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::Session(SessionEvent::Subagents(SubagentEvent::Observation(
                ObservationEvent::Snapshot(Some(snapshot)),
            ))) => Some(snapshot.clone()),
            _ => None,
        })
        .next_back()
        .expect("native subagent snapshot");
    let node = snapshot
        .roots
        .first()
        .expect("one observed subagent")
        .clone();
    assert!(!node.identity.run_id.is_empty());
    assert_eq!(
        node.identity.owner_session_uuid,
        started.native.session_id.0
    );
    assert!(
        matches!(node.state, SubagentState::Complete | SubagentState::Running),
        "unexpected subagent state: {:?}",
        node.state
    );
    assert!(node.activity.is_some());

    // Refresh reads native files only and stays explicit about completeness.
    {
        let port = host.subagents().expect("observation port");
        port.refresh(&local).expect("refresh");
    }
    let events = wait(&mut host, |events| {
        events.iter().any(|event| {
            matches!(
                event,
                AgentEvent::Session(SessionEvent::Subagents(SubagentEvent::Observation(
                    ObservationEvent::Snapshot(Some(_))
                )))
            )
        })
    });
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::Session(SessionEvent::Subagents(SubagentEvent::Observation(
            ObservationEvent::Snapshot(Some(snapshot))
        ))) if !snapshot.coverage.complete
    )));

    let target = ObservationTarget {
        identity: node.identity.clone(),
        epoch: snapshot.epoch.clone(),
    };
    let request = octarium_claude::new_subagent_inspection(target, 50).expect("request");
    let expected = request.request_id.clone();
    {
        let port = host.subagents().expect("observation port");
        port.inspect(&local, SubagentInspectionRequest::Observation(request))
            .expect("inspection");
    }
    let events = wait(&mut host, |events| {
        events.iter().any(|event| {
            matches!(
                event,
                AgentEvent::Session(SessionEvent::Subagents(SubagentEvent::Observation(
                    ObservationEvent::Inspection(Some(_))
                )))
            )
        })
    });
    let inspection = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::Session(SessionEvent::Subagents(SubagentEvent::Observation(
                ObservationEvent::Inspection(Some(inspection)),
            ))) => Some(inspection.clone()),
            _ => None,
        })
        .expect("inspection reply");
    assert_eq!(inspection.reply.request_id, expected);
    assert_eq!(inspection.reply.target.identity, node.identity);
    assert!(
        inspection.reply.error.is_none(),
        "inspection failed: {:?}",
        inspection.reply.error
    );
    assert!(!inspection.reply.messages.is_empty());
    assert!(inspection.reply.history.is_some());
    assert!(inspection.history.is_some());
    host.stop(&local, Duration::from_secs(10));
}

#[test]
#[ignore = "explicit installed Claude Code; one short subagent turn and a steered tool boundary"]
fn installed_claude_delivers_a_steer_at_the_childs_tool_boundary() {
    let root = tempfile::tempdir().expect("root");
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    std::fs::write(workspace.join("a.txt"), "a").expect("fixture file");
    let config = ClaudeConfig::default().with_startup_timeout(Duration::from_secs(120));
    let mut host = ClaudeHost::new(config);
    let local = SessionId::new_provisional();
    let started = host
        .start(
            AgentLaunchRequest::new(local.clone(), &workspace).with_selection(RecordedSelection {
                model: Some(ModelIdentity::new("claude", "haiku")),
                ..RecordedSelection::default()
            }),
        )
        .expect("installed claude starts");
    host.send(
        &local,
        SessionIntent::Prompt {
            text:
                "Use the Agent tool exactly once with subagent_type Explore, description 'probe', \
                   prompt 'Run the bash command: ls -1. Then reply with one word.' \
                   Then reply done."
                    .into(),
            images: Vec::new(),
            delivery: PromptDelivery::Now,
        },
    )
    .expect("prompt accepted");
    // Wait for the native task identity before the child reaches its first tool.
    let events = wait(&mut host, |events| {
        events.iter().any(|event| {
            matches!(
                event,
                AgentEvent::Session(SessionEvent::Subagents(SubagentEvent::Observation(
                    ObservationEvent::Snapshot(Some(snapshot))
                ))) if snapshot.roots.iter().any(|node| node.mode.is_some())
            )
        })
    });
    let snapshot = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::Session(SessionEvent::Subagents(SubagentEvent::Observation(
                ObservationEvent::Snapshot(Some(snapshot)),
            ))) => Some(snapshot.clone()),
            _ => None,
        })
        .next_back()
        .expect("native subagent snapshot");
    let node = snapshot.roots[0].clone();
    assert_eq!(
        node.controls.as_ref().map(|controls| controls.steer),
        Some(true),
        "the steering callback is registered"
    );
    let target = ObservationTarget {
        identity: node.identity.clone(),
        epoch: snapshot.epoch.clone(),
    };
    let request = octarium_claude::new_subagent_steering(
        target,
        "Before running that command, also print the word steered.".into(),
    )
    .expect("steering request");
    let expected = request.request_id.clone();
    {
        let port = host.subagents().expect("observation port");
        port.steer(&local, request).expect("steer accepted");
    }
    let events = wait(&mut host, |events| {
        events.iter().any(|event| {
            matches!(
                event,
                AgentEvent::Session(SessionEvent::Subagents(SubagentEvent::Observation(
                    ObservationEvent::Control(Some(receipt))
                ))) if receipt.state != ControlDeliveryState::Queued
            )
        })
    });
    let receipt = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::Session(SessionEvent::Subagents(SubagentEvent::Observation(
                ObservationEvent::Control(Some(receipt)),
            ))) if receipt.request_id == expected
                && receipt.state != ControlDeliveryState::Queued =>
            {
                Some(receipt.clone())
            }
            _ => None,
        })
        .next_back()
        .expect("non-queued control receipt");
    assert_eq!(
        receipt.state,
        ControlDeliveryState::Delivered,
        "receipt: {receipt:?}"
    );
    assert_eq!(
        receipt.target.identity.owner_session_uuid,
        started.native.session_id.0
    );
    host.stop(&local, Duration::from_secs(10));
}
