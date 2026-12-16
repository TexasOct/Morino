//! The same registration seam used by Desktop, through the production Backend.
#[path = "backend_registration/exit_window.rs"]
mod exit_window;
#[path = "backend_registration/history.rs"]
mod history;
#[path = "support/installed_config.rs"]
mod installed_config;
#[path = "backend_registration/queue.rs"]
mod queue;
#[path = "backend_registration/settings.rs"]
mod settings;
use std::time::{Duration, Instant};

#[path = "support/registration.rs"]
mod agent;
use agent_client_protocol::AcpAgentConfig;
use octarium_agent_protocol::{AgentKey, AgentRegistration, AgentRegistry};
use octarium_api::{
    Command, CommandResult, Query, QueryResult, RequestPoll, WorkspaceKey, commands::PromptMode,
};
use octarium_domain::{
    ActivityKind, ActivityState, ConversationPhase,
    workspace::{ProjectId, ProjectMetadata, WorkspaceDefinition, WorkspaceId},
};
use octarium_host::{LocalBackendHost, RuntimeDependencies, activate_for_desktop};
use octarium_store::persistence::{DraftStore, UiMetadataStore, UiStateV3};

#[test]
fn first_image_prompt_waits_for_discovery_and_backend_rejects_invalid_content_before_send() {
    use octarium_domain::session::PromptImage;
    for mode in ["complete", "images"] {
        let config = AcpAgentConfig::new("python3").args([
            format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR")),
            mode.into(),
        ]);
        with_session(config, |handle, session| {
            let image = PromptImage {
                mime_type: "image/png".into(),
                data: "YQ==".into(),
                display_name: Some("preserved.png".into()),
            };
            let sent = retry(|| {
                handle.command(Command::PromptWithImages {
                    session: session.clone(),
                    text: String::new(),
                    images: vec![image.clone()],
                    mode: PromptMode::Prompt,
                })
            });
            let result = sent.wait_timeout(Duration::from_secs(5)).unwrap();
            if mode == "images" {
                assert!(
                    matches!(result, RequestPoll::Ready(Ok(CommandResult::Delivered(_)))),
                    "first image: {result:?}"
                );
            } else {
                assert!(
                    matches!(result, RequestPoll::Ready(Err(ref error)) if error.code == octarium_api::ErrorCode::Rejected && error.detail.contains("ImagesUnsupported")),
                    "unsupported image: {result:?}"
                );
                let query = retry(|| {
                    handle.query(Query::Session {
                        session: session.clone(),
                    })
                });
                let RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) =
                    query.wait_timeout(Duration::from_secs(3)).unwrap()
                else {
                    panic!("session unavailable")
                };
                assert!(snapshot.conversation.timeline.is_empty());
            }
            let settings = await_settings(handle, session, |s| {
                s.confirmed_lease.is_some() && s.operation.is_none()
            });
            let input_policy = settings.session_settings.unwrap().input.unwrap();
            assert_eq!(input_policy.images, mode == "images");
            if mode == "images" {
                let large_image = PromptImage {
                    mime_type: "image/png".into(),
                    data: "YQ==".repeat(512 * 1024).into(),
                    display_name: Some("large.png".into()),
                };
                let large = retry(|| {
                    handle.command(Command::PromptWithImages {
                        session: session.clone(),
                        text: String::new(),
                        images: vec![large_image.clone()],
                        mode: PromptMode::Prompt,
                    })
                });
                let result = large.wait_timeout(Duration::from_secs(5)).unwrap();
                assert!(
                    matches!(result, RequestPoll::Ready(Ok(CommandResult::Delivered(_)))),
                    "large >1 MiB image prompt: {result:?}"
                );
            }
            let max_bytes = input_policy.budget.unwrap().max_bytes;
            let oversized = retry(|| {
                handle.command(Command::PromptWithImages {
                    session: session.clone(),
                    text: "x".repeat(max_bytes),
                    images: vec![],
                    mode: PromptMode::Prompt,
                })
            });
            let result = oversized.wait_timeout(Duration::from_secs(5)).unwrap();
            assert!(
                matches!(result, RequestPoll::Ready(Err(ref error)) if error.code == octarium_api::ErrorCode::Rejected && error.detail.contains("ContentTooLarge")),
                "oversized prompt: {result:?}"
            );
        });
    }
}

#[test]
fn permissions_use_the_exact_live_lease_and_original_reply_completion_without_changing_settings() {
    use octarium_api::identity::RuntimeLease;
    use octarium_domain::session::permission::PermissionDecision;
    for option in ["allow", "deny"] {
        let config = AcpAgentConfig::new("python3").args([
            format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR")),
            "permission-interactive".into(),
        ]);
        with_session(config, |handle, session| {
            let _consumer = retry(|| handle.permission_consumer(&session.workspace));
            let sent = retry(|| {
                handle.command(Command::Prompt {
                    session: session.clone(),
                    text: "wait for permission".into(),
                    mode: PromptMode::Prompt,
                })
            });
            assert!(matches!(
                sent.wait_timeout(Duration::from_secs(5)).unwrap(),
                RequestPoll::Ready(Ok(CommandResult::Delivered(_)))
            ));
            let deadline = Instant::now() + Duration::from_secs(5);
            let snapshot = loop {
                let query = retry(|| {
                    handle.query(Query::Session {
                        session: session.clone(),
                    })
                });
                let RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) =
                    query.wait_timeout(Duration::from_secs(3)).unwrap()
                else {
                    panic!("session unavailable")
                };
                if !snapshot.permissions.is_empty() {
                    break snapshot;
                }
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(5));
            };
            let lease = RuntimeLease {
                service: handle.identity(),
                session: session.clone(),
                generation: snapshot.generation.unwrap(),
            };
            let request = snapshot.permissions[0].id.clone();
            let mut stale = lease.clone();
            stale.generation += 1;
            let refused = retry(|| {
                handle.command(Command::DecidePermission {
                    lease: stale.clone(),
                    request: request.clone(),
                    decision: PermissionDecision::Select(option.into()),
                })
            });
            assert!(matches!(
                refused.wait_timeout(Duration::from_secs(3)).unwrap(),
                RequestPoll::Ready(Err(_))
            ));
            let invalid = retry(|| {
                handle.command(Command::DecidePermission {
                    lease: lease.clone(),
                    request: request.clone(),
                    decision: PermissionDecision::Select("not-an-option".into()),
                })
            });
            assert!(
                matches!(invalid.wait_timeout(Duration::from_secs(3)).unwrap(), RequestPoll::Ready(Err(error)) if error.code == octarium_api::ErrorCode::Rejected)
            );
            let reply = retry(|| {
                handle.command(Command::DecidePermission {
                    lease: lease.clone(),
                    request: request.clone(),
                    decision: PermissionDecision::Select(option.into()),
                })
            });
            let outcome = reply.wait_timeout(Duration::from_secs(3)).unwrap();
            assert!(
                matches!(
                    outcome,
                    RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
                ),
                "reply outcome: {outcome:?}"
            );
            let duplicate = retry(|| {
                handle.command(Command::DecidePermission {
                    lease: lease.clone(),
                    request: request.clone(),
                    decision: PermissionDecision::Select(option.into()),
                })
            });
            assert!(
                matches!(duplicate.wait_timeout(Duration::from_secs(3)).unwrap(), RequestPoll::Ready(Err(error)) if error.code == octarium_api::ErrorCode::Rejected)
            );
            loop {
                let query = retry(|| {
                    handle.query(Query::Session {
                        session: session.clone(),
                    })
                });
                let RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) =
                    query.wait_timeout(Duration::from_secs(3)).unwrap()
                else {
                    panic!("session unavailable")
                };
                if snapshot.permissions.is_empty() {
                    break;
                }
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(5));
            }
            let settings = read_settings(handle, session);
            assert!(
                settings.failure.is_none(),
                "permission reply must not corrupt settings: {settings:?}"
            );
        });
    }
}

#[test]
fn registered_acp_bootstraps_and_delivers_the_first_prompt_without_a_model_catalog() {
    let config = AcpAgentConfig::new("python3").args([
        format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR")),
        "complete".into(),
    ]);
    assert_first_prompt(config, "fixture prompt", None);
}

#[test]
#[ignore = "explicit installed Codex ACP and current-provider model request in a disposable workspace"]
fn installed_codex_acp_registration_delivers_the_first_backend_prompt() {
    assert_first_prompt(
        installed_config::codex_config(),
        "This is a registration diagnostic in a disposable workspace. Execute exactly one shell command: printf octarium_acp_registration_probe. Do not inspect files, environment, configuration or network. Then briefly acknowledge completion.",
        Some("octarium_acp_registration_probe"),
    );
}

fn with_workspace(
    config: AcpAgentConfig,
    test: impl FnOnce(&octarium_api::BackendHandle, &octarium_api::WorkspaceKey),
) {
    with_workspace_registration(agent::registration(config), test);
}

fn with_workspace_registration(
    registration: AgentRegistration,
    test: impl FnOnce(&octarium_api::BackendHandle, &octarium_api::WorkspaceKey),
) {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("workspace");
    std::fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let project = ProjectId::from_persisted_path(&root).unwrap();
    let workspace = WorkspaceId::parse("acp-registration").unwrap();
    let mut state = UiStateV3::default();
    state.project_order.push(project.clone());
    state.projects.insert(
        project.clone(),
        ProjectMetadata {
            id: project.clone(),
            display_name: "ACP registration".into(),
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
            name: "ACP".into(),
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
    let mut registry = AgentRegistry::new();
    registry.register(registration).unwrap();
    let dependencies =
        RuntimeDependencies::from_registry(registry, AgentKey::new(agent::KEY)).unwrap();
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
        test(&handle, &workspace);
    }));
    let shutdown = host.shutdown(Duration::from_secs(5));
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
    shutdown.unwrap();
}

fn with_session(
    config: AcpAgentConfig,
    test: impl FnOnce(&octarium_api::BackendHandle, &octarium_api::SessionKey),
) {
    with_session_registration(agent::registration(config), test);
}

fn with_session_registration(
    registration: AgentRegistration,
    test: impl FnOnce(&octarium_api::BackendHandle, &octarium_api::SessionKey),
) {
    with_workspace_registration(registration, |handle, workspace| {
        let created = retry(|| {
            handle.command(Command::CreateSession {
                workspace: workspace.clone(),
            })
        });
        let RequestPoll::Ready(Ok(CommandResult::SessionCreated(session))) =
            created.wait_timeout(Duration::from_secs(25)).unwrap()
        else {
            panic!("session creation incomplete")
        };
        let until = Instant::now() + Duration::from_secs(25);
        loop {
            let settings = retry(|| {
                handle.query(Query::Settings {
                    session: session.clone(),
                })
            });
            if let RequestPoll::Ready(Ok(QueryResult::Settings(settings))) =
                settings.wait_timeout(Duration::from_secs(3)).unwrap()
                && settings.catalog_loaded
            {
                break;
            }
            assert!(Instant::now() < until, "ACP catalog did not settle");
            std::thread::sleep(Duration::from_millis(10));
        }
        test(handle, &session);
    });
}

fn assert_first_prompt(config: AcpAgentConfig, prompt: &str, marker: Option<&str>) {
    with_session(config, |handle, session| {
        let sent = retry(|| {
            handle.command(Command::Prompt {
                session: session.clone(),
                mode: PromptMode::Prompt,
                text: prompt.into(),
            })
        });
        let delivery = sent.wait_timeout(Duration::from_secs(45)).unwrap();
        assert!(
            matches!(
                delivery,
                RequestPoll::Ready(Ok(CommandResult::Delivered(_)))
            ),
            "first prompt failed: {delivery:?}"
        );
        let until = Instant::now() + Duration::from_secs(120);
        loop {
            let query = retry(|| {
                handle.query(Query::Session {
                    session: session.clone(),
                })
            });
            let RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) =
                query.wait_timeout(Duration::from_secs(3)).unwrap()
            else {
                panic!("session snapshot unavailable")
            };
            let succeeded = snapshot.conversation.activities.values().any(|a| a.kind == ActivityKind::Tool && a.state == ActivityState::Succeeded && marker.is_none_or(|marker| a.output.as_ref().is_some_and(|output| output.iter().any(|block| matches!(block, octarium_domain::session::message::ContentBlock::Text(text) if text.contains(marker))))));
            if snapshot.conversation.phase == ConversationPhase::Settled && succeeded {
                break;
            }
            assert!(
                Instant::now() < until,
                "ACP first prompt did not settle with completed tool output: {:?}",
                snapshot.conversation
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    });
}

fn read_settings(
    handle: &octarium_api::BackendHandle,
    session: &octarium_api::SessionKey,
) -> octarium_api::snapshots::SettingsSnapshot {
    let query = retry(|| {
        handle.query(Query::Settings {
            session: session.clone(),
        })
    });
    let RequestPoll::Ready(Ok(QueryResult::Settings(settings))) =
        query.wait_timeout(Duration::from_secs(3)).unwrap()
    else {
        panic!("settings snapshot unavailable")
    };
    *settings
}

fn await_settings(
    handle: &octarium_api::BackendHandle,
    session: &octarium_api::SessionKey,
    ready: impl Fn(&octarium_api::snapshots::SettingsSnapshot) -> bool,
) -> octarium_api::snapshots::SettingsSnapshot {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let settings = read_settings(handle, session);
        if ready(&settings) {
            return settings;
        }
        assert!(
            Instant::now() < deadline,
            "settings did not settle: {settings:?}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn automatic_connection_discovers_settings_without_prompt_and_fences_each_real_mutation() {
    use octarium_api::commands::{
        ModelChoice, SessionSettingsFence, SettingsChange, SettingsIntent, ThinkingChoice,
    };
    let config = AcpAgentConfig::new("python3").args([
        format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR")),
        "config-settings".into(),
    ]);
    with_session(config, |handle, session| {
        let before = await_settings(handle, session, |s| {
            s.confirmed_lease.is_some() && s.operation.is_none() && s.failure.is_none()
        });
        assert!(before.session_settings_required);
        assert_eq!(before.models.len(), 2);
        assert_eq!(before.models.len(), 2);
        assert_eq!(before.levels, [ThinkingChoice("quick".into())]);
        assert_eq!(
            before
                .confirmed
                .as_ref()
                .unwrap()
                .model
                .as_ref()
                .unwrap()
                .id,
            "model-b"
        );
        let query = retry(|| {
            handle.query(Query::Session {
                session: session.clone(),
            })
        });
        let RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) =
            query.wait_timeout(Duration::from_secs(3)).unwrap()
        else {
            panic!("session unavailable")
        };
        assert!(snapshot.conversation.timeline.is_empty());
        assert!(snapshot.conversation.activities.is_empty());
        let old_fence = SessionSettingsFence::new(
            before.confirmed_lease.clone().unwrap(),
            before.session_settings.as_ref().unwrap().revision,
        );
        let model = ModelChoice {
            provider: agent::KEY.into(),
            id: "model-a".into(),
        };
        let unfenced = retry(|| {
            handle.command(Command::Settings {
                session: session.clone(),
                intent: SettingsIntent::Model(model.clone()),
            })
        });
        assert!(
            matches!(unfenced.wait_timeout(Duration::from_secs(3)).unwrap(), RequestPoll::Ready(Err(error)) if error.code == octarium_api::ErrorCode::Rejected)
        );
        let changed = retry(|| {
            handle.command(Command::Settings {
                session: session.clone(),
                intent: SettingsIntent::Fenced {
                    fence: old_fence.clone(),
                    change: SettingsChange::Model(model.clone()),
                },
            })
        });
        let outcome = changed.wait_timeout(Duration::from_secs(3)).unwrap();
        assert!(
            matches!(
                outcome,
                RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
            ),
            "model outcome: {outcome:?}"
        );
        let after = await_settings(handle, session, |s| {
            s.operation.is_none()
                && s.failure.is_none()
                && s.confirmed
                    .as_ref()
                    .and_then(|s| s.model.as_ref())
                    .is_some_and(|m| m.id == "model-a")
        });
        assert_eq!(
            after.levels,
            [
                ThinkingChoice("balanced".into()),
                ThinkingChoice("deep".into())
            ]
        );
        let stale = retry(|| {
            handle.command(Command::Settings {
                session: session.clone(),
                intent: SettingsIntent::Fenced {
                    fence: old_fence.clone(),
                    change: SettingsChange::Thinking(ThinkingChoice("deep".into())),
                },
            })
        });
        assert!(
            matches!(stale.wait_timeout(Duration::from_secs(3)).unwrap(), RequestPoll::Ready(Err(error)) if error.code == octarium_api::ErrorCode::Rejected)
        );
        let fence = SessionSettingsFence::new(
            after.confirmed_lease.clone().unwrap(),
            after.session_settings.as_ref().unwrap().revision,
        );
        let changed = retry(|| {
            handle.command(Command::Settings {
                session: session.clone(),
                intent: SettingsIntent::Fenced {
                    fence: fence.clone(),
                    change: SettingsChange::Thinking(ThinkingChoice("deep".into())),
                },
            })
        });
        let outcome = changed.wait_timeout(Duration::from_secs(3)).unwrap();
        assert!(
            matches!(
                outcome,
                RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
            ),
            "thinking outcome: {outcome:?}"
        );
        let final_settings = await_settings(handle, session, |s| {
            s.operation.is_none()
                && s.failure.is_none()
                && s.confirmed
                    .as_ref()
                    .and_then(|s| s.thinking.as_ref())
                    .is_some_and(|v| v.0 == "deep")
        });
        assert!(final_settings.session_settings.unwrap().revision > fence.revision);
    });
}

#[test]
fn additional_session_options_are_live_fenced_mutations_not_offline_preferences() {
    use octarium_api::commands::{SessionSettingsFence, SettingsChange, SettingsIntent};
    use octarium_domain::session::settings::SessionOptionChange;
    for (mode, id, value) in [
        ("options", "config:fast-key", "true"),
        ("legacy-mode", "mode", "auto"),
    ] {
        let config = AcpAgentConfig::new("python3").args([
            format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR")),
            mode.into(),
        ]);
        with_session(config, |handle, session| {
            let connection = retry(|| {
                handle.command(Command::EnsureSessionRuntime {
                    session: session.clone(),
                })
            });
            assert!(matches!(
                connection.wait_timeout(Duration::from_secs(5)).unwrap(),
                RequestPoll::Ready(Ok(CommandResult::RuntimeAttached { .. }))
            ));
            let before = await_settings(handle, session, |s| {
                s.confirmed_lease.is_some() && s.operation.is_none() && s.failure.is_none()
            });
            let facts = before.session_settings.as_ref().unwrap();
            assert!(facts.options.iter().any(|option| option.id == id));
            let fence =
                SessionSettingsFence::new(before.confirmed_lease.clone().unwrap(), facts.revision);
            let change = SessionOptionChange::new(id, value);
            let naked = retry(|| {
                handle.command(Command::Settings {
                    session: session.clone(),
                    intent: SettingsIntent::Option(change.clone()),
                })
            });
            assert!(
                matches!(naked.wait_timeout(Duration::from_secs(3)).unwrap(), RequestPoll::Ready(Err(error)) if error.code == octarium_api::ErrorCode::Rejected)
            );
            let invalid = retry(|| {
                handle.command(Command::Settings {
                    session: session.clone(),
                    intent: SettingsIntent::Fenced {
                        fence: fence.clone(),
                        change: SettingsChange::Option(SessionOptionChange::new(
                            id,
                            "unadvertised",
                        )),
                    },
                })
            });
            assert!(
                matches!(invalid.wait_timeout(Duration::from_secs(3)).unwrap(), RequestPoll::Ready(Err(error)) if error.code == octarium_api::ErrorCode::Rejected)
            );
            let changed = retry(|| {
                handle.command(Command::Settings {
                    session: session.clone(),
                    intent: SettingsIntent::Fenced {
                        fence: fence.clone(),
                        change: SettingsChange::Option(change.clone()),
                    },
                })
            });
            let outcome = changed.wait_timeout(Duration::from_secs(3)).unwrap();
            assert!(
                matches!(
                    outcome,
                    RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
                ),
                "option mutation outcome: {outcome:?}"
            );
            let after = await_settings(handle, session, |s| {
                s.operation.is_none()
                    && s.failure.is_none()
                    && s.session_settings.as_ref().is_some_and(|facts| {
                        facts
                            .options
                            .iter()
                            .any(|option| option.id == id && option.current == value)
                    })
            });
            assert!(after.session_settings.as_ref().unwrap().revision > fence.revision);
            let stale = retry(|| {
                handle.command(Command::Settings {
                    session: session.clone(),
                    intent: SettingsIntent::Fenced {
                        fence: fence.clone(),
                        change: SettingsChange::Option(change.clone()),
                    },
                })
            });
            assert!(
                matches!(stale.wait_timeout(Duration::from_secs(3)).unwrap(), RequestPoll::Ready(Err(error)) if error.code == octarium_api::ErrorCode::Rejected)
            );
            let query = retry(|| {
                handle.query(Query::Session {
                    session: session.clone(),
                })
            });
            let RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) =
                query.wait_timeout(Duration::from_secs(3)).unwrap()
            else {
                panic!("session unavailable")
            };
            assert!(snapshot.conversation.timeline.is_empty());
        });
    }
}

fn retry<T>(mut operation: impl FnMut() -> Result<T, octarium_api::BackendError>) -> T {
    let until = Instant::now() + Duration::from_secs(3);
    loop {
        match operation() {
            Ok(value) => return value,
            Err(error) if error.code == octarium_api::ErrorCode::Busy => {
                assert!(Instant::now() < until, "Backend admission remained busy");
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(error) => panic!("Backend admission refused: {error:?}"),
        }
    }
}
