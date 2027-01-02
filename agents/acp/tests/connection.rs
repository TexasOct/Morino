use std::{
    process::Command,
    sync::Arc,
    time::{Duration, Instant},
};

use agent_client_protocol::{AcpAgentConfig, v1::schema::*};
use morino_acp::{AcpConnection, ConfigurationError, ConnectionError, Event, SessionOptions};
use morino_domain::session::{
    activity::ActivityState,
    permission::{PermissionConsumer, PermissionDecision},
};
use tokio::runtime::Builder;

fn config(mode: &str) -> AcpAgentConfig {
    AcpAgentConfig::new("python3").args([
        format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR")),
        mode.into(),
    ])
}

fn open(mode: &str) -> AcpConnection {
    AcpConnection::connect(
        config(mode),
        SessionOptions::new(std::env::current_dir().unwrap()),
    )
    .unwrap()
}

fn wait(connection: &AcpConnection, mut done: impl FnMut(&[Event]) -> bool) -> Vec<Event> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut events = Vec::new();
    loop {
        events.extend(connection.poll());
        if done(&events) {
            return events;
        }
        assert!(Instant::now() < deadline, "ACP event deadline: {events:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn prompt(connection: &AcpConnection) -> u64 {
    connection
        .prompt(vec![ContentBlock::Text(TextContent::new("fixture prompt"))])
        .unwrap()
}

#[test]
fn input_budget_matches_the_pinned_sdk_and_exact_wire_boundaries() {
    use morino_domain::session::PromptImage;
    let mut connection = open("images");
    let budget = connection.input_policy().budget.unwrap();
    let image = PromptImage {
        mime_type: "image/png".into(),
        data: "YQ==".into(),
        display_name: Some("not transmitted".into()),
    };
    for text in [
        "",
        " plain ",
        "你\"\\\t\0\n escaped",
        "\u{0008}\u{000c}\u{001f}",
    ] {
        for images in [
            vec![],
            vec![image.clone()],
            vec![image.clone(), image.clone()],
        ] {
            let mut content = vec![ContentBlock::Text(TextContent::new(text.trim()))];
            content.extend(images.iter().map(|image| {
                ContentBlock::Image(ImageContent::new(
                    image.data.to_string(),
                    image.mime_type.clone(),
                ))
            }));
            assert_eq!(
                budget.content_bytes(text, &images),
                serde_json::to_vec(&content).unwrap().len()
            );
        }
    }
    for delta in [-1isize, 0, 1] {
        let text = "x".repeat((budget.max_bytes as isize + delta) as usize - budget.text_overhead);
        let content = vec![ContentBlock::Text(TextContent::new(text.clone()))];
        assert_eq!(
            serde_json::to_vec(&content).unwrap().len(),
            (budget.max_bytes as isize + delta) as usize
        );
        let result = connection.prompt(content);
        if delta > 0 {
            assert_eq!(result, Err(ConnectionError::PromptTooLarge));
        } else {
            let id = result.unwrap();
            wait(&connection, |events| {
                events.iter().any(|event| matches!(event, Event::PromptFinished { id: current, .. } if *current == id))
            });
        }
    }
    // A refused payload did not claim the pending slot.
    let id = connection
        .prompt(vec![
            ContentBlock::Text(TextContent::new("")),
            ContentBlock::Image(ImageContent::new("YQ==", "image/png")),
        ])
        .unwrap();
    wait(&connection, |events| {
        events.iter().any(
            |event| matches!(event, Event::PromptFinished { id: current, .. } if *current == id),
        )
    });
    connection.shutdown(Duration::from_secs(3)).unwrap();
}

#[test]
fn unadvertised_images_are_refused_without_claiming_a_prompt_or_sending_content() {
    let mut connection = open("complete");
    assert!(!connection.input_policy().images);
    assert_eq!(
        connection.prompt(vec![ContentBlock::Image(ImageContent::new(
            "YQ==",
            "image/png"
        ))]),
        Err(ConnectionError::ImagesUnsupported)
    );
    let id = prompt(&connection);
    wait(&connection, |events| {
        events.iter().any(
            |event| matches!(event, Event::PromptFinished { id: current, .. } if *current == id),
        )
    });
    connection.shutdown(Duration::from_secs(3)).unwrap();
}

#[test]
fn sdk_connection_streams_partial_output_without_inventing_completion() {
    for (mode, expected) in [
        ("complete", ActivityState::Succeeded),
        ("failed", ActivityState::Failed),
    ] {
        let mut connection = open(mode);
        let id = prompt(&connection);
        let events = wait(&connection, |events| {
            events
                .iter()
                .any(|event| matches!(event, Event::PromptFinished { .. }))
        });
        assert!(events.iter().any(|event| matches!(event, Event::PromptFinished { id: observed, result: Ok(_) } if *observed == id)));
        let updates: Vec<_> = events
            .iter()
            .filter_map(|event| {
                if let Event::Update(update) = event {
                    Some(&update.update)
                } else {
                    None
                }
            })
            .collect();
        assert!(
            matches!(updates[0], SessionUpdate::ToolCall(call) if call.status == ToolCallStatus::InProgress)
        );
        assert!(
            matches!(updates[1], SessionUpdate::ToolCallUpdate(update) if update.fields.status.is_none() && update.fields.content.is_some())
        );
        assert!(updates.iter().any(|update| matches!(update, SessionUpdate::ToolCallUpdate(update) if update.fields.status.map(morino_acp::tool_state) == Some(expected))));
        assert!(
            events
                .iter()
                .any(|event| matches!(event, Event::ForeignSession { .. }))
        );
        assert!(!updates.iter().any(|update| matches!(update, SessionUpdate::AgentMessageChunk(chunk) if matches!(&chunk.content, ContentBlock::Text(text) if text.text == "foreign"))));
        connection.shutdown(Duration::from_secs(3)).unwrap();
    }
}

#[test]
fn cancellation_is_delivered_while_the_prompt_response_is_pending() {
    let mut connection = open("cancel");
    let id = prompt(&connection);
    assert_eq!(connection.prompt(vec![]), Err(ConnectionError::Busy));
    wait(&connection, |events| {
        events.iter().any(|event| matches!(event, Event::Update(_)))
    });
    connection.cancel().unwrap();
    let events = wait(&connection, |events| {
        events
            .iter()
            .any(|event| matches!(event, Event::PromptFinished { .. }))
    });
    assert!(events.iter().any(|event| matches!(event, Event::PromptFinished { id: observed, result: Ok(response) } if *observed == id && response.stop_reason == StopReason::Cancelled)));
    connection.shutdown(Duration::from_secs(3)).unwrap();
}

#[test]
fn permission_requests_without_a_responding_consumer_are_explicitly_cancelled() {
    let mut connection = open("permission");
    prompt(&connection);
    let events = wait(&connection, |events| {
        events
            .iter()
            .any(|event| matches!(event, Event::PromptFinished { .. }))
    });
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, Event::PermissionRequested(_)))
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, Event::PromptFinished { result: Ok(_), .. }))
    );
    connection.shutdown(Duration::from_secs(3)).unwrap();
}

#[test]
fn explicit_permission_options_complete_exactly_once_and_invalid_options_do_not_consume_the_request()
 {
    for option in ["allow", "always", "deny", "never"] {
        let consumer = PermissionConsumer::default();
        let _guard = consumer.acquire();
        let mut connection = AcpConnection::connect(
            config("permission-interactive"),
            SessionOptions::new(std::env::current_dir().unwrap())
                .with_permission_consumer(consumer),
        )
        .unwrap();
        prompt(&connection);
        let events = wait(&connection, |events| {
            events
                .iter()
                .any(|event| matches!(event, Event::PermissionRequested(_)))
        });
        let request = events
            .iter()
            .find_map(|event| {
                if let Event::PermissionRequested(request) = event {
                    Some(request.clone())
                } else {
                    None
                }
            })
            .unwrap();
        assert_eq!(request.title, format!("Tool action · {}", request.tool));
        assert_eq!(request.options.len(), 4);
        let invalid = connection
            .decide_permission(
                request.id.clone(),
                PermissionDecision::Select("invented".into()),
            )
            .unwrap();
        let events = wait(&connection, |events| {
            events.iter().any(|event| matches!(event, Event::PermissionDecisionFinished { id, .. } if *id == invalid))
        });
        assert!(events.iter().any(|event| matches!(event, Event::PermissionDecisionFinished { id, accepted: false } if *id == invalid)));
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, Event::PermissionSettled { .. }))
        );
        let decision = connection
            .decide_permission(
                request.id.clone(),
                PermissionDecision::Select(option.into()),
            )
            .unwrap();
        let mut events = wait(&connection, |events| {
            events.iter().any(|event| matches!(event, Event::PromptFinished { .. })) && events.iter().any(|event| matches!(event, Event::PermissionDecisionFinished { id, .. } if *id == decision))
        });
        assert!(events.iter().any(|event| matches!(event, Event::PermissionDecisionFinished { id, accepted: true } if *id == decision)));
        let duplicate = connection
            .decide_permission(
                request.id.clone(),
                PermissionDecision::Select(option.into()),
            )
            .unwrap();
        events.extend(wait(&connection, |events| events.iter().any(|event| matches!(event, Event::PermissionDecisionFinished { id, .. } if *id == duplicate))));
        assert_eq!(events.iter().filter(|event| matches!(event, Event::PermissionSettled { request: id, timed_out: false } if id == &request.id)).count(), 1);
        assert!(events.iter().any(|event| matches!(event, Event::PermissionDecisionFinished { id, accepted: false } if *id == duplicate)));
        connection.shutdown(Duration::from_secs(3)).unwrap();
    }
}

#[test]
fn last_consumer_loss_cancels_pending_permissions_without_reviving_old_requests() {
    let consumer = PermissionConsumer::default();
    let first = consumer.acquire();
    let second = consumer.acquire();
    let mut connection = AcpConnection::connect(
        config("permission-interactive"),
        SessionOptions::new(std::env::current_dir().unwrap())
            .with_permission_consumer(consumer.clone()),
    )
    .unwrap();
    prompt(&connection);
    let events = wait(&connection, |events| {
        events
            .iter()
            .any(|event| matches!(event, Event::PermissionRequested(_)))
    });
    let request = events
        .iter()
        .find_map(|event| {
            if let Event::PermissionRequested(request) = event {
                Some(request.id.clone())
            } else {
                None
            }
        })
        .unwrap();
    drop(first);
    let _replacement = consumer.acquire();
    drop(second);
    // A surviving responding owner keeps the epoch live.
    assert!(
        !connection
            .poll()
            .iter()
            .any(|event| matches!(event, Event::PermissionSettled { .. }))
    );
    drop(_replacement);
    let _new_epoch = consumer.acquire();
    let events = wait(&connection, |events| {
        events
            .iter()
            .any(|event| matches!(event, Event::PromptFinished { .. }))
    });
    assert!(events.iter().any(|event| matches!(event, Event::PermissionSettled { request: id, timed_out: false } if id == &request)));
    let id = connection
        .decide_permission(request, PermissionDecision::Select("allow".into()))
        .unwrap();
    let events = wait(&connection, |events| {
        events.iter().any(|event| matches!(event, Event::PermissionDecisionFinished { id: current, .. } if *current == id))
    });
    assert!(events.iter().any(|event| matches!(event, Event::PermissionDecisionFinished { id: current, accepted: false } if *current == id)));
    connection.shutdown(Duration::from_secs(3)).unwrap();
}

#[test]
fn permission_capacity_and_stop_settle_every_admitted_responder_once() {
    let consumer = PermissionConsumer::default();
    let _guard = consumer.acquire();
    let mut connection = AcpConnection::connect(
        config("permission-many"),
        SessionOptions::new(std::env::current_dir().unwrap()).with_permission_consumer(consumer),
    )
    .unwrap();
    prompt(&connection);
    let mut events = wait(&connection, |events| {
        events
            .iter()
            .filter(|event| matches!(event, Event::PermissionRequested(_)))
            .count()
            == 16
    });
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, Event::PromptFinished { .. }))
    );
    connection.cancel().unwrap();
    events.extend(wait(&connection, |events| {
        events
            .iter()
            .any(|event| matches!(event, Event::PromptFinished { .. }))
    }));
    let requested: Vec<_> = events
        .iter()
        .filter_map(|event| {
            if let Event::PermissionRequested(request) = event {
                Some(&request.id)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(requested.len(), 16);
    for id in requested {
        assert_eq!(events.iter().filter(|event| matches!(event, Event::PermissionSettled { request, timed_out: false } if request == id)).count(), 1);
    }
    connection.shutdown(Duration::from_secs(3)).unwrap();
}

#[test]
fn requester_cancellation_settles_the_permission_without_local_stop_or_consumer_loss() {
    let consumer = PermissionConsumer::default();
    let _guard = consumer.acquire();
    let mut connection = AcpConnection::connect(
        config("permission-requester-cancel"),
        SessionOptions::new(std::env::current_dir().unwrap()).with_permission_consumer(consumer),
    )
    .unwrap();
    prompt(&connection);
    let events = wait(&connection, |events| {
        events
            .iter()
            .any(|event| matches!(event, Event::PromptFinished { .. }))
    });
    let request = events
        .iter()
        .find_map(|event| {
            if let Event::PermissionRequested(request) = event {
                Some(request.id.clone())
            } else {
                None
            }
        })
        .unwrap();
    assert_eq!(events.iter().filter(|event| matches!(event, Event::PermissionSettled { request: id, timed_out: false } if id == &request)).count(), 1);
    let id = connection
        .decide_permission(request, PermissionDecision::Select("allow".into()))
        .unwrap();
    let events = wait(&connection, |events| {
        events.iter().any(|event| matches!(event, Event::PermissionDecisionFinished { id: current, .. } if *current == id))
    });
    assert!(events.iter().any(|event| matches!(event, Event::PermissionDecisionFinished { id: current, accepted: false } if *current == id)));
    connection.shutdown(Duration::from_secs(3)).unwrap();
}

#[test]
fn disconnect_settles_the_published_permission_before_closed() {
    let consumer = PermissionConsumer::default();
    let _guard = consumer.acquire();
    let mut connection = AcpConnection::connect(
        config("permission-disconnect"),
        SessionOptions::new(std::env::current_dir().unwrap()).with_permission_consumer(consumer),
    )
    .unwrap();
    prompt(&connection);
    let events = wait(&connection, |events| {
        events.iter().any(|event| matches!(event, Event::Closed(_)))
    });
    let request = events
        .iter()
        .find_map(|event| {
            if let Event::PermissionRequested(request) = event {
                Some(request.id.clone())
            } else {
                None
            }
        })
        .unwrap();
    assert_eq!(events.iter().filter(|event| matches!(event, Event::PermissionSettled { request: id, timed_out: false } if id == &request)).count(), 1);
    assert!(matches!(events.last(), Some(Event::Closed(_))));
    connection.shutdown(Duration::from_secs(3)).unwrap();
}

#[test]
fn exact_resume_is_loaded_or_refused_without_creating_a_replacement() {
    let options = || {
        SessionOptions::new(std::env::current_dir().unwrap())
            .resuming(SessionId::new("fixture-session"))
    };
    let mut connection = AcpConnection::connect(config("complete"), options()).unwrap();
    assert_eq!(connection.session_id(), &SessionId::new("fixture-session"));
    connection.shutdown(Duration::from_secs(3)).unwrap();
    assert!(
        matches!(AcpConnection::connect(config("no-load"), options()), Err(ConnectionError::Transport(error)) if error.contains("session/load"))
    );
}

#[test]
fn startup_timeout_closes_the_owned_sdk_connection() {
    let mut options = SessionOptions::new(std::env::current_dir().unwrap());
    options.startup_timeout = Duration::from_millis(100);
    assert!(matches!(
        AcpConnection::connect(config("startup-hang"), options),
        Err(ConnectionError::StartupTimeout)
    ));
}

#[test]
fn active_replay_extends_startup_timeout_beyond_single_idle_window() {
    let mut options = SessionOptions::new(std::env::current_dir().unwrap());
    options.resume = Some(SessionId::new("fixture-session"));
    options.startup_timeout = Duration::from_millis(300);
    let mut connection = AcpConnection::connect(config("history-slow-replay"), options)
        .expect("steady replay notifications must extend the startup deadline");
    assert_eq!(connection.session_id(), &SessionId::new("fixture-session"));
    connection.shutdown(Duration::from_secs(3)).unwrap();
}

#[test]
fn shutdown_wakes_and_finishes_the_pending_receipt_before_closed() {
    let mut connection = open("cancel");
    let (wake_tx, wake_rx) = std::sync::mpsc::channel();
    connection.set_event_ready_wake(Some(Arc::new(move || {
        let _ = wake_tx.send(());
    })));
    let id = prompt(&connection);
    wake_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(!connection.poll().is_empty());
    connection.shutdown(Duration::from_secs(3)).unwrap();
    let events = connection.poll();
    assert!(matches!(events.last(), Some(Event::Closed(Ok(())))));
    assert_eq!(events.iter().filter(|event| matches!(event, Event::PromptFinished { id: observed, result: Err(_) } if *observed == id)).count(), 1);
    assert!(connection.poll().is_empty());
    assert_eq!(connection.prompt(vec![]), Err(ConnectionError::Closed));
}

#[test]
fn capacity_failure_preserves_accepted_events_and_terminates_the_prompt() {
    for mode in ["flood", "byte-flood"] {
        let mut connection = open(mode);
        let id = prompt(&connection);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !connection.is_closed() {
            assert!(
                Instant::now() < deadline,
                "capacity failure did not close {mode}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        connection.shutdown(Duration::from_secs(3)).unwrap();
        let events = connection.poll();
        assert!(matches!(events.last(), Some(Event::Closed(Err(_)))));
        assert!(events.len() <= 130);
        assert_eq!(events.iter().filter(|event| matches!(event, Event::PromptFinished { id: observed, result: Err(_) } if *observed == id)).count(), 1);
        assert!(events.iter().any(|event| matches!(event, Event::Update(_))));
    }
}

#[test]
fn large_updates_diffs_and_results_succeed_without_capacity_failure() {
    for mode in ["oversized", "oversized-result", "large-diff", "huge-update"] {
        let mut connection = open(mode);
        let id = prompt(&connection);
        let events = wait(&connection, |events| {
            events.iter().any(|event| {
                matches!(event, Event::PromptFinished { id: observed, .. } if *observed == id)
                    || matches!(event, Event::Closed(_))
            })
        });
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, Event::Closed(Err(_)))),
            "{mode} unexpectedly closed with error"
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                Event::PromptFinished {
                    id: observed,
                    result: Ok(response)
                } if *observed == id && response.stop_reason == StopReason::EndTurn
            )),
            "{mode} did not finish with EndTurn"
        );
        if mode != "oversized-result" {
            assert!(
                events.iter().any(|event| matches!(event, Event::Update(_))),
                "{mode} did not deliver its large update"
            );
        }
        connection.shutdown(Duration::from_secs(3)).unwrap();
    }
}

#[test]
fn slow_draining_consumer_survives_burst_via_bounded_backpressure() {
    let mut connection = open("flood");
    let id = prompt(&connection);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut updates = 0usize;
    let mut finished = false;
    while !finished {
        assert!(Instant::now() < deadline, "slow drain did not finish");
        for event in connection.poll() {
            match event {
                Event::Update(_) => updates += 1,
                Event::PromptFinished {
                    id: observed,
                    result: Ok(_),
                } if observed == id => finished = true,
                Event::Closed(Err(error)) => {
                    panic!(
                        "slow-draining consumer must not close under bounded backpressure: {error}"
                    )
                }
                _ => {}
            }
        }
        if !finished {
            std::thread::sleep(Duration::from_millis(15));
        }
    }
    assert!(
        updates >= 300,
        "expected all 300+ updates delivered under slow polling, got {updates}"
    );
    connection.shutdown(Duration::from_secs(3)).unwrap();
}

#[test]
fn oversized_prompt_is_refused_without_reserving_a_receipt() {
    let mut connection = open("complete");
    let max_bytes = connection.input_policy().budget.unwrap().max_bytes;
    assert_eq!(
        connection.prompt(vec![ContentBlock::Text(TextContent::new(
            "x".repeat(max_bytes)
        ))]),
        Err(ConnectionError::PromptTooLarge)
    );
    prompt(&connection);
    wait(&connection, |events| {
        events
            .iter()
            .any(|event| matches!(event, Event::PromptFinished { result: Ok(_), .. }))
    });
    connection.shutdown(Duration::from_secs(3)).unwrap();
}

#[test]
fn image_prompt_over_one_mib_succeeds_within_prompt_budget() {
    let mut connection = open("images");
    let id = connection
        .prompt(vec![ContentBlock::Image(ImageContent::new(
            "YQ==".repeat(512 * 1024),
            "image/png",
        ))])
        .unwrap();
    wait(&connection, |events| {
        events.iter().any(|event| {
            matches!(
                event,
                Event::PromptFinished {
                    id: observed,
                    result: Ok(_),
                } if *observed == id
            )
        })
    });
    connection.shutdown(Duration::from_secs(3)).unwrap();
}

#[test]
fn sdk_shutdown_kills_and_reaps_its_owned_agent() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("agent.pid");
    let config = config("cancel").env("MORINO_ACP_FIXTURE_PID_FILE", path.to_str().unwrap());
    let mut connection =
        AcpConnection::connect(config, SessionOptions::new(directory.path())).unwrap();
    let pid = std::fs::read_to_string(path).unwrap();
    connection.shutdown(Duration::from_secs(3)).unwrap();
    let probe = Command::new("python3").args(["-c", "import os,sys,time\npid=int(sys.argv[1])\nfor _ in range(100):\n try: os.kill(pid, 0)\n except ProcessLookupError: sys.exit(0)\n time.sleep(0.01)\nsys.exit(1)", pid.trim()]).status().unwrap();
    assert!(
        probe.success(),
        "owned agent remains alive after SDK shutdown"
    );
}

fn set_model(connection: &AcpConnection) -> Result<u64, ConnectionError> {
    connection.set_config_option(
        SessionConfigId::new("opaque-model-key"),
        SessionConfigOptionValue::value_id(SessionConfigValueId::new("model-b")),
    )
}

#[test]
fn startup_and_config_results_preserve_sdk_receive_order() {
    let mut connection = open("config");
    assert!(connection.session_response().config_options.is_some());
    let startup = wait(&connection, |events| {
        events.iter().any(|event| {
            matches!(event, Event::Update(update)
            if matches!(&update.update, SessionUpdate::ConfigOptionUpdate(change)
                if matches!(&change.config_options[0].kind, SessionConfigKind::Select(select)
                    if select.current_value.0.as_ref() == "model-b")))
        })
    });
    assert!(matches!(startup[0], Event::ForeignSession { .. }));
    assert!(matches!(startup[1], Event::Update(_)));
    assert!(matches!(startup[2], Event::SessionStarted(_)));
    assert!(matches!(startup[3], Event::Update(_)));
    let id = set_model(&connection).unwrap();
    let events = wait(&connection, |events| {
        events
            .iter()
            .any(|event| matches!(event, Event::ConfigurationFinished { .. }))
            && events
                .iter()
                .filter(|event| matches!(event, Event::Update(_)))
                .count()
                == 2
    });
    assert!(matches!(events[0], Event::Update(_)));
    assert!(
        matches!(&events[1], Event::ConfigurationFinished { id: observed, result: Ok(response) }
        if *observed == id && response.config_options.len() == 1)
    );
    assert!(matches!(events[2], Event::Update(_)));
    connection.shutdown(Duration::from_secs(3)).unwrap();
}

#[test]
fn config_refusal_is_distinct_from_an_unknown_remote_effect() {
    for (mode, rejected) in [
        ("config-refuse", true),
        ("config-internal", false),
        ("config-disconnect", false),
    ] {
        let mut connection = open(mode);
        let id = set_model(&connection).unwrap();
        let events = wait(&connection, |events| {
            events
                .iter()
                .any(|event| matches!(event, Event::ConfigurationFinished { .. }))
        });
        let failures: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                Event::ConfigurationFinished {
                    id: observed,
                    result: Err(error),
                } if *observed == id => Some(error),
                _ => None,
            })
            .collect();
        assert_eq!(failures.len(), 1, "{mode}: {events:?}");
        assert_eq!(
            matches!(
                failures[0],
                ConfigurationError::Rejected { code: -32602, .. }
            ),
            rejected
        );
        connection.shutdown(Duration::from_secs(3)).unwrap();
        assert!(
            !connection
                .poll()
                .iter()
                .any(|event| matches!(event, Event::ConfigurationFinished { .. }))
        );
    }
}

#[test]
fn pending_config_does_not_block_cancel_and_closes_exactly_once() {
    let mut connection = open("config-pending");
    let id = set_model(&connection).unwrap();
    assert_eq!(set_model(&connection), Err(ConnectionError::Busy));
    let prompt_id = prompt(&connection);
    wait(&connection, |events| {
        events.iter().any(|event| {
            matches!(event, Event::Update(update)
        if matches!(update.update, SessionUpdate::ToolCall(_)))
        })
    });
    connection.cancel().unwrap();
    wait(&connection, |events| {
        events.iter().any(|event| {
            matches!(event, Event::PromptFinished { id, result: Ok(response) }
        if *id == prompt_id && response.stop_reason == StopReason::Cancelled)
        })
    });
    connection.shutdown(Duration::from_secs(3)).unwrap();
    let events = connection.poll();
    assert_eq!(events.iter().filter(|event| matches!(event, Event::ConfigurationFinished { id: observed, result: Err(ConfigurationError::Unknown { .. }) } if *observed == id)).count(), 1);
    assert!(matches!(events.last(), Some(Event::Closed(Ok(())))));
    assert!(connection.poll().is_empty());
}

#[test]
fn large_configuration_result_succeeds_without_closing() {
    let mut connection = open("config-oversized");
    let id = set_model(&connection).unwrap();
    let events = wait(&connection, |events| {
        events.iter().any(|event| {
            matches!(event, Event::ConfigurationFinished { id: observed, .. } if *observed == id)
                || matches!(event, Event::Closed(_))
        })
    });
    assert!(!events.iter().any(|event| matches!(event, Event::Closed(Err(_)))));
    assert_eq!(events.iter().filter(|event| matches!(event, Event::ConfigurationFinished { id: observed, result: Ok(_) } if *observed == id)).count(), 1);
    connection.shutdown(Duration::from_secs(3)).unwrap();
}

#[test]
fn abrupt_exit_preserves_accepted_updates_then_reports_connection_failure() {
    let mut connection = open("disconnect");
    prompt(&connection);
    let events = wait(&connection, |events| {
        events.iter().any(|event| matches!(event, Event::Closed(_)))
    });
    assert!(matches!(events.last(), Some(Event::Closed(Err(_)))));
    assert!(events.iter().any(|event| matches!(event, Event::Update(_))));
    connection.shutdown(Duration::from_secs(3)).unwrap();
}

#[test]
fn injected_runtime_drives_acp_connection_and_closes_cleanly() {
    let runtime = Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("acp-test-injected")
        .enable_all()
        .build()
        .unwrap();
    let mut connection = AcpConnection::connect_on(
        config("normal"),
        SessionOptions::new(std::env::current_dir().unwrap()),
        runtime.handle(),
    )
    .unwrap();
    let prompt_id = prompt(&connection);
    let events = wait(&connection, |events| {
        events
            .iter()
            .any(|event| matches!(event, Event::PromptFinished { id, result: Ok(_) } if *id == prompt_id))
    });
    assert!(events.iter().any(|event| matches!(event, Event::Update(_))));
    connection.shutdown(Duration::from_secs(3)).unwrap();
    let events = connection.poll();
    assert!(matches!(events.last(), Some(Event::Closed(Ok(())))));
}
