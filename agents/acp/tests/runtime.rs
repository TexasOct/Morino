use morino_acp::agent::AutoApproveSpec;
use morino_domain::{
    ConversationState, SessionId,
    session::{
        PromptImage,
        activity::ActivityState,
        conversation::ConversationPhase,
        event::SessionEvent,
        history::SessionEntryKind,
        message::{ContentBlock, MessageDelta, MessageRole},
        permission::PermissionConsumer,
        settings::SessionOptionChange,
    },
};
#[path = "runtime/capacity.rs"]
mod capacity;
#[path = "runtime/isolation.rs"]
mod isolation;

use std::{
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

#[path = "support/registration.rs"]
mod agent;
use agent_client_protocol::AcpAgentConfig;
use morino_agent_protocol::{
    AgentCommandError, AgentDiagnostic, AgentEnvelope, AgentEvent, AgentKey, AgentLaunchRequest,
    AgentResponse, AgentRuntimeHost, AgentStartError, AgentStatus, Capability, HistoryAnchor,
    ModelIdentity, NativeSessionRef, PromptDelivery, Receipt, RecordedSelection, ResponsePayload,
    SessionIntent, SessionOperation, SessionRecoverySupport, SessionSelection, SettingsDiscovery,
    ThinkingLevel,
};

fn config(mode: &str) -> AcpAgentConfig {
    AcpAgentConfig::new("python3").args([
        format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR")),
        mode.into(),
    ])
}
fn pump(
    host: &mut dyn AgentRuntimeHost,
    wake: &mpsc::Receiver<()>,
    mut done: impl FnMut(&[AgentEnvelope]) -> bool,
) -> Vec<AgentEnvelope> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut events = Vec::new();
    loop {
        events.extend(host.poll());
        if done(&events) {
            return events;
        }
        assert!(
            Instant::now() < deadline,
            "runtime event deadline: {events:?}"
        );
        let _ = wake.recv_timeout(Duration::from_millis(100));
    }
}

#[test]
fn registration_bootstrap_prompt_history_and_physical_stop_share_the_runtime_port() {
    let directory = tempfile::tempdir().unwrap();
    let registration = agent::registration(config("complete"));
    assert_eq!(registration.key(), AgentKey::new("codex-acp"));
    assert_eq!(
        registration.profile.identity().display_name,
        agent::DISPLAY_NAME
    );
    assert!(
        registration
            .profile
            .capabilities()
            .supports(Capability::SavedHistory)
    );
    assert!(
        registration
            .profile
            .capabilities()
            .supports(Capability::ModelSwitch)
    );
    assert!(
        registration
            .profile
            .capabilities()
            .supports(Capability::ThinkingLevels)
    );
    for capability in [
        Capability::QueueFollowUp,
        Capability::QueueControl,
        Capability::QueueResume,
    ] {
        assert!(registration.profile.capabilities().supports(capability));
    }
    assert!(
        !registration
            .profile
            .capabilities()
            .supports(Capability::QueueSteering)
    );
    assert_eq!(
        registration.profile.settings_discovery(),
        SettingsDiscovery::Session
    );
    assert!(
        registration
            .catalog
            .as_ref()
            .unwrap()
            .model_catalog(directory.path())
            .unwrap()
            .models
            .is_empty()
    );
    let mut host = registration.factory.host();
    let local = SessionId::new("local-acp-session");
    let (tx, rx) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let started = host
        .start(AgentLaunchRequest::new(local.clone(), directory.path()))
        .unwrap();
    assert_ne!(started.native.session_id, local);
    assert!(
        matches!(started.native.locator, NativeSessionRef::Opaque { ref namespace, .. } if namespace == agent::KEY)
    );
    let selection = host.send(&local, SessionIntent::ReadSelection).unwrap();
    let history = host
        .send(
            &local,
            SessionIntent::ReadHistory {
                anchor: HistoryAnchor::Head,
            },
        )
        .unwrap();
    let models = host.send(&local, SessionIntent::ReadModels).unwrap();
    let commands = host.send(&local, SessionIntent::DiscoverCommands).unwrap();
    let bootstrap = host.poll();
    for id in [selection, history, models] {
        assert!(bootstrap.iter().any(|e| matches!(&e.kind, AgentEvent::Response(r) if r.id.as_deref() == Some(id.as_str()) && r.success)));
    }
    let response = response_for(&bootstrap, &commands);
    assert!(!response.success);
    assert!(
        matches!(response.payload, ResponsePayload::Commands(Err(_))),
        "unobserved commands are not an authoritative empty list"
    );
    let receipt = host
        .send(
            &local,
            SessionIntent::Prompt {
                text: "fixture prompt".into(),
                images: vec![],
                delivery: PromptDelivery::Now,
            },
        )
        .unwrap();
    let events = pump(host.as_mut(), &rx, |events| {
        events
            .iter()
            .any(|e| matches!(e.kind, AgentEvent::Session(SessionEvent::AgentSettled)))
    });
    let mut state = ConversationState::default();
    for event in &events {
        assert_eq!(event.session_id, local);
        assert_eq!(event.generation, started.generation);
        if let AgentEvent::Session(event) = &event.kind {
            state.apply(event.clone());
        }
    }
    assert_eq!(state.phase, ConversationPhase::Settled);
    assert!(
        state
            .activities
            .values()
            .any(|a| a.state == ActivityState::Succeeded)
    );
    assert_eq!(events.iter().filter(|e| matches!(&e.kind, AgentEvent::Response(r) if r.id.as_deref() == Some(receipt.as_str()))).count(), 1);
    let history = host
        .send(
            &local,
            SessionIntent::ReadHistory {
                anchor: HistoryAnchor::Head,
            },
        )
        .unwrap();
    assert!(host.poll().iter().any(|e| matches!(&e.kind, AgentEvent::Response(r) if r.id.as_deref() == Some(history.as_str()) && matches!(&r.payload, ResponsePayload::History(Some(batch)) if !batch.entries.is_empty() && batch.leaf_id.is_some()))));
    assert!(host.stop(&local, Duration::from_secs(3)).is_terminal());
    let terminal = host.poll();
    assert_eq!(
        terminal
            .iter()
            .filter(|e| matches!(e.kind, AgentEvent::Exited { .. }))
            .count(),
        1
    );
    assert_eq!(host.status(&local), AgentStatus::NotRunning);
    assert!(host.poll().is_empty());
    assert!(matches!(
        host.start(AgentLaunchRequest::new(local.clone(), directory.path())),
        Err(AgentStartError::InvalidResume { .. })
    ));
}

fn response_for(events: &[AgentEnvelope], receipt: &Receipt) -> AgentResponse {
    let responses: Vec<_> = events
        .iter()
        .filter_map(|event| match &event.kind {
            AgentEvent::Response(response) if response.id.as_deref() == Some(receipt.as_str()) => {
                Some(response.as_ref().clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(responses.len(), 1, "one completion per receipt");
    responses.into_iter().next().unwrap()
}

#[test]
fn command_discovery_distinguishes_unknown_from_an_observed_empty_replacement() {
    for mode in ["complete", "commands-live"] {
        let directory = tempfile::tempdir().unwrap();
        let mut host = agent::registration(config(mode)).factory.host();
        let local = SessionId::new(mode);
        let (tx, rx) = mpsc::channel();
        host.set_event_ready_wake(Some(Arc::new(move || {
            let _ = tx.send(());
        })));
        host.start(AgentLaunchRequest::new(local.clone(), directory.path()))
            .unwrap();
        let read = host.send(&local, SessionIntent::DiscoverCommands).unwrap();
        let events = host.poll();
        let response = response_for(&events, &read);
        if mode == "complete" {
            assert!(!response.success);
            assert!(matches!(
                response.payload,
                ResponsePayload::Commands(Err(_))
            ));
            assert!(
                !events
                    .iter()
                    .any(|event| matches!(event.kind, AgentEvent::CommandsChanged(_)))
            );
        } else {
            assert!(response.success);
            assert!(
                matches!(response.payload, ResponsePayload::Commands(Ok(inventory))
                if inventory.revision == Some(1) && inventory.commands.len() == 1 && inventory.commands[0].name == "review")
            );
            let prompt = host
                .send(
                    &local,
                    SessionIntent::Prompt {
                        text: "withdraw commands".into(),
                        images: Vec::new(),
                        delivery: PromptDelivery::Now,
                    },
                )
                .unwrap();
            let events = pump(host.as_mut(), &rx, |events| {
                events.iter().any(|event| {
                    matches!(event.kind, AgentEvent::Session(SessionEvent::AgentSettled))
                })
            });
            assert!(response_for(&events, &prompt).success);
            assert!(events.iter().any(
                |event| matches!(&event.kind, AgentEvent::CommandsChanged(inventory)
                if inventory.revision == Some(2) && inventory.commands.is_empty())
            ));
            let read = host.send(&local, SessionIntent::DiscoverCommands).unwrap();
            assert!(
                matches!(response_for(&host.poll(), &read).payload, ResponsePayload::Commands(Ok(inventory))
                if inventory.revision == Some(2) && inventory.commands.is_empty())
            );
        }
        assert!(host.stop(&local, Duration::from_secs(3)).is_terminal());
    }
}

#[test]
fn explicit_agent_targets_translate_only_the_wire_and_retire_with_the_inventory() {
    let directory = tempfile::tempdir().unwrap();
    let mut host = agent::registration(config("command-targets"))
        .factory
        .host();
    let local = SessionId::new("target-custody");
    let (tx, rx) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    host.start(AgentLaunchRequest::new(local.clone(), directory.path()))
        .unwrap();
    let original = "/agent:new\t  中文\nargument";
    let prompt = |text: String, images| SessionIntent::Prompt {
        text,
        images,
        delivery: PromptDelivery::Now,
    };
    for invalid in [
        "/app:new",
        "/agent:missing",
        "/agent:",
        "newer text\n\n/agent:new",
    ] {
        assert!(
            host.send(&local, prompt(invalid.into(), Vec::new()))
                .is_err()
        );
    }
    // Native spelling is shorter. Original projection validation must precede
    // native admission; otherwise this would send a command and then fail locally.
    assert!(
        host.send(
            &local,
            prompt(
                format!("/agent:new {}", "x".repeat(16 * 1024 * 1024 - 37)),
                Vec::new()
            )
        )
        .is_err()
    );
    let image = PromptImage {
        mime_type: "image/png".into(),
        data: "YQ==".into(),
        display_name: Some("kept.png".into()),
    };
    let accepted = host
        .send(&local, prompt(original.into(), vec![image]))
        .unwrap();
    let events = pump(host.as_mut(), &rx, |events| {
        events
            .iter()
            .any(|event| matches!(event.kind, AgentEvent::Session(SessionEvent::AgentSettled)))
    });
    assert!(response_for(&events, &accepted).success);
    let user = events
        .iter()
        .find_map(|event| match &event.kind {
            AgentEvent::Session(SessionEvent::EntryAppended { entry }) => match &entry.kind {
                SessionEntryKind::Message(message) if message.role == MessageRole::User => {
                    Some(message)
                }
                _ => None,
            },
            _ => None,
        })
        .unwrap();
    assert!(matches!(&user.blocks[0], ContentBlock::Text(text) if text == original));
    assert_eq!(user.blocks.len(), 2);
    assert!(events.iter().any(|event| matches!(&event.kind, AgentEvent::CommandsChanged(inventory) if inventory.commands.is_empty())));
    assert!(
        host.send(&local, prompt(original.into(), Vec::new()))
            .is_err(),
        "withdrawn commands cannot be replayed"
    );
    assert!(host.stop(&local, Duration::from_secs(3)).is_terminal());
}

#[test]
fn discovered_configuration_controls_use_real_receipts_and_opaque_choices() {
    let directory = tempfile::tempdir().unwrap();
    let mut host = agent::registration(config("config-settings"))
        .factory
        .host();
    let local = SessionId::new("controls");
    let (tx, rx) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    host.start(AgentLaunchRequest::new(local.clone(), directory.path()))
        .unwrap();
    let read = host.send(&local, SessionIntent::ReadSelection).unwrap();
    let response = response_for(&host.poll(), &read);
    let ResponsePayload::Selection(Ok(selection)) = response.payload else {
        panic!("selection missing")
    };
    assert_eq!(selection.model.unwrap().id, "model-b");
    let facts = selection.settings.unwrap();
    assert_eq!(facts.models.len(), 2);
    assert_eq!(facts.thinking_levels[0].as_str(), "quick");
    assert!(!facts.can_resolve_uncertainty);
    assert!(matches!(
        host.send(
            &local,
            SessionIntent::SetModel {
                model: ModelIdentity::new("wrong-namespace", "model-a"),
            }
        ),
        Err(AgentCommandError::InvalidCommand)
    ));
    let changed = host
        .send(
            &local,
            SessionIntent::SetModel {
                model: ModelIdentity::new(agent::KEY, "model-a"),
            },
        )
        .unwrap();
    let events = pump(host.as_mut(), &rx, |events| {
        events.iter().any(|event| matches!(
        &event.kind, AgentEvent::Response(response) if response.id.as_deref() == Some(changed.as_str())
    ))
    });
    assert!(
        matches!(response_for(&events, &changed).payload, ResponsePayload::Model(Ok(model)) if model.id == "model-a")
    );
    assert!(events.iter().any(|event| matches!(&event.kind,
        AgentEvent::SelectionChanged(selection) if selection.thinking_level.as_ref().unwrap().as_str() == "balanced"
    )));
    assert!(matches!(
        host.send(
            &local,
            SessionIntent::SetThinking {
                level: ThinkingLevel::from("quick".to_string())
            }
        ),
        Err(AgentCommandError::InvalidCommand)
    ));
    let changed = host
        .send(
            &local,
            SessionIntent::SetThinking {
                level: ThinkingLevel::from("deep".to_string()),
            },
        )
        .unwrap();
    let events = pump(host.as_mut(), &rx, |events| {
        events.iter().any(|event| matches!(
        &event.kind, AgentEvent::Response(response) if response.id.as_deref() == Some(changed.as_str())
    ))
    });
    assert!(response_for(&events, &changed).success);
    let read = host.send(&local, SessionIntent::ReadSelection).unwrap();
    let ResponsePayload::Selection(Ok(selection)) = response_for(&host.poll(), &read).payload
    else {
        panic!("selection missing")
    };
    assert_eq!(selection.thinking_level.unwrap().as_str(), "deep");
    let read = host.send(&local, SessionIntent::DiscoverCommands).unwrap();
    assert!(matches!(response_for(&host.poll(), &read).payload,
        ResponsePayload::Commands(Ok(commands)) if commands.commands.iter().any(|command| command.name == "review")
    ));
    assert!(host.stop(&local, Duration::from_secs(3)).is_terminal());
}

#[test]
fn additional_options_and_legacy_modes_complete_only_the_original_remote_receipt() {
    for (mode, changes) in [
        (
            "options",
            vec![("config:approval-key", "auto"), ("config:fast-key", "true")],
        ),
        ("legacy-mode", vec![("mode", "auto")]),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let mut host = agent::registration(config(mode)).factory.host();
        let local = SessionId::new(mode);
        let (tx, rx) = mpsc::channel();
        host.set_event_ready_wake(Some(Arc::new(move || {
            let _ = tx.send(());
        })));
        host.start(AgentLaunchRequest::new(local.clone(), directory.path()))
            .unwrap();
        let read = host.send(&local, SessionIntent::ReadSelection).unwrap();
        let ResponsePayload::Selection(Ok(selection)) = response_for(&host.poll(), &read).payload
        else {
            panic!("selection missing")
        };
        let mut revision = selection.settings.unwrap().revision;
        assert!(matches!(
            host.send(
                &local,
                SessionIntent::SetOption(SessionOptionChange::new("invented", "auto"))
            ),
            Err(AgentCommandError::InvalidCommand)
        ));
        for (id, value) in changes {
            let changed = host
                .send(
                    &local,
                    SessionIntent::SetOption(SessionOptionChange::new(id, value)),
                )
                .unwrap();
            let events = pump(host.as_mut(), &rx, |events| {
                events.iter().any(|event| matches!(
                &event.kind, AgentEvent::Response(response) if response.id.as_deref() == Some(changed.as_str())
            ))
            });
            let response = response_for(&events, &changed);
            assert!(response.success, "{response:?}");
            assert_eq!(response.command, Some(SessionOperation::SetOption));
            let read = host.send(&local, SessionIntent::ReadSelection).unwrap();
            let ResponsePayload::Selection(Ok(selection)) =
                response_for(&host.poll(), &read).payload
            else {
                panic!("selection missing")
            };
            let facts = selection.settings.unwrap();
            assert!(facts.revision > revision);
            revision = facts.revision;
            assert!(
                facts
                    .options
                    .iter()
                    .any(|option| option.id == id && option.current == value)
            );
        }
        assert!(host.stop(&local, Duration::from_secs(3)).is_terminal());
    }
    for (mode, unknown) in [
        ("legacy-mode-refuse", false),
        ("legacy-mode-disconnect", true),
        ("legacy-mode-missing", true),
        ("legacy-mode-conflict", true),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let mut host = agent::registration(config(mode)).factory.host();
        let local = SessionId::new(mode);
        let (tx, rx) = mpsc::channel();
        host.set_event_ready_wake(Some(Arc::new(move || {
            let _ = tx.send(());
        })));
        host.start(AgentLaunchRequest::new(local.clone(), directory.path()))
            .unwrap();
        let changed = host
            .send(
                &local,
                SessionIntent::SetOption(SessionOptionChange::new("mode", "auto")),
            )
            .unwrap();
        let events = pump(host.as_mut(), &rx, |events| {
            events.iter().any(|event| matches!(
            &event.kind, AgentEvent::Response(response) if response.id.as_deref() == Some(changed.as_str())
        ))
        });
        let response = response_for(&events, &changed);
        assert!(!response.success);
        assert_eq!(
            matches!(response.payload, ResponsePayload::UnknownOutcome),
            unknown
        );
        if mode != "legacy-mode-disconnect" {
            let read = host.send(&local, SessionIntent::ReadSelection).unwrap();
            let ResponsePayload::Selection(Ok(selection)) =
                response_for(&host.poll(), &read).payload
            else {
                panic!("selection missing")
            };
            assert_eq!(
                selection.settings.unwrap().options[0].current,
                "safe",
                "an empty ack must not overwrite observed mode"
            );
        }
        host.stop(&local, Duration::from_secs(3));
    }
}

#[test]
fn configuration_refusal_and_uncertain_effect_are_not_equivalent() {
    for (mode, unknown) in [
        ("config-refuse", false),
        ("config-internal", true),
        ("config-disconnect", true),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let mut host = agent::registration(config(mode)).factory.host();
        let local = SessionId::new(mode);
        let (tx, rx) = mpsc::channel();
        host.set_event_ready_wake(Some(Arc::new(move || {
            let _ = tx.send(());
        })));
        host.start(AgentLaunchRequest::new(local.clone(), directory.path()))
            .unwrap();
        let changed = host
            .send(
                &local,
                SessionIntent::SetModel {
                    model: ModelIdentity::new(agent::KEY, "model-a"),
                },
            )
            .unwrap();
        let events = pump(host.as_mut(), &rx, |events| {
            events.iter().any(|event| matches!(
            &event.kind, AgentEvent::Response(response) if response.id.as_deref() == Some(changed.as_str())
        ))
        });
        let response = response_for(&events, &changed);
        assert!(!response.success);
        assert_eq!(
            matches!(response.payload, ResponsePayload::UnknownOutcome),
            unknown
        );
        host.stop(&local, Duration::from_secs(3));
    }
}

#[test]
fn invalid_native_locator_is_refused_before_launching() {
    let directory = tempfile::tempdir().unwrap();
    let mut host = agent::registration(AcpAgentConfig::new("nonexistent-acp-test-command"))
        .factory
        .host();
    let local = SessionId::new("local");
    assert!(matches!(
        host.start(
            AgentLaunchRequest::new(local.clone(), directory.path())
                .resuming(NativeSessionRef::opaque(agent::KEY, "remote"))
        ),
        Err(AgentStartError::InvalidResume { .. })
    ));
    assert_eq!(host.status(&local), AgentStatus::NotRunning);
}

#[test]
fn session_free_catalog_reads_what_acp_only_names_at_session_new() {
    let project = tempfile::tempdir().unwrap();
    let catalog = agent::registration(config("config-settings"))
        .catalog
        .unwrap();
    let first = catalog.model_catalog(project.path()).unwrap();
    assert_eq!(
        first
            .models
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>(),
        ["model-a", "model-b"],
        "the probe reads the option list the agent publishes at session/new"
    );
    assert!(
        first
            .models
            .iter()
            .all(|model| model.provider == agent::KEY),
        "every model keeps the product's own namespace"
    );
    // ACP scopes thinking levels to the selected model, so the probe switches to
    // each advertised model and records only that model's own list.
    // Fast ACP agents return per-model thinking enrichment on the very first read.
    assert_eq!(
        first
            .capabilities
            .iter()
            .find(|capability| capability.model.id == "model-a")
            .map(|capability| {
                capability
                    .levels
                    .iter()
                    .map(ThinkingLevel::as_str)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default(),
        ["balanced", "deep"],
        "fast probe enrichment completes before returning the initial catalog"
    );
    assert!(
        first.models.iter().all(|model| model.reasoning),
        "a model with an advertised list declares reasoning on the first read"
    );
    assert_eq!(
        catalog.cached_model_catalog(project.path()),
        Some(first.clone())
    );
    let mut enriched = first.clone();
    let deadline = Instant::now() + Duration::from_secs(3);
    while enriched
        .capabilities
        .iter()
        .find(|capability| capability.model.id == "model-a")
        .is_none_or(|capability| capability.levels.len() < 2)
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(10));
        enriched = catalog.model_catalog(project.path()).unwrap();
    }
    let levels = |model: &str| {
        enriched
            .capabilities
            .iter()
            .find(|capability| capability.model.id == model)
            .map(|capability| {
                capability
                    .levels
                    .iter()
                    .map(ThinkingLevel::as_str)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    assert_eq!(levels("model-a"), ["balanced", "deep"]);
    assert_eq!(levels("model-b"), ["quick"]);
    assert!(
        enriched.models.iter().all(|model| model.reasoning),
        "a model with an advertised list declares reasoning"
    );
    assert_eq!(
        first.default.model.as_ref().map(|m| m.id.as_str()),
        Some("model-b")
    );
    assert_eq!(
        first.default.thinking.as_ref().map(ThinkingLevel::as_str),
        Some("quick")
    );
    assert_eq!(catalog.model_catalog(project.path()).unwrap(), enriched);
    assert_eq!(
        std::fs::read_dir(project.path()).unwrap().count(),
        0,
        "the probe session runs in its own directory, never in the project"
    );
}

#[test]
fn catalog_publishes_base_controls_before_slow_thinking_enrichment() {
    let project = tempfile::tempdir().unwrap();
    let catalog = agent::registration(config("catalog-slow-enrich"))
        .catalog
        .unwrap();
    let started = Instant::now();
    let base = catalog.model_catalog(project.path()).unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "base options must not wait for every model's thinking probe: {:?}",
        started.elapsed()
    );
    assert_eq!(
        base.default.model.as_ref().map(|model| model.id.as_str()),
        Some("model-b")
    );
    assert!(
        catalog.cached_model_catalog(project.path()).is_none(),
        "incomplete slow enrichment must not be exposed as a cached complete catalog"
    );
    let current = base
        .capabilities
        .iter()
        .find(|capability| capability.model.id == "model-b")
        .unwrap();
    assert_eq!(current.levels, [ThinkingLevel::from("quick")]);
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut full = base;
    while full
        .capabilities
        .iter()
        .find(|capability| capability.model.id == "model-a")
        .is_none_or(|capability| capability.levels.len() < 2)
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(20));
        full = catalog.model_catalog(project.path()).unwrap();
    }
    let model_a = full
        .capabilities
        .iter()
        .find(|capability| capability.model.id == "model-a")
        .expect("enriched model-a");
    assert_eq!(
        model_a.levels,
        [ThinkingLevel::from("balanced"), ThinkingLevel::from("deep")]
    );
    assert_eq!(
        catalog.cached_model_catalog(project.path()),
        Some(full.clone())
    );
}

#[test]
fn catalog_thinking_probe_reads_config_option_update_notifications() {
    let project = tempfile::tempdir().unwrap();
    let catalog = agent::registration(config("catalog-notify-enrich"))
        .catalog
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut full = catalog.model_catalog(project.path()).unwrap();
    while full
        .capabilities
        .iter()
        .find(|capability| capability.model.id == "model-a")
        .is_none_or(|capability| capability.levels.len() < 2)
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(20));
        full = catalog.model_catalog(project.path()).unwrap();
    }
    let model_a = full
        .capabilities
        .iter()
        .find(|capability| capability.model.id == "model-a")
        .expect("enriched model-a via ConfigOptionUpdate");
    assert_eq!(
        model_a.levels,
        [ThinkingLevel::from("balanced"), ThinkingLevel::from("deep")]
    );
}

#[test]
fn catalog_exposes_permission_options_before_session_start() {
    let project = tempfile::tempdir().unwrap();
    let catalog = agent::registration(config("options-launch"))
        .catalog
        .unwrap();
    let catalog = catalog.model_catalog(project.path()).unwrap();
    let option = catalog
        .session_options
        .iter()
        .find(|option| option.id == "config:approval-key")
        .expect("ACP mode/permission option discovered before any session");
    assert_eq!(option.current, "safe");
    assert!(
        option
            .choices
            .iter()
            .any(|choice| choice.value == "auto" && choice.label == "Automatic")
    );
}

#[test]
fn explicit_permission_option_is_applied_before_the_first_prompt() {
    let directory = tempfile::tempdir().unwrap();
    let mut host = agent::registration(config("options-launch")).factory.host();
    let local = SessionId::new("local-acp-options-launch");
    let (tx, rx) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let selection = RecordedSelection {
        options: vec![SessionOptionChange::new("config:approval-key", "auto")],
        ..RecordedSelection::default()
    };
    host.start(AgentLaunchRequest::new(local.clone(), directory.path()).with_selection(selection))
        .expect("explicit permission option is applied before the first turn");
    let _ = host
        .send(
            &local,
            SessionIntent::Prompt {
                text: "fixture prompt".into(),
                images: vec![],
                delivery: PromptDelivery::Now,
            },
        )
        .unwrap();
    let events = pump(host.as_mut(), &rx, |events| {
        events
            .iter()
            .any(|event| matches!(&event.kind, AgentEvent::Session(SessionEvent::AgentSettled)))
    });
    assert!(
        !events.iter().any(|event| matches!(&event.kind, AgentEvent::Diagnostic(AgentDiagnostic::Advisory { code, .. }) if code == "acp_launch_selection_refused")),
        "an advertised permission option is applied, not refused: {events:?}"
    );
    assert!(host.stop(&local, Duration::from_secs(3)).is_terminal());
}

#[test]
fn launch_applies_permission_option_when_selected_model_drops_thinking() {
    let directory = tempfile::tempdir().unwrap();
    let mut host = agent::registration(config("launch-drops-thinking"))
        .factory
        .host();
    let local = SessionId::new("local-acp-model-drops-thinking");
    let (tx, rx) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let selection = RecordedSelection {
        model: Some(ModelIdentity::new(agent::KEY, "model-b")),
        thinking: Some(ThinkingLevel::Off),
        options: vec![SessionOptionChange::new("config:approval-key", "auto")],
        ..RecordedSelection::default()
    };
    host.start(AgentLaunchRequest::new(local.clone(), directory.path()).with_selection(selection))
        .expect("a model without thinking levels accepts the catalog's off default");
    let events = pump(host.as_mut(), &rx, |events| {
        events
            .iter()
            .any(|event| matches!(&event.kind, AgentEvent::SelectionChanged(_)))
    });
    assert!(
        !events.iter().any(|event| matches!(&event.kind, AgentEvent::Diagnostic(AgentDiagnostic::Advisory { code, .. }) if code == "acp_launch_selection_refused")),
        "the off thinking default is already current and must not be refused: {events:?}"
    );
    let receipt = host
        .send(
            &local,
            SessionIntent::Prompt {
                text: "fixture prompt".into(),
                images: vec![],
                delivery: PromptDelivery::Now,
            },
        )
        .unwrap();
    let events = pump(host.as_mut(), &rx, |events| {
        events.iter().any(|event| {
            matches!(&event.kind, AgentEvent::Session(SessionEvent::AgentSettled))
                && events.iter().any(|event| matches!(
                    &event.kind,
                    AgentEvent::Response(response) if response.id.as_deref() == Some(receipt.as_str())
                ))
        })
    });
    assert!(response_for(&events, &receipt).success);
    assert!(host.stop(&local, Duration::from_secs(3)).is_terminal());
}

#[test]
fn launch_applies_permission_option_after_a_refused_thinking_choice() {
    let directory = tempfile::tempdir().unwrap();
    let mut host = agent::registration(config("launch-drops-thinking"))
        .factory
        .host();
    let local = SessionId::new("local-acp-batched-launch");
    let (tx, rx) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let selection = RecordedSelection {
        model: Some(ModelIdentity::new(agent::KEY, "model-b")),
        thinking: Some(ThinkingLevel::from("deep")),
        options: vec![SessionOptionChange::new("config:approval-key", "auto")],
        ..RecordedSelection::default()
    };
    host.start(AgentLaunchRequest::new(local.clone(), directory.path()).with_selection(selection))
        .expect("a refused model-scoped choice cannot block explicit options");
    let events = pump(host.as_mut(), &rx, |events| {
        events.iter().any(|event| matches!(&event.kind, AgentEvent::Diagnostic(AgentDiagnostic::Advisory { code, .. }) if code == "acp_launch_selection_refused"))
    });
    assert!(
        events.iter().any(|event| matches!(&event.kind, AgentEvent::Diagnostic(AgentDiagnostic::Advisory { detail, .. }) if detail.contains("does not advertise this choice"))),
        "the unavailable thinking choice keeps its own advisory"
    );
    let receipt = host
        .send(
            &local,
            SessionIntent::Prompt {
                text: "fixture prompt".into(),
                images: vec![],
                delivery: PromptDelivery::Now,
            },
        )
        .unwrap();
    let events =
        pump(host.as_mut(), &rx, |events| {
            events.iter().any(|event| matches!(
            &event.kind,
            AgentEvent::Response(response) if response.id.as_deref() == Some(receipt.as_str())
        ))
        });
    assert!(response_for(&events, &receipt).success);
    assert!(host.stop(&local, Duration::from_secs(3)).is_terminal());
}

#[test]
fn launch_auto_approve_turbo_survives_a_model_without_thinking_levels() {
    let directory = tempfile::tempdir().unwrap();
    let product = agent::PRODUCT.with_auto_approve(
        AutoApproveSpec::new("turbo", "Turbo")
            .with_description("Run all commands without restrictions.")
            .with_companion_mode("auto")
            .with_restricted_modes(&["plan"]),
    );
    let mut host = agent::registration_with_product(config("auto-approve"), product)
        .factory
        .host();
    let local = SessionId::new("local-acp-launch-turbo");
    let (tx, rx) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let selection = RecordedSelection {
        model: Some(ModelIdentity::new(agent::KEY, "model-a")),
        thinking: Some(ThinkingLevel::Off),
        options: vec![SessionOptionChange::new("config:mode", "turbo")],
        ..RecordedSelection::default()
    };
    host.start(AgentLaunchRequest::new(local.clone(), directory.path()).with_selection(selection))
        .expect("turbo applies even when the chosen model advertises no thinking levels");
    let read = host.send(&local, SessionIntent::ReadSelection).unwrap();
    let events = pump(host.as_mut(), &rx, |events| {
        events.iter().any(|event| {
            matches!(
                &event.kind,
                AgentEvent::Response(response) if response.id.as_deref() == Some(read.as_str())
            )
        })
    });
    let ResponsePayload::Selection(Ok(selection)) = response_for(&events, &read).payload else {
        panic!("selection missing");
    };
    assert_eq!(
        selection
            .settings
            .unwrap()
            .options
            .into_iter()
            .find(|option| option.id == "config:mode")
            .map(|option| option.current),
        Some("turbo".into())
    );
    assert!(!events.iter().any(|event| matches!(&event.kind, AgentEvent::Diagnostic(AgentDiagnostic::Advisory { code, .. }) if code == "acp_launch_selection_refused")));
    assert!(host.stop(&local, Duration::from_secs(3)).is_terminal());
}

#[test]
fn launch_selection_applies_after_session_new_and_before_the_first_turn() {
    let directory = tempfile::tempdir().unwrap();
    let mut host = agent::registration(config("config-settings"))
        .factory
        .host();
    let local = SessionId::new("local-acp-selection");
    let (tx, rx) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let selection = RecordedSelection {
        model: Some(ModelIdentity::new(agent::KEY, "model-a")),
        thinking: Some(ThinkingLevel::from("deep")),
        ..RecordedSelection::default()
    };
    host.start(AgentLaunchRequest::new(local.clone(), directory.path()).with_selection(selection))
        .expect("a reviewed selection is applied, not refused");
    let events = pump(host.as_mut(), &rx, |events| {
        events.iter().any(|event| {
            matches!(&event.kind, AgentEvent::SelectionChanged(selection)
                if selection.model.as_ref().is_some_and(|model| model.id == "model-a")
                    && selection.thinking_level.as_ref().is_some_and(|level| level.as_str() == "deep"))
        })
    });
    assert!(
        !events.iter().any(|event| matches!(&event.kind, AgentEvent::Diagnostic(AgentDiagnostic::Advisory { code, .. }) if code == "acp_launch_selection_refused")),
        "an advertised choice is never refused: {events:?}"
    );
    let receipt = host
        .send(
            &local,
            SessionIntent::Prompt {
                text: "fixture prompt".into(),
                images: vec![],
                delivery: PromptDelivery::Now,
            },
        )
        .unwrap();
    let settled = pump(host.as_mut(), &rx, |events| {
        events.iter().any(|event| {
            matches!(&event.kind, AgentEvent::Response(response) if response.id.as_deref() == Some(receipt.as_str()))
        })
    });
    assert!(response_for(&settled, &receipt).success);
}

#[test]
fn launch_waits_for_the_selected_models_thinking_options() {
    let directory = tempfile::tempdir().unwrap();
    let mut host = agent::registration(config("config-launch-delayed"))
        .factory
        .host();
    let local = SessionId::new("local-acp-delayed-launch");
    let (tx, rx) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let selection = RecordedSelection {
        model: Some(ModelIdentity::new(agent::KEY, "model-b")),
        thinking: Some(ThinkingLevel::from("deep")),
        ..RecordedSelection::default()
    };
    host.start(AgentLaunchRequest::new(local.clone(), directory.path()).with_selection(selection))
        .unwrap();
    let prompt = || SessionIntent::Prompt {
        text: "fixture prompt".into(),
        images: vec![],
        delivery: PromptDelivery::Now,
    };
    let receipt = host.send(&local, prompt()).unwrap();
    let events = pump(host.as_mut(), &rx, |events| {
        events
            .iter()
            .any(|event| matches!(&event.kind, AgentEvent::Session(SessionEvent::AgentSettled)))
    });
    assert!(
        !events
            .iter()
            .any(|event| matches!(&event.kind, AgentEvent::Diagnostic(_)))
    );
    assert!(events.iter().any(|event| {
        matches!(&event.kind, AgentEvent::SelectionChanged(selection)
            if selection.model.as_ref().is_some_and(|model| model.id == "model-b")
                && selection.thinking_level.as_ref().is_some_and(|level| level.as_str() == "deep"))
    }));
    assert!(response_for(&events, &receipt).success);
}

#[test]
fn unadvertised_launch_selection_keeps_the_agents_own_choice() {
    let directory = tempfile::tempdir().unwrap();
    let mut host = agent::registration(config("complete")).factory.host();
    let local = SessionId::new("local-acp-unadvertised");
    let (tx, rx) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let selection = RecordedSelection {
        model: Some(ModelIdentity::new(agent::KEY, "unadvertised")),
        ..RecordedSelection::default()
    };
    host.start(AgentLaunchRequest::new(local.clone(), directory.path()).with_selection(selection))
        .unwrap();
    let events = pump(host.as_mut(), &rx, |events| {
        events.iter().any(|event| matches!(&event.kind, AgentEvent::Diagnostic(AgentDiagnostic::Advisory { code, .. }) if code == "acp_launch_selection_refused"))
    });
    assert!(
        !events.iter().any(|event| matches!(&event.kind, AgentEvent::SelectionChanged(selection) if selection.model.is_some())),
        "the agent keeps the choice it actually advertises"
    );
    assert!(matches!(host.status(&local), AgentStatus::Running { .. }));
}

#[test]
fn host_auto_approve_turbo_mode_exits_plan_and_bypasses_permission_prompts() {
    let directory = tempfile::tempdir().unwrap();
    let method_log = directory.path().join("methods.jsonl");
    let config = config("auto-approve").env(
        "MORINO_ACP_FIXTURE_METHOD_LOG",
        method_log.to_string_lossy(),
    );
    let product = agent::PRODUCT.with_auto_approve(
        AutoApproveSpec::new("turbo", "Turbo")
            .with_description("Run all commands without restrictions.")
            .with_companion_mode("auto")
            .with_restricted_modes(&["plan"]),
    );
    let mut host = agent::registration_with_product(config, product)
        .factory
        .host();
    let consumer = PermissionConsumer::default();
    host.set_permission_consumer(consumer.clone());
    let local = SessionId::new("local-acp-auto-approve");
    let (tx, rx) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    host.start(AgentLaunchRequest::new(local.clone(), directory.path()))
        .unwrap();

    // Initial selection exposes "turbo" appended to the normal Mode option.
    let read = host.send(&local, SessionIntent::ReadSelection).unwrap();
    let events = pump(host.as_mut(), &rx, |events| {
        events.iter().any(|event| {
            matches!(
                &event.kind,
                AgentEvent::Response(response) if response.id.as_deref() == Some(read.as_str())
            )
        })
    });
    let ResponsePayload::Selection(Ok(selection)) = response_for(&events, &read).payload else {
        panic!("selection missing");
    };
    let mode = selection
        .settings
        .unwrap()
        .options
        .into_iter()
        .find(|o| o.id == "config:mode")
        .unwrap();
    assert_eq!(mode.current, "plan");
    assert_eq!(
        mode.choices
            .iter()
            .map(|c| c.value.as_str())
            .collect::<Vec<_>>(),
        ["default", "auto", "plan", "turbo"]
    );

    // Enter Turbo from restricted "plan": transitions remote mode to "auto".
    let enter = host
        .send(
            &local,
            SessionIntent::SetOption(SessionOptionChange::new("config:mode", "turbo")),
        )
        .unwrap();
    let events = pump(host.as_mut(), &rx, |events| {
        events.iter().any(|event| {
            matches!(
                &event.kind,
                AgentEvent::Response(response) if response.id.as_deref() == Some(enter.as_str())
            )
        })
    });
    assert!(response_for(&events, &enter).success);
    assert!(events.iter().any(|event| matches!(
        &event.kind,
        AgentEvent::SelectionChanged(selection)
            if selection
                .settings
                .as_ref()
                .and_then(|s| s.options.iter().find(|o| o.id == "config:mode"))
                .is_some_and(|o| o.current == "turbo")
    )));

    // Switching model while in Turbo retains Turbo.
    let model = host
        .send(
            &local,
            SessionIntent::SetModel {
                model: ModelIdentity::new(agent::KEY, "model-a"),
            },
        )
        .unwrap();
    let events = pump(host.as_mut(), &rx, |events| {
        events.iter().any(|event| {
            matches!(
                &event.kind,
                AgentEvent::Response(response) if response.id.as_deref() == Some(model.as_str())
            )
        })
    });
    assert!(response_for(&events, &model).success);
    let read = host.send(&local, SessionIntent::ReadSelection).unwrap();
    let ResponsePayload::Selection(Ok(selection)) = response_for(&host.poll(), &read).payload
    else {
        panic!("selection missing");
    };
    assert_eq!(selection.settings.unwrap().options[0].current, "turbo");

    // Prompt runs in Turbo WITHOUT any PermissionConsumer or PermissionRequested.
    let prompt = host
        .send(
            &local,
            SessionIntent::Prompt {
                text: "run tool in turbo".into(),
                images: vec![],
                delivery: PromptDelivery::Now,
            },
        )
        .unwrap();
    let events = pump(host.as_mut(), &rx, |events| {
        events
            .iter()
            .any(|event| matches!(&event.kind, AgentEvent::Session(SessionEvent::AgentSettled)))
    });
    assert!(
        !events
            .iter()
            .any(|event| matches!(&event.kind, AgentEvent::PermissionRequested(_))),
        "turbo must auto-approve without emitting a permission prompt"
    );
    let mut state = ConversationState::default();
    for event in &events {
        if let AgentEvent::Session(session_event) = &event.kind {
            state.apply(session_event.clone());
        }
    }
    assert!(
        state
            .activities
            .values()
            .any(|activity| activity.state == ActivityState::Succeeded),
        "tool call completed after auto-approval"
    );
    let _ = prompt;

    // Exit Turbo to "auto" and acquire a PermissionConsumer guard: next prompt asks normally.
    let _guard = consumer.acquire();
    let exit = host
        .send(
            &local,
            SessionIntent::SetOption(SessionOptionChange::new("config:mode", "auto")),
        )
        .unwrap();
    let events = pump(host.as_mut(), &rx, |events| {
        events.iter().any(|event| {
            matches!(
                &event.kind,
                AgentEvent::Response(response) if response.id.as_deref() == Some(exit.as_str())
            )
        })
    });
    assert!(response_for(&events, &exit).success);

    let _prompt2 = host
        .send(
            &local,
            SessionIntent::Prompt {
                text: "ask after exiting turbo".into(),
                images: vec![],
                delivery: PromptDelivery::Now,
            },
        )
        .unwrap();
    let events = pump(host.as_mut(), &rx, |events| {
        events
            .iter()
            .any(|event| matches!(&event.kind, AgentEvent::PermissionRequested(_)))
    });
    assert!(
        events
            .iter()
            .any(|event| matches!(&event.kind, AgentEvent::PermissionRequested(_)))
    );

    // Switching to Turbo mid-turn immediately settles the already-pending
    // permission request and lets the running turn finish.
    let mid_turn_turbo = host
        .send(
            &local,
            SessionIntent::SetOption(SessionOptionChange::new("config:mode", "turbo")),
        )
        .unwrap();
    let events = pump(host.as_mut(), &rx, |events| {
        events
            .iter()
            .any(|event| matches!(&event.kind, AgentEvent::Session(SessionEvent::AgentSettled)))
    });
    assert!(
        events.iter().any(|event| matches!(
            &event.kind,
            AgentEvent::PermissionSettled {
                timed_out: false,
                ..
            }
        )),
        "switching to turbo mid-turn must settle pending permission prompt"
    );
    assert!(
        events.iter().any(|event| matches!(
            &event.kind,
            AgentEvent::Response(response) if response.id.as_deref() == Some(mid_turn_turbo.as_str()) && response.success
        )),
        "mid-turn turbo switch must succeed while turn completes"
    );

    assert!(host.stop(&local, Duration::from_secs(3)).is_terminal());

    let log = std::fs::read_to_string(&method_log).unwrap();
    assert!(
        log.contains("\"configId\": \"mode\", \"value\": \"auto\""),
        "entering turbo from plan must switch remote mode to companion auto: {log}"
    );
}

#[test]
fn acp_physical_exit_retains_stopping_status_and_cleanup_until_exited_is_polled() {
    let directory = tempfile::tempdir().unwrap();
    let mut host = agent::registration(config("disconnect")).factory.host();
    let (tx, rx) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let local = SessionId::new("acp-exit-window");
    let started = host
        .start(AgentLaunchRequest::new(local.clone(), directory.path()))
        .unwrap();

    host.send(
        &local,
        SessionIntent::Prompt {
            text: "trigger disconnect".into(),
            images: Vec::new(),
            delivery: PromptDelivery::Now,
        },
    )
    .unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    while !host.has_pending_exit(&local, started.generation) {
        assert!(
            Instant::now() < deadline,
            "ACP disconnect must expose pending exit before poll()"
        );
        let _ = rx.recv_timeout(Duration::from_millis(25));
    }

    assert_eq!(
        host.status(&local),
        AgentStatus::Stopping {
            generation: started.generation,
        }
    );
    assert!(
        host.has_pending_cleanup(),
        "unretired ACP Run must report has_pending_cleanup() == true until Exited is drained"
    );

    let terminal = pump(host.as_mut(), &rx, |events| {
        events
            .iter()
            .any(|event| matches!(event.kind, AgentEvent::Exited { .. }))
    });
    assert_eq!(
        terminal
            .iter()
            .filter(|event| matches!(event.kind, AgentEvent::Exited { .. }))
            .count(),
        1
    );
    assert_eq!(host.status(&local), AgentStatus::NotRunning);
    assert!(!host.has_pending_cleanup());
    assert!(!host.has_pending_exit(&local, started.generation));
}

#[test]
fn acp_resume_classifies_load_unsupported_load_missing_auth_and_valid_negotiation() {
    let dir = tempfile::tempdir().unwrap();
    let method_log = dir.path().join("methods.jsonl");

    let run_cfg = |mode: &str| {
        config(mode).env(
            "MORINO_ACP_FIXTURE_METHOD_LOG",
            method_log.to_str().unwrap(),
        )
    };
    let local = SessionId::new("acp-p2-recovery");

    // 1. Valid connection negotiates load_session=true and preserves exact native locator across generation change
    let mut host = agent::registration(config("complete")).factory.host();
    let (tx, rx) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let g1 = host
        .start(AgentLaunchRequest::new(local.clone(), dir.path()))
        .unwrap();
    assert_eq!(
        g1.negotiated_recovery,
        Some(SessionRecoverySupport {
            exact_native_load: true,
            history_replay: true,
            live_reattach: false,
        })
    );
    assert!(host.stop(&local, Duration::from_secs(3)).is_terminal());
    let _ = pump(host.as_mut(), &rx, |events| {
        events
            .iter()
            .any(|e| matches!(e.kind, AgentEvent::Exited { .. }))
    });
    let expected_locator = g1.native.locator.clone();
    let g2 = host
        .start(
            AgentLaunchRequest::new(local.clone(), dir.path()).resuming(expected_locator.clone()),
        )
        .unwrap();
    assert!(g2.generation > g1.generation);
    assert_eq!(g2.native.locator, expected_locator);
    assert!(host.stop(&local, Duration::from_secs(3)).is_terminal());
    let _ = pump(host.as_mut(), &rx, |events| {
        events
            .iter()
            .any(|e| matches!(e.kind, AgentEvent::Exited { .. }))
    });

    // 2. loadSession=false refuses with InvalidResume and never falls back to session/new
    let mut no_load = agent::registration(run_cfg("no-load")).factory.host();
    let err = no_load
        .start(
            AgentLaunchRequest::new(local.clone(), dir.path()).resuming(expected_locator.clone()),
        )
        .unwrap_err();
    assert!(
        matches!(err, AgentStartError::InvalidResume { .. }),
        "expected InvalidResume for loadSession=false, got {err:?}"
    );

    // 3. session/load JSON-RPC error refuses with InvalidResume and never falls back to session/new
    let mut load_missing = agent::registration(run_cfg("load-missing")).factory.host();
    let err = load_missing
        .start(AgentLaunchRequest::new(local.clone(), dir.path()).resuming(expected_locator))
        .unwrap_err();
    assert!(
        matches!(err, AgentStartError::InvalidResume { .. }),
        "expected InvalidResume for session/load error, got {err:?}"
    );
    let logged = std::fs::read_to_string(&method_log).unwrap_or_default();
    assert!(
        !logged.contains("\"method\": \"session/new\""),
        "failed resume must never fall back to session/new: {logged}"
    );

    // 4. AUTH_REQUIRED surfaces structured auth_required reason
    let mut auth_host = agent::registration(run_cfg("auth-required")).factory.host();
    let err = auth_host
        .start(AgentLaunchRequest::new(local, dir.path()))
        .unwrap_err();
    assert!(
        matches!(
            err,
            AgentStartError::Transport {
                reason: "auth_required",
                ..
            }
        ),
        "expected Transport(auth_required), got {err:?}"
    );
}

#[test]
fn acp_cancel_preserves_trailing_turn_updates_coalesces_duplicates_and_never_cancels_next_turn() {
    let dir = tempfile::tempdir().unwrap();
    let method_log = dir.path().join("cancel-methods.jsonl");
    let cfg = config("cancel-streaming").env(
        "MORINO_ACP_FIXTURE_METHOD_LOG",
        method_log.to_str().unwrap(),
    );
    let mut host = agent::registration(cfg).factory.host();
    let (tx, rx) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let local = SessionId::new("acp-p3-cancel-streaming");
    host.start(AgentLaunchRequest::new(local.clone(), dir.path()))
        .unwrap();

    let p1 = host
        .send(
            &local,
            SessionIntent::Prompt {
                text: "first prompt".into(),
                images: Vec::new(),
                delivery: PromptDelivery::Now,
            },
        )
        .unwrap();
    let a1 = host.send(&local, SessionIntent::Abort).unwrap();
    let mut events = host.poll();
    let a2 = host.send(&local, SessionIntent::Abort).unwrap();
    assert_ne!(a1, a2);

    events.extend(pump(host.as_mut(), &rx, |events| {
        events
            .iter()
            .any(|e| matches!(e.kind, AgentEvent::Session(SessionEvent::AgentSettled)))
    }));
    assert!(response_for(&events, &a1).success);
    assert!(response_for(&events, &a2).success);
    assert!(response_for(&events, &p1).success);
    assert!(
        events.iter().any(|e| matches!(
            &e.kind,
            AgentEvent::Session(SessionEvent::MessageUpdate {
                delta: MessageDelta::Text { delta, .. }
            }) if delta.contains("trailing output before cancel settles")
        )),
        "trailing output emitted before PromptFinished(cancelled) must still project: {events:?}"
    );

    // Duplicate Abort for the same active turn must coalesce to one wire session/cancel.
    let log_before_next = std::fs::read_to_string(&method_log).unwrap();
    assert_eq!(
        log_before_next
            .matches("\"method\": \"session/cancel\"")
            .count(),
        1,
        "duplicate Abort must coalesce to a single session/cancel: {log_before_next}"
    );

    // Subsequent turn on the same connection is NOT cancelled by earlier Abort.
    let p2 = host
        .send(
            &local,
            SessionIntent::Prompt {
                text: "second prompt".into(),
                images: Vec::new(),
                delivery: PromptDelivery::Now,
            },
        )
        .unwrap();
    let second_events = pump(host.as_mut(), &rx, |events| {
        events
            .iter()
            .any(|e| matches!(&e.kind, AgentEvent::Session(SessionEvent::AgentSettled)))
    });
    assert!(response_for(&second_events, &p2).success);
    assert!(host.stop(&local, Duration::from_secs(3)).is_terminal());
}

#[test]
fn acp_backpressure_failure_emits_structured_advisory_before_exited() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = agent::registration(config("byte-flood")).factory.host();
    let (tx, rx) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let local = SessionId::new("acp-p4-backpressure-advisory");
    host.start(AgentLaunchRequest::new(local.clone(), dir.path()))
        .unwrap();
    host.send(
        &local,
        SessionIntent::Prompt {
            text: "trigger flood".into(),
            images: Vec::new(),
            delivery: PromptDelivery::Now,
        },
    )
    .unwrap();
    // Wait until driver closes the child without polling rapidly so byte capacity saturates.
    // While physical exit exists before poll() drains Exited, status() reports Stopping.
    let deadline = Instant::now() + Duration::from_secs(5);
    while !host.has_pending_exit(&local, 1) {
        assert!(
            Instant::now() < deadline,
            "byte-flood did not close runtime"
        );
        let _ = rx.recv_timeout(Duration::from_millis(10));
    }
    assert!(matches!(
        host.status(&local),
        AgentStatus::Stopping { generation: 1 }
    ));
    let events = pump(host.as_mut(), &rx, |events| {
        events
            .iter()
            .any(|e| matches!(e.kind, AgentEvent::Exited { .. }))
    });
    let advisory_pos = events.iter().position(|e| {
        matches!(
            &e.kind,
            AgentEvent::Diagnostic(AgentDiagnostic::Advisory { code, .. })
                if code == "acp_backpressure_exceeded"
        )
    });
    let exited_pos = events
        .iter()
        .position(|e| matches!(e.kind, AgentEvent::Exited { .. }));
    assert!(
        matches!((advisory_pos, exited_pos), (Some(a), Some(x)) if a < x),
        "expected acp_backpressure_exceeded advisory before Exited: {events:?}"
    );
    assert!(!host.has_pending_cleanup());
}

#[test]
fn acp_resume_only_agent_negotiates_exact_recovery_without_history_replay() {
    let dir = tempfile::tempdir().unwrap();
    let method_log = dir.path().join("methods.jsonl");
    let cfg = config("resume-only").env(
        "MORINO_ACP_FIXTURE_METHOD_LOG",
        method_log.to_str().unwrap(),
    );
    let mut host = agent::registration(cfg).factory.host();
    let (tx, rx) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let local = SessionId::new("acp-resume-only");
    let g1 = host
        .start(AgentLaunchRequest::new(local.clone(), dir.path()))
        .unwrap();
    assert_eq!(
        g1.negotiated_recovery,
        Some(SessionRecoverySupport {
            exact_native_load: true,
            history_replay: false,
            live_reattach: false,
        })
    );
    assert!(host.stop(&local, Duration::from_secs(3)).is_terminal());
    let _ = pump(host.as_mut(), &rx, |events| {
        events
            .iter()
            .any(|e| matches!(e.kind, AgentEvent::Exited { .. }))
    });
    let g2 = host
        .start(
            AgentLaunchRequest::new(local.clone(), dir.path()).resuming(g1.native.locator.clone()),
        )
        .unwrap();
    assert!(g2.generation > g1.generation);
    assert_eq!(g2.native.locator, g1.native.locator);
    assert_eq!(
        g2.negotiated_recovery,
        Some(SessionRecoverySupport {
            exact_native_load: true,
            history_replay: false,
            live_reattach: false,
        })
    );
    let logged = std::fs::read_to_string(&method_log).unwrap();
    assert!(
        logged.contains("\"method\": \"session/resume\""),
        "expected session/resume call: {logged}"
    );
    assert!(
        !logged.contains("\"method\": \"session/load\""),
        "loadSession=false must not call session/load: {logged}"
    );
    let prompt = host
        .send(
            &local,
            SessionIntent::Prompt {
                text: "after resume-only".into(),
                images: Vec::new(),
                delivery: PromptDelivery::Now,
            },
        )
        .unwrap();
    let events = pump(host.as_mut(), &rx, |events| {
        events
            .iter()
            .any(|e| matches!(&e.kind, AgentEvent::Response(r) if r.id.as_deref() == Some(prompt.0.as_str())))
    });
    assert!(response_for(&events, &prompt).success);
    assert!(host.stop(&local, Duration::from_secs(3)).is_terminal());
}

#[test]
fn acp_load_method_not_found_falls_back_to_session_resume() {
    let dir = tempfile::tempdir().unwrap();
    let method_log = dir.path().join("methods.jsonl");
    let cfg = config("load-fallback-resume").env(
        "MORINO_ACP_FIXTURE_METHOD_LOG",
        method_log.to_str().unwrap(),
    );
    let mut host = agent::registration(cfg).factory.host();
    let (tx, rx) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let local = SessionId::new("acp-load-fallback-resume");
    let g1 = host
        .start(AgentLaunchRequest::new(local.clone(), dir.path()))
        .unwrap();
    assert!(host.stop(&local, Duration::from_secs(3)).is_terminal());
    let _ = pump(host.as_mut(), &rx, |events| {
        events
            .iter()
            .any(|e| matches!(e.kind, AgentEvent::Exited { .. }))
    });
    let g2 = host
        .start(
            AgentLaunchRequest::new(local.clone(), dir.path()).resuming(g1.native.locator.clone()),
        )
        .unwrap();
    assert_eq!(g2.native.locator, g1.native.locator);
    assert_eq!(
        g2.negotiated_recovery,
        Some(SessionRecoverySupport {
            exact_native_load: true,
            history_replay: false,
            live_reattach: false,
        })
    );
    let logged = std::fs::read_to_string(&method_log).unwrap();
    assert!(logged.contains("\"method\": \"session/load\""));
    assert!(logged.contains("\"method\": \"session/resume\""));
    assert!(host.stop(&local, Duration::from_secs(3)).is_terminal());
}

#[test]
fn acp_session_close_is_sent_on_graceful_shutdown_when_advertised() {
    let dir = tempfile::tempdir().unwrap();
    let method_log = dir.path().join("methods.jsonl");
    let cfg = config("close-capable").env(
        "MORINO_ACP_FIXTURE_METHOD_LOG",
        method_log.to_str().unwrap(),
    );
    let mut host = agent::registration(cfg).factory.host();
    let local = SessionId::new("acp-close-capable");
    host.start(AgentLaunchRequest::new(local.clone(), dir.path()))
        .unwrap();
    assert!(host.stop(&local, Duration::from_secs(3)).is_terminal());
    let logged = std::fs::read_to_string(&method_log).unwrap();
    assert!(
        logged.contains("\"method\": \"session/close\""),
        "expected graceful session/close request when capability advertised: {logged}"
    );
}

#[test]
fn acp_session_new_auth_required_is_classified_as_auth_required() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = agent::registration(config("new-auth-required"))
        .factory
        .host();
    let local = SessionId::new("acp-new-auth-required");
    let err = host
        .start(AgentLaunchRequest::new(local, dir.path()))
        .unwrap_err();
    assert!(
        matches!(
            err,
            AgentStartError::Transport {
                reason: "auth_required",
                ..
            }
        ),
        "expected Transport(auth_required) on session/new AUTH_REQUIRED, got {err:?}"
    );
}

#[test]
fn formal_protocol_oracle_verifies_acp_session() {
    use morino_agent_protocol::verify::{ProtocolTraceOracle, verify_host_capability_soundness};

    let dir = tempfile::tempdir().unwrap();
    let registration = agent::registration(config("complete"));
    let mut host = registration.factory.host();
    let (tx, rx) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let local = SessionId::new("acp-oracle");
    let started = host
        .start(AgentLaunchRequest::new(local.clone(), dir.path()))
        .expect("acp complete session started");
    let mut oracle = ProtocolTraceOracle::new(registration.profile.capabilities());
    oracle
        .record_start(&local, &started)
        .expect("valid ACP start");
    verify_host_capability_soundness(registration.profile.as_ref(), host.as_mut(), &local)
        .expect("ACP capability soundness holds");
    host.send(
        &local,
        SessionIntent::Prompt {
            text: "hello ACP".into(),
            images: Vec::new(),
            delivery: PromptDelivery::Now,
        },
    )
    .expect("prompt admitted");
    let events = pump(host.as_mut(), &rx, |events| {
        events
            .iter()
            .any(|e| matches!(e.kind, AgentEvent::Session(SessionEvent::AgentSettled)))
    });
    for envelope in &events {
        oracle
            .record_envelope(envelope)
            .expect("acp envelope satisfies protocol oracle");
    }
    assert!(host.stop(&local, Duration::from_secs(3)).is_terminal());
    for envelope in host.poll() {
        oracle
            .record_envelope(&envelope)
            .expect("acp shutdown envelope satisfies protocol oracle");
    }
}

#[test]
fn v2_session_full_lifecycle_verified_by_formal_protocol_oracle() {
    use morino_agent_protocol::verify::{ProtocolTraceOracle, verify_host_capability_soundness};

    let dir = tempfile::tempdir().unwrap();
    let registration = agent::registration(config("v2-complete"));
    let mut host = registration.factory.host();
    let (tx, rx) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let local = SessionId::new("acp-v2-complete");
    let started = host
        .start(AgentLaunchRequest::new(local.clone(), dir.path()))
        .expect("acp v2 session started");
    let mut oracle = ProtocolTraceOracle::new(registration.profile.capabilities());
    oracle
        .record_start(&local, &started)
        .expect("valid ACP v2 start");
    verify_host_capability_soundness(registration.profile.as_ref(), host.as_mut(), &local)
        .expect("ACP v2 capability soundness holds");
    host.send(
        &local,
        SessionIntent::Prompt {
            text: "hello ACP v2".into(),
            images: Vec::new(),
            delivery: PromptDelivery::Now,
        },
    )
    .expect("v2 prompt admitted");
    let events = pump(host.as_mut(), &rx, |events| {
        events
            .iter()
            .any(|e| matches!(e.kind, AgentEvent::Session(SessionEvent::AgentSettled)))
    });
    let mut state = ConversationState::default();
    for envelope in &events {
        oracle
            .record_envelope(envelope)
            .expect("acp v2 envelope satisfies protocol oracle");
        if let AgentEvent::Session(event) = &envelope.kind {
            state.apply(event.clone());
        }
    }
    assert_eq!(state.phase, ConversationPhase::Settled);
    assert!(
        state
            .activities
            .values()
            .any(|a| a.state == ActivityState::Succeeded),
        "expected completed v2 tool activity"
    );
    assert!(host.stop(&local, Duration::from_secs(3)).is_terminal());
    for envelope in host.poll() {
        oracle
            .record_envelope(&envelope)
            .expect("acp v2 shutdown envelope satisfies protocol oracle");
    }
}

#[test]
fn v2_cancel_settles_via_idle_cancelled_state_update() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = agent::registration(config("v2-cancel")).factory.host();
    let (tx, rx) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let local = SessionId::new("acp-v2-cancel");
    host.start(AgentLaunchRequest::new(local.clone(), dir.path()))
        .unwrap();
    host.send(
        &local,
        SessionIntent::Prompt {
            text: "long task".into(),
            images: Vec::new(),
            delivery: PromptDelivery::Now,
        },
    )
    .unwrap();
    pump(host.as_mut(), &rx, |events| {
        events
            .iter()
            .any(|e| matches!(e.kind, AgentEvent::Session(SessionEvent::ToolStart { .. })))
    });
    host.send(&local, SessionIntent::Abort).unwrap();
    let events = pump(host.as_mut(), &rx, |events| {
        events
            .iter()
            .any(|e| matches!(e.kind, AgentEvent::Session(SessionEvent::AgentSettled)))
    });
    assert!(
        events
            .iter()
            .any(|e| matches!(e.kind, AgentEvent::Session(SessionEvent::AgentSettled)))
    );
    assert!(host.stop(&local, Duration::from_secs(3)).is_terminal());
}

#[test]
fn v2_resume_with_replay_from_start_and_replay_complete() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = agent::registration(config("v2-resume-replay"))
        .factory
        .host();
    let local = SessionId::new("acp-v2-resume");
    let started = host
        .start(AgentLaunchRequest::new(local.clone(), dir.path()))
        .expect("initial v2 session succeeds");
    assert!(host.stop(&local, Duration::from_secs(3)).is_terminal());
    let _ = host.poll();
    let launch =
        AgentLaunchRequest::new(local.clone(), dir.path()).resuming(started.native.locator.clone());
    host.start(launch).expect("v2 resume with replay succeeds");
    let history_id = host
        .send(
            &local,
            SessionIntent::ReadHistory {
                anchor: HistoryAnchor::Head,
            },
        )
        .unwrap();
    let events = host.poll();
    let response = response_for(&events, &history_id);
    match &response.payload {
        ResponsePayload::History(Some(batch)) => {
            assert!(
                batch.entries.len() >= 2,
                "expected replayed user + assistant history entries, got {:?}",
                batch.entries
            );
        }
        other => panic!("expected history batch after v2 replay, got {other:?}"),
    }
    assert!(host.stop(&local, Duration::from_secs(3)).is_terminal());
}

#[test]
fn v2_permissions_and_auto_approve_fail_closed() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = agent::registration(config("v2-permission")).factory.host();
    let (tx, rx) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let consumer = PermissionConsumer::default();
    let _guard = consumer.acquire();
    host.set_permission_consumer(consumer.clone());
    let local = SessionId::new("acp-v2-permission");
    host.start(AgentLaunchRequest::new(local.clone(), dir.path()))
        .unwrap();
    host.send(
        &local,
        SessionIntent::Prompt {
            text: "need approval".into(),
            images: Vec::new(),
            delivery: PromptDelivery::Now,
        },
    )
    .unwrap();
    let events = pump(host.as_mut(), &rx, |events| {
        events
            .iter()
            .any(|e| matches!(&e.kind, AgentEvent::PermissionRequested(_)))
    });
    let request = events
        .iter()
        .find_map(|e| match &e.kind {
            AgentEvent::PermissionRequested(req) => Some(req.clone()),
            _ => None,
        })
        .expect("permission request emitted");
    host.send(
        &local,
        SessionIntent::DecidePermission {
            request: request.id,
            decision: morino_domain::session::permission::PermissionDecision::Select(
                "allow".into(),
            ),
        },
    )
    .unwrap();
    let settled = pump(host.as_mut(), &rx, |events| {
        events
            .iter()
            .any(|e| matches!(e.kind, AgentEvent::Session(SessionEvent::AgentSettled)))
    });
    let saw_selected = settled.iter().any(|e| match &e.kind {
        AgentEvent::Session(SessionEvent::MessageUpdate {
            delta: MessageDelta::Text { delta, .. },
            ..
        }) => delta.contains("outcome:selected:allow"),
        _ => false,
    });
    assert!(
        saw_selected,
        "expected v2 selected allow outcome: {settled:?}"
    );
    assert!(host.stop(&local, Duration::from_secs(3)).is_terminal());
}

#[test]
fn v2_config_options_and_session_options_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let registration = agent::registration(config("v2-config"));
    let catalog = registration
        .catalog
        .as_ref()
        .unwrap()
        .model_catalog(dir.path())
        .expect("v2 session/options catalog succeeds");
    assert_eq!(catalog.models.len(), 2);
    assert!(
        catalog
            .session_options
            .iter()
            .any(|opt| opt.id == "config:fast-key"),
        "expected config:fast-key in {:?}",
        catalog.session_options
    );

    let mut host = registration.factory.host();
    let (tx, rx) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let local = SessionId::new("acp-v2-config");
    host.start(AgentLaunchRequest::new(local.clone(), dir.path()))
        .unwrap();
    let opt_id = host
        .send(
            &local,
            SessionIntent::SetOption(SessionOptionChange::new("config:fast-key", "true")),
        )
        .unwrap();
    let events = pump(host.as_mut(), &rx, |events| {
        events
            .iter()
            .any(|e| matches!(&e.kind, AgentEvent::Response(r) if r.id.as_deref() == Some(opt_id.as_str())))
    });
    assert!(response_for(&events, &opt_id).success);
    assert!(host.stop(&local, Duration::from_secs(3)).is_terminal());
}

#[test]
fn v2_subagents_live_observation_refresh_inspect_and_disconnect_verified_by_formal_oracle() {
    use morino_agent_protocol::{
        SubagentAction, SubagentCapabilities, verify::SubagentTraceOracle,
    };
    use morino_domain::session::subagents::{
        SubagentEvent, SubagentInspectionTarget,
        observation::{
            ObservationEvent, ObservationFreshness, ObservationIdentity, ObservationSteerRequest,
            ObservationTarget,
        },
    };

    let dir = tempfile::tempdir().unwrap();
    let registration = agent::registration(config("v2-subagents"));
    let mut host = registration.factory.host();
    let (tx, rx) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let local = SessionId::new("acp-v2-subagents");
    let started = host
        .start(AgentLaunchRequest::new(local.clone(), dir.path()))
        .unwrap();
    let mut oracle = SubagentTraceOracle::new(registration.profile.capabilities());

    let discover_id = host
        .subagents()
        .expect("ACP exposes subagent observer")
        .discover(&local)
        .expect("discover succeeds");
    let discovered = pump(host.as_mut(), &rx, |events| {
        events.iter().any(|e| {
            matches!(&e.kind, AgentEvent::Response(r) if r.id.as_deref() == Some(discover_id.as_str()))
        })
    });
    let discover_resp = response_for(&discovered, &discover_id);
    let caps = match &discover_resp.payload {
        ResponsePayload::Commands(Ok(inv)) => inv.subagents.clone(),
        other => panic!("expected command inventory, got {other:?}"),
    };
    assert_eq!(
        caps,
        SubagentCapabilities {
            refresh: true,
            inspect: true,
            steer: false,
        }
    );
    oracle.record_discovered(caps).unwrap();

    host.send(
        &local,
        SessionIntent::Prompt {
            text: "delegate audit".into(),
            images: Vec::new(),
            delivery: PromptDelivery::Now,
        },
    )
    .unwrap();
    let events = pump(host.as_mut(), &rx, |events| {
        events
            .iter()
            .any(|e| matches!(e.kind, AgentEvent::Session(SessionEvent::AgentSettled)))
    });
    let mut last_snapshot = None;
    for env in &events {
        if let AgentEvent::Session(SessionEvent::Subagents(SubagentEvent::Observation(obs))) =
            &env.kind
        {
            oracle.record_observation(obs).unwrap();
            if let ObservationEvent::Snapshot(Some(snap)) = obs {
                last_snapshot = Some(snap.clone());
            }
        }
    }
    let snap = last_snapshot.expect("expected live ACP v2 subagent snapshot");
    assert_eq!(snap.roots.len(), 1);
    assert_eq!(snap.roots[0].identity.run_id, "child-1");
    assert_eq!(snap.roots[0].children.len(), 1);
    assert_eq!(snap.roots[0].children[0].identity.run_id, "child-2");

    let refresh_receipt = host.subagents().unwrap().refresh(&local);
    oracle
        .record_action_attempt(
            &SubagentAction::Refresh,
            refresh_receipt.as_ref().map(|_| ()),
        )
        .unwrap();
    refresh_receipt.expect("v2 subagent refresh succeeds");

    let target = ObservationTarget {
        identity: ObservationIdentity {
            owner_session_uuid: started.native.session_id.to_string(),
            provider_id: agent::KEY.into(),
            run_id: "child-1".into(),
            node_id: "child-1".into(),
        },
        epoch: snap.epoch.clone(),
    };
    let inspect_req = registration
        .profile
        .new_subagent_inspection(SubagentInspectionTarget::Observation(target.clone()), 10)
        .unwrap();
    let inspect_res = host
        .subagents()
        .unwrap()
        .inspect(&local, inspect_req.clone());
    oracle
        .record_action_attempt(
            &SubagentAction::Inspect(inspect_req),
            inspect_res.as_ref().map(|_| ()),
        )
        .unwrap();
    inspect_res.expect("v2 subagent inspect succeeds");
    let inspected_events = host.poll();
    let mut saw_output = false;
    for env in &inspected_events {
        if let AgentEvent::Session(SessionEvent::Subagents(SubagentEvent::Observation(obs))) =
            &env.kind
        {
            oracle.record_observation(obs).unwrap();
            if let ObservationEvent::Inspection(Some(inspection)) = obs
                && inspection.reply.final_output.as_deref() == Some("audit complete")
            {
                saw_output = true;
            }
        }
    }
    assert!(saw_output, "expected inspected child final output");

    let steer_req = ObservationSteerRequest {
        request_id: "steer-1".into(),
        target,
        message: "hi".into(),
        receipt_only: false,
    };
    let steer_err = host
        .subagents()
        .unwrap()
        .steer(&local, steer_req.clone())
        .unwrap_err();
    oracle
        .record_action_attempt(&SubagentAction::Steer(steer_req), Err(&steer_err))
        .unwrap();

    assert!(host.stop(&local, Duration::from_secs(3)).is_terminal());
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

#[test]
fn v1_fallback_reuses_single_process_with_single_initialize_and_honest_empty_subagent_caps() {
    use morino_agent_protocol::SubagentCapabilities;
    use morino_domain::session::subagents::{
        SubagentInspectionRequest,
        observation::{ObservationIdentity, ObservationSteerRequest, ObservationTarget},
    };

    let dir = tempfile::tempdir().unwrap();
    let method_log = dir.path().join("methods.jsonl");
    let cfg = config("complete").env(
        "MORINO_ACP_FIXTURE_METHOD_LOG",
        method_log.to_str().unwrap(),
    );
    let mut host = agent::registration(cfg).factory.host();
    let (tx, rx) = mpsc::channel();
    host.set_event_ready_wake(Some(Arc::new(move || {
        let _ = tx.send(());
    })));
    let local = SessionId::new("acp-v1-fallback");
    let started = host
        .start(AgentLaunchRequest::new(local.clone(), dir.path()))
        .unwrap();

    let discover_id = host.subagents().unwrap().discover(&local).unwrap();
    let events = pump(host.as_mut(), &rx, |events| {
        events.iter().any(|e| {
            matches!(&e.kind, AgentEvent::Response(r) if r.id.as_deref() == Some(discover_id.as_str()))
        })
    });
    let caps = match &response_for(&events, &discover_id).payload {
        ResponsePayload::Commands(Ok(inv)) => inv.subagents.clone(),
        other => panic!("expected command inventory, got {other:?}"),
    };
    assert_eq!(caps, SubagentCapabilities::default());

    let refresh_err = host.subagents().unwrap().refresh(&local).unwrap_err();
    assert!(matches!(
        refresh_err,
        AgentCommandError::Unsupported {
            capability: Capability::SubagentControl
        }
    ));
    let target = ObservationTarget {
        identity: ObservationIdentity {
            owner_session_uuid: started.native.session_id.to_string(),
            provider_id: agent::KEY.into(),
            run_id: "child-1".into(),
            node_id: "child-1".into(),
        },
        epoch: "acp:fixture:1".into(),
    };
    let req = morino_acp::new_subagent_inspection(target.clone(), 10).unwrap();
    let inspect_err = host
        .subagents()
        .unwrap()
        .inspect(&local, SubagentInspectionRequest::Observation(req))
        .unwrap_err();
    assert!(matches!(
        inspect_err,
        AgentCommandError::Unsupported {
            capability: Capability::SubagentControl
        }
    ));
    let steer_err = host
        .subagents()
        .unwrap()
        .steer(
            &local,
            ObservationSteerRequest {
                request_id: "s1".into(),
                target,
                message: "nope".into(),
                receipt_only: false,
            },
        )
        .unwrap_err();
    assert!(matches!(
        steer_err,
        AgentCommandError::Unsupported {
            capability: Capability::SubagentControl
        }
    ));

    assert!(host.stop(&local, Duration::from_secs(3)).is_terminal());

    let frames: Vec<serde_json::Value> = std::fs::read_to_string(&method_log)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let init_frames: Vec<_> = frames
        .iter()
        .filter(|frame| frame["method"] == "initialize")
        .collect();
    assert_eq!(
        init_frames.len(),
        1,
        "expected exactly 1 initialize: {frames:?}"
    );
    let pids: std::collections::HashSet<_> = frames
        .iter()
        .filter_map(|frame| frame["pid"].as_i64())
        .collect();
    assert_eq!(
        pids.len(),
        1,
        "expected single spawned process PID: {frames:?}"
    );
}
