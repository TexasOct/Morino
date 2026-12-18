use octarium_api::commands::{ModelChoice, SessionSettingsFence, SettingsChange, SettingsIntent};
use octarium_domain::session::{
    history::{HistoryBatch, SessionEntryKind},
    message::{ContentBlock, MessageRole},
};

use super::*;

fn logged_config(mode: &str, log: &std::path::Path) -> AcpAgentConfig {
    AcpAgentConfig::new("python3")
        .args([
            format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR")),
            mode.into(),
        ])
        .env("MORINO_ACP_FIXTURE_METHOD_LOG", log.to_str().unwrap())
}
fn methods(log: &std::path::Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}
fn history(
    handle: &octarium_api::BackendHandle,
    session: &octarium_api::SessionKey,
) -> HistoryBatch {
    let request = retry(|| {
        handle.query(Query::History {
            session: session.clone(),
            since: None,
        })
    });
    let result = request.wait_timeout(Duration::from_secs(5)).unwrap();
    match result {
        RequestPoll::Ready(Ok(QueryResult::History(batch))) => batch,
        other => panic!("history: {other:?}"),
    }
}
fn await_history(
    handle: &octarium_api::BackendHandle,
    session: &octarium_api::SessionKey,
    ready: impl Fn(&HistoryBatch) -> bool,
) -> HistoryBatch {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let batch = history(handle, session);
        if ready(&batch) {
            return batch;
        }
        assert!(
            Instant::now() < deadline,
            "history did not settle: {} entries",
            batch.entries.len()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}
fn text(batch: &HistoryBatch, prefix: &str) -> Option<String> {
    batch.entries.iter().find_map(|entry| match &entry.kind {
        SessionEntryKind::Message(message) if message.role == MessageRole::Assistant => {
            let value = message
                .blocks
                .iter()
                .filter_map(|block| match block {
                    ContentBlock::Text(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect::<String>();
            value.starts_with(prefix).then_some(value)
        }
        _ => None,
    })
}
fn discover_open(
    handle: &octarium_api::BackendHandle,
    workspace: &WorkspaceKey,
    log: &std::path::Path,
) -> octarium_api::SessionKey {
    let discovered = retry(|| {
        handle.query(Query::DiscoverSessions {
            workspace: workspace.clone(),
        })
    });
    let outcome = discovered.wait_timeout(Duration::from_secs(25)).unwrap();
    let RequestPoll::Ready(Ok(QueryResult::Sessions(rows))) = outcome else {
        panic!("discover: {outcome:?}");
    };
    assert_eq!(rows.len(), 2, "all advertised pages are read");
    let selected = rows
        .iter()
        .find(|row| row.summary.name.as_deref() == Some("Historical fixture"))
        .unwrap();
    assert!(selected.summary.last_activity > 0);
    let session = selected.key.clone();
    // Only an open may activate the saved session; discovery must not.
    assert!(
        methods(log)
            .iter()
            .all(|frame| frame["method"] != "session/load"
                && frame["method"] != "session/new"
                && frame["method"] != "session/prompt")
    );
    let opening = retry(|| {
        handle.command(Command::OpenSession {
            session: session.clone(),
        })
    });
    let outcome = opening.wait_timeout(Duration::from_secs(25)).unwrap();
    assert!(
        matches!(outcome, RequestPoll::Ready(Ok(CommandResult::SessionOpened(ref key))) if key == &session),
        "open: {outcome:?}"
    );
    let methods = methods(log);
    let listed: Vec<_> = methods
        .iter()
        .filter(|frame| frame["method"] == "session/list")
        .collect();
    assert!(listed.len() >= 2);
    let mut pages = std::collections::BTreeMap::<String, Vec<Option<&str>>>::new();
    for frame in listed {
        pages
            .entry(frame["pid"].to_string())
            .or_default()
            .push(frame["params"]["cursor"].as_str());
    }
    for pages in pages.values() {
        assert_eq!(
            pages,
            &[None, Some("page-2")],
            "each discovery process must finish both pages"
        );
    }
    assert!(
        methods
            .iter()
            .all(|frame| frame["method"] != "session/new" && frame["method"] != "session/prompt")
    );
    session
}
fn attach(
    handle: &octarium_api::BackendHandle,
    session: &octarium_api::SessionKey,
) -> octarium_api::snapshots::SettingsSnapshot {
    let request = retry(|| {
        handle.command(Command::EnsureSessionRuntime {
            session: session.clone(),
        })
    });
    let outcome = request.wait_timeout(Duration::from_secs(10)).unwrap();
    assert!(
        matches!(
            outcome,
            RequestPoll::Ready(Ok(CommandResult::RuntimeAttached { .. }))
        ),
        "attach: {outcome:?}"
    );
    await_settings(handle, session, |settings| {
        settings.confirmed_lease.is_some()
            && settings.operation.is_none()
            && settings.failure.is_none()
    })
}

#[test]
fn saved_open_retains_the_session_when_the_peer_cannot_load() {
    let directory = tempfile::tempdir().unwrap();
    let log = directory.path().join("methods.jsonl");
    with_workspace(
        logged_config("history-no-load", &log),
        |handle, workspace| {
            let session = discover_open(handle, workspace, &log);
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let read = retry(|| {
                    handle.query(Query::Session {
                        session: session.clone(),
                    })
                });
                let RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) =
                    read.wait_timeout(Duration::from_secs(5)).unwrap()
                else {
                    panic!("failed restore must leave the saved session open");
                };
                assert!(snapshot.generation.is_none());
                if let octarium_domain::RuntimeState::Crashed { reason } =
                    &snapshot.summary.runtime_state
                {
                    assert!(
                        reason.contains("load"),
                        "startup failed for another reason: {reason}"
                    );
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "restore failure was not published"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            let frames = methods(&log);
            assert!(frames.iter().all(|frame| !matches!(
                frame["method"].as_str(),
                Some("session/load" | "session/new" | "session/prompt")
            )));
        },
    );
}

#[test]
fn saved_open_resumes_the_native_session_without_a_prompt_or_duplicate_load() {
    let directory = tempfile::tempdir().unwrap();
    let log = directory.path().join("methods.jsonl");
    with_workspace(logged_config("history", &log), |handle, workspace| {
        let session = discover_open(handle, workspace, &log);
        // A duplicate open does not enqueue another start, even before the
        // first load has finished. Do not use EnsureSessionRuntime here.
        let duplicate = retry(|| {
            handle.command(Command::OpenSession {
                session: session.clone(),
            })
        });
        assert!(
            matches!(duplicate.wait_timeout(Duration::from_secs(10)).unwrap(),
            RequestPoll::Ready(Ok(CommandResult::SessionOpened(ref key))) if key == &session)
        );
        let settings = await_settings(handle, &session, |settings| {
            settings.confirmed_lease.is_some()
                && settings.operation.is_none()
                && settings.failure.is_none()
        });
        let first = await_history(handle, &session, |batch| {
            batch.entries.len() == 302
                && text(batch, "history answer 0").as_deref() == Some("history answer 0 after load")
        });
        assert_eq!(
            first.usage.as_ref().and_then(|usage| usage.context_tokens),
            Some(42)
        );
        assert_eq!(first.leaf_id, first.entries.last().unwrap().meta.id);
        let tool = first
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
            tool.state,
            Some(ActivityState::Running),
            "load does not invent a completed tool"
        );
        assert_eq!(
            methods(&log)
                .iter()
                .filter(|frame| frame["method"] == "session/load")
                .count(),
            1
        );
        let lease = settings.confirmed_lease.unwrap();
        let request = retry(|| {
            handle.command(Command::ReleaseSession {
                lease: lease.clone(),
            })
        });
        let outcome = request.wait_timeout(Duration::from_secs(10)).unwrap();
        assert!(
            matches!(outcome, RequestPoll::Ready(Ok(CommandResult::Released { ref lease })) if lease.session == session),
            "release: {outcome:?}"
        );
        assert_eq!(
            history(handle, &session),
            first,
            "retained history remains inspectable after physical release"
        );
        let restored = attach(handle, &session);
        assert!(restored.confirmed_lease.unwrap().generation > lease.generation);
        let again = await_history(handle, &session, |batch| {
            text(batch, "history answer 0").as_deref() == Some("history answer 0 after load")
        });
        assert_eq!(
            first.entries, again.entries,
            "new attachment keeps exact history identities and content"
        );
        let frames = methods(&log);
        let loads: Vec<_> = frames
            .iter()
            .filter(|frame| frame["method"] == "session/load")
            .collect();
        assert_eq!(loads.len(), 2);
        assert_ne!(loads[0]["pid"], loads[1]["pid"]);
        assert!(
            loads
                .iter()
                .all(|frame| frame["params"]["sessionId"] == "fixture-session")
        );
        assert!(
            frames.iter().all(
                |frame| frame["method"] != "session/new" && frame["method"] != "session/prompt"
            )
        );
    });
}

#[test]
fn first_text_input_joins_the_automatic_connection_without_an_explicit_connect() {
    let directory = tempfile::tempdir().unwrap();
    let log = directory.path().join("methods.jsonl");
    with_session(logged_config("config-settings", &log), |handle, session| {
        let attached = await_settings(handle, session, |settings| {
            settings.confirmed_lease.is_some()
        });
        assert!(attached.session_settings_required);
        assert!(
            methods(&log)
                .iter()
                .any(|frame| frame["method"] == "session/new"),
            "creation must start the connection"
        );
        let request = retry(|| {
            handle.command(Command::Prompt {
                session: session.clone(),
                text: "first text after automatic connection".into(),
                mode: PromptMode::Prompt,
            })
        });
        let outcome = request.wait_timeout(Duration::from_secs(10)).unwrap();
        let RequestPoll::Ready(Ok(CommandResult::Delivered(receipt))) = outcome else {
            panic!("first text: {outcome:?}");
        };
        let settings = await_settings(handle, session, |settings| {
            settings.confirmed_lease.is_some()
                && settings.operation.is_none()
                && settings.failure.is_none()
        });
        assert_eq!(Some(receipt.lease), settings.confirmed_lease);
        assert!(receipt.prompt_version.is_some());
        let batch = await_history(handle, session, |batch| {
            text(batch, "fixture complete").is_some()
        });
        assert_eq!(batch.entries.iter().filter(|entry| matches!(&entry.kind,
            SessionEntryKind::Message(message) if message.role == MessageRole::User
                && message.blocks == vec![ContentBlock::Text("first text after automatic connection".into())]
        )).count(), 1);
        let frames = methods(&log);
        for method in ["initialize", "session/new", "session/prompt"] {
            assert_eq!(
                frames
                    .iter()
                    .filter(|frame| frame["method"] == method)
                    .count(),
                1,
                "{method}"
            );
        }
        assert!(
            frames
                .iter()
                .all(|frame| frame["method"] != "session/set_config_option")
        );
    });
}

#[test]
fn first_input_does_not_replay_cached_models_into_session_discovered_settings() {
    use octarium_api::commands::{InitialModel, SessionInitialState, ThinkingChoice};
    let directory = tempfile::tempdir().unwrap();
    let log = directory.path().join("methods.jsonl");
    with_workspace(
        logged_config("config-settings", &log),
        |handle, workspace| {
            let request = retry(|| {
                handle.command(Command::CreateSessionInitialized {
                    workspace: workspace.clone(),
                    initial: SessionInitialState {
                        model: Some(InitialModel {
                            identity: ModelChoice {
                                provider: "previous-agent".into(),
                                id: "cached-model".into(),
                            },
                            name: "Cached display only".into(),
                            reasoning: true,
                        }),
                        thinking: Some(ThinkingChoice("max".into())),
                        ..Default::default()
                    },
                })
            });
            let outcome = request.wait_timeout(Duration::from_secs(10)).unwrap();
            let RequestPoll::Ready(Ok(CommandResult::SessionCreated(session))) = outcome else {
                panic!("create initialized: {outcome:?}");
            };
            let settings = await_settings(handle, &session, |settings| {
                settings.confirmed_lease.is_some()
            });
            assert!(
                settings.failure.is_none(),
                "offline catalog cannot reject cached display: {:?}",
                settings.failure
            );
            let request = retry(|| {
                handle.command(Command::Prompt {
                    session: session.clone(),
                    text: "use actual session settings".into(),
                    mode: PromptMode::Prompt,
                })
            });
            let outcome = request.wait_timeout(Duration::from_secs(10)).unwrap();
            assert!(
                matches!(outcome, RequestPoll::Ready(Ok(CommandResult::Delivered(_)))),
                "cached first input: {outcome:?}"
            );
            let settings = await_settings(handle, &session, |settings| {
                settings.operation.is_none() && settings.confirmed_lease.is_some()
            });
            assert!(settings.failure.is_none());
            assert_eq!(
                settings
                    .confirmed
                    .as_ref()
                    .and_then(|selection| selection.model.as_ref())
                    .map(|model| model.id.as_str()),
                Some("model-b")
            );
            // Delivered proves admission, not that the asynchronous peer has read
            // the frame. Observe the original prompt's result before inspecting wire counts.
            let batch = await_history(handle, &session, |batch| {
                text(batch, "fixture complete").is_some()
            });
            assert_eq!(batch.entries.iter().filter(|entry| matches!(&entry.kind,
            SessionEntryKind::Message(message) if message.role == MessageRole::User
                && message.blocks == vec![ContentBlock::Text("use actual session settings".into())]
        )).count(), 1);
            let frames = methods(&log);
            assert_eq!(
                frames
                    .iter()
                    .filter(|frame| frame["method"] == "initialize")
                    .count(),
                1
            );
            assert_eq!(
                frames
                    .iter()
                    .filter(|frame| frame["method"] == "session/new")
                    .count(),
                1
            );
            assert_eq!(
                frames
                    .iter()
                    .filter(|frame| frame["method"] == "session/prompt")
                    .count(),
                1
            );
            assert!(
                frames
                    .iter()
                    .all(|frame| frame["method"] != "session/set_config_option")
            );
        },
    );
}

#[test]
fn first_historical_input_loads_the_native_session_before_sending_exactly_once() {
    let directory = tempfile::tempdir().unwrap();
    let log = directory.path().join("methods.jsonl");
    with_workspace(logged_config("history-input", &log), |handle, workspace| {
        let session = discover_open(handle, workspace, &log);
        let request = retry(|| {
            handle.command(Command::Prompt {
                session: session.clone(),
                text: "new input after native restore".into(),
                mode: PromptMode::Prompt,
            })
        });
        let outcome = request.wait_timeout(Duration::from_secs(10)).unwrap();
        let RequestPoll::Ready(Ok(CommandResult::Delivered(receipt))) = outcome else {
            panic!("first restored input: {outcome:?}");
        };
        let settings = await_settings(handle, &session, |settings| {
            settings.operation.is_none()
                && settings.failure.is_none()
                && settings.confirmed_lease.is_some()
        });
        assert_eq!(settings.confirmed_lease, Some(receipt.lease));
        assert!(receipt.prompt_version.is_some());
        let batch = await_history(handle, &session, |batch| {
            text(batch, "fixture complete").is_some()
        });
        assert_eq!(
            text(&batch, "history answer 0").as_deref(),
            Some("history answer 0 after load")
        );
        assert_eq!(batch.entries.iter().filter(|entry| matches!(&entry.kind,
            SessionEntryKind::Message(message) if message.role == MessageRole::User
                && message.blocks == vec![ContentBlock::Text("new input after native restore".into())]
        )).count(), 1);
        let frames = methods(&log);
        let loads: Vec<_> = frames
            .iter()
            .filter(|frame| frame["method"] == "session/load")
            .collect();
        let prompts: Vec<_> = frames
            .iter()
            .filter(|frame| frame["method"] == "session/prompt")
            .collect();
        assert_eq!(loads.len(), 1);
        assert_eq!(prompts.len(), 1);
        assert_eq!(loads[0]["pid"], prompts[0]["pid"]);
        assert_eq!(loads[0]["params"]["sessionId"], "fixture-session");
        assert_eq!(prompts[0]["params"]["sessionId"], "fixture-session");
        assert_eq!(
            prompts[0]["params"]["prompt"][0]["text"],
            "new input after native restore"
        );
        assert!(frames.iter().all(|frame| frame["method"] != "session/new"));
        let load = frames
            .iter()
            .position(|frame| frame["method"] == "session/load")
            .unwrap();
        let prompt = frames
            .iter()
            .position(|frame| frame["method"] == "session/prompt")
            .unwrap();
        assert!(load < prompt);
    });
}

#[test]
fn last_historical_updates_survive_the_same_source_batch_as_physical_exit() {
    let directory = tempfile::tempdir().unwrap();
    let log = directory.path().join("methods.jsonl");
    with_workspace(logged_config("history-exit", &log), |handle, workspace| {
        let session = discover_open(handle, workspace, &log);
        let settings = attach(handle, &session);
        let before = await_history(handle, &session, |batch| {
            batch.entries.len() == 302
                && text(batch, "history answer 0").as_deref() == Some("history answer 0 after load")
        });
        let request = retry(|| {
            handle.command(Command::Settings {
                session: session.clone(),
                intent: SettingsIntent::Fenced {
                    fence: SessionSettingsFence::new(
                        settings.confirmed_lease.clone().unwrap(),
                        settings.session_settings.as_ref().unwrap().revision,
                    ),
                    change: SettingsChange::Model(ModelChoice {
                        provider: agent::KEY.into(),
                        id: "model-b".into(),
                    }),
                },
            })
        });
        let outcome = request.wait_timeout(Duration::from_secs(10)).unwrap();
        assert!(
            matches!(
                outcome,
                RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
            ),
            "original setter: {outcome:?}"
        );
        let after = await_history(handle, &session, |batch| {
            text(batch, "history answer 0").as_deref()
                == Some("history answer 0 after load before exit")
        });
        assert_eq!(after.entries.len(), before.entries.len());
        assert_eq!(after.leaf_id, before.leaf_id);
        assert_eq!(
            after
                .entries
                .iter()
                .map(|entry| &entry.meta.id)
                .collect::<Vec<_>>(),
            before
                .entries
                .iter()
                .map(|entry| &entry.meta.id)
                .collect::<Vec<_>>()
        );
        let tool = after
            .entries
            .iter()
            .find_map(|entry| match &entry.kind {
                SessionEntryKind::Message(message) if message.role == MessageRole::ToolResult => {
                    Some(message)
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(tool.state, Some(ActivityState::Succeeded));
        assert_eq!(
            tool.blocks,
            vec![ContentBlock::Text("final history".into())]
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let request = retry(|| {
                handle.query(Query::Session {
                    session: session.clone(),
                })
            });
            let outcome = request.wait_timeout(Duration::from_secs(5)).unwrap();
            if matches!(outcome, RequestPoll::Ready(Ok(QueryResult::Session(ref snapshot))) if snapshot.generation.is_none())
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "exit did not detach runtime: {outcome:?}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            history(handle, &session),
            after,
            "last producer facts cannot require a query to the already-exited process"
        );
        assert!(
            methods(&log).iter().all(
                |frame| frame["method"] != "session/prompt" && frame["method"] != "session/new"
            )
        );
    });
}
