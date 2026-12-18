//! Explicit live-provider control through the production Backend host.
use super::*;

#[test]
#[ignore = "explicit current Codex configuration and real model request in a disposable workspace"]
fn installed_codex_command_completion_reaches_the_backend_snapshot() {
    assert_native_completion(
        "This is a completion diagnostic in a disposable directory. Execute exactly one shell command using exec_command: printf octarium_host_completion_probe. Do not inspect files, environment, network or configuration. If it returns a running process, wait for it with write_stdin. Then reply briefly with the exit code.",
        false,
        &[octarium_domain::ActivityState::Succeeded],
    );
}

#[test]
#[ignore = "explicit current Codex configuration and real background command in a disposable workspace"]
fn installed_codex_late_completion_updates_an_already_settled_backend_snapshot() {
    assert_native_completion(
        "This is a background completion diagnostic in a disposable directory. Execute exactly one command using exec_command: sleep 12; printf octarium_host_completion_probe. Set yield_time_ms to 1000, shell to bash, login to false and tty to false. Do not inspect files, environment, network or configuration. Do not poll or wait for the process. After exec_command yields its process ID, immediately finish your turn with a short acknowledgement.",
        true,
        &[octarium_domain::ActivityState::Succeeded],
    );
}

#[test]
#[ignore = "explicit current Codex configuration and real expected nonzero exit in a disposable workspace"]
fn installed_codex_nonzero_exit_reaches_the_backend_as_failed() {
    assert_native_completion(
        "This is an expected-failure completion diagnostic in a disposable directory. Use exec_command exactly once to execute: printf octarium_host_completion_probe; exit 7. Use bash with login false. Do not inspect files, environment, network or configuration. Do not retry or repair the expected nonzero exit. Briefly report exit code 7.",
        false,
        &[octarium_domain::ActivityState::Failed],
    );
}

#[test]
#[ignore = "explicit current Codex configuration and three real parallel commands in a disposable workspace"]
fn installed_codex_parallel_completions_update_each_original_backend_activity() {
    assert_native_completion(
        "This is a parallel completion diagnostic in a disposable directory. Issue exactly three independent exec_command calls together in one parallel batch, not one combined shell invocation: (1) sleep 12; printf octarium_host_completion_probe_a; (2) sleep 13; printf octarium_host_completion_probe_b; exit 7; (3) sleep 14; printf octarium_host_completion_probe_c. For each call set yield_time_ms 1000, shell bash, login false, tty false. Do not inspect files, environment, network or configuration. Do not poll or wait. After all three calls yield, immediately finish your turn with a short acknowledgement. Do not retry or repair exit 7.",
        true,
        &[
            octarium_domain::ActivityState::Succeeded,
            octarium_domain::ActivityState::Failed,
            octarium_domain::ActivityState::Succeeded,
        ],
    );
}

fn assert_native_completion(
    prompt: &str,
    expect_late: bool,
    expected: &[octarium_domain::ActivityState],
) {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("workspace");
    std::fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let project = ProjectId::from_persisted_path(&root).unwrap();
    let workspace = WorkspaceId::parse("native-completion").unwrap();
    let mut state = UiStateV3::default();
    state.project_order.push(project.clone());
    state.projects.insert(
        project.clone(),
        ProjectMetadata {
            id: project.clone(),
            display_name: "Native completion control".into(),
            description: None,
        },
    );
    state.workspace_order.push(workspace.clone());
    state.workspaces.insert(
        workspace.clone(),
        WorkspaceDefinition {
            id: workspace.clone(),
            project_id: project,
            checkout: None,
            name: "Native completion".into(),
            session_ids: vec![],
        },
    );
    state.snapshots.insert(
        workspace.clone(),
        octarium_store::workspaces::dock::WorkspaceSnapshot::for_workspace(
            workspace.clone(),
            &root,
        ),
    );
    let store = UiMetadataStore::new(directory.path().join("metadata.json"));
    store.save(&state).unwrap();
    let drafts = DraftStore::for_metadata_path(store.path());
    let adopted = activate_for_desktop(&store, &drafts).unwrap();
    let workspace = WorkspaceKey {
        backend: adopted.backend_id,
        workspace,
    };
    let native = std::env::var("MORINO_CODEX_PATH").unwrap_or_else(|_| "codex".into());
    let mut registry = octarium_agent_protocol::AgentRegistry::new();
    registry
        .register(registration::registration(
            CodexConfig::new(native).with_startup_timeout(Duration::from_secs(20)),
        ))
        .unwrap();
    let dependencies = RuntimeDependencies::from_registry(
        registry,
        octarium_agent_protocol::AgentKey::new("codex"),
    )
    .unwrap();
    let mut host = LocalBackendHost::open_with_runtime_dependencies(
        &store,
        &drafts,
        Some(workspace.clone()),
        None,
        dependencies,
    )
    .unwrap();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let handle = host.handle().unwrap();
        let created = retry(|| {
            handle.command(Command::CreateSession {
                workspace: workspace.clone(),
            })
        });
        let RequestPoll::Ready(Ok(CommandResult::SessionCreated(session))) =
            created.wait_timeout(Duration::from_secs(25)).unwrap()
        else {
            panic!("create incomplete")
        };
        let until = Instant::now() + Duration::from_secs(25);
        loop {
            let query = retry(|| {
                handle.query(Query::Settings {
                    session: session.clone(),
                })
            });
            if let RequestPoll::Ready(Ok(QueryResult::Settings(settings))) =
                query.wait_timeout(Duration::from_secs(3)).unwrap()
                && settings.catalog_loaded
            {
                break;
            }
            assert!(Instant::now() < until, "native catalog did not settle");
            std::thread::sleep(Duration::from_millis(10));
        }
        let request = retry(|| {
            handle.command(Command::Prompt {
                session: session.clone(),
                mode: PromptMode::Prompt,
                text: prompt.into(),
            })
        });
        assert!(matches!(
            request.wait_timeout(Duration::from_secs(25)).unwrap(),
            RequestPoll::Ready(Ok(CommandResult::Delivered(_)))
        ));
        let until = Instant::now() + Duration::from_secs(120);
        let mut returned_tool_ids = None;
        loop {
            let query = retry(|| {
                handle.query(Query::Session {
                    session: session.clone(),
                })
            });
            let RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) =
                query.wait_timeout(Duration::from_secs(3)).unwrap()
            else {
                panic!("snapshot missing")
            };
            let tools: Vec<_> = snapshot
                .conversation
                .activities
                .values()
                .filter(|activity| activity.kind == octarium_domain::ActivityKind::Tool)
                .collect();
            let result_count = snapshot
                .conversation
                .timeline
                .iter()
                .filter(|row| {
                    matches!(row,
                    octarium_domain::TimelineItem::HistoryMessage(message)
                    if message.role == octarium_domain::session::message::MessageRole::ToolResult
                        && message.plain_text().contains("octarium_host_completion_probe"))
                })
                .count();
            if expect_late
                && tools.len() == expected.len()
                && tools
                    .iter()
                    .all(|activity| activity.state == octarium_domain::ActivityState::Succeeded)
                && result_count == 0
                && returned_tool_ids.is_none()
            {
                assert_ne!(
                    snapshot.conversation.phase,
                    octarium_domain::ConversationPhase::Settled,
                    "invocation return must finish the tools before turn settlement"
                );
                assert!(
                    tools
                        .iter()
                        .all(|activity| activity.execution_duration.is_none()),
                    "a returned invocation has no native process execution duration yet"
                );
                let ids = snapshot
                    .conversation
                    .activities
                    .iter()
                    .filter(|(_, activity)| activity.kind == octarium_domain::ActivityKind::Tool)
                    .map(|(id, _)| id.clone())
                    .collect::<std::collections::BTreeSet<_>>();
                assert!(
                    ids.iter()
                        .all(|id| snapshot.conversation.tool_timings.get(id).is_some_and(
                            |observed| matches!(
                                observed.timing,
                                octarium_domain::session::activity::ActivityTiming::Completed { .. }
                            )
                        )),
                    "invocation return must stop the local running clocks"
                );
                returned_tool_ids = Some(ids);
                eprintln!(
                    "native invocation return reached Backend before process exit and turn settlement"
                );
            }
            if snapshot.conversation.phase == octarium_domain::ConversationPhase::Settled
                && tools.len() == expected.len()
                && expected.iter().all(|state| {
                    tools
                        .iter()
                        .filter(|activity| activity.state == *state)
                        .count()
                        == expected.iter().filter(|other| *other == state).count()
                })
                && result_count == expected.len()
            {
                assert_eq!(
                    snapshot
                        .conversation
                        .timeline
                        .iter()
                        .filter(|row| matches!(row,
                    octarium_domain::TimelineItem::HistoryMessage(message)
                    if message.role == octarium_domain::session::message::MessageRole::ToolResult
                        && message.plain_text().contains("octarium_host_completion_probe")))
                        .count(),
                    expected.len(),
                    "each completed activity must have its own real tool result"
                );
                eprintln!(
                    "native Backend completion observed: {} tools in {expected:?}",
                    tools.len(),
                );
                assert!(
                    !expect_late || returned_tool_ids.is_some(),
                    "the returned invocations must already be completed before the native process exits"
                );
                if let Some(ids) = returned_tool_ids {
                    let final_ids = snapshot
                        .conversation
                        .activities
                        .iter()
                        .filter(|(_, activity)| {
                            activity.kind == octarium_domain::ActivityKind::Tool
                        })
                        .map(|(id, _)| id.clone())
                        .collect::<std::collections::BTreeSet<_>>();
                    assert_eq!(
                        ids, final_ids,
                        "completion must update the original activities"
                    );
                }
                break;
            }
            assert!(
                Instant::now() < until,
                "native completion did not reach Backend: phase={:?}, tool_states={:?}",
                snapshot.conversation.phase,
                tools
                    .iter()
                    .map(|activity| activity.state)
                    .collect::<Vec<_>>()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }));
    let shutdown = host.shutdown(Duration::from_secs(5));
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
    shutdown.unwrap();
}
