#![cfg(unix)]
//! Actual public Backend composition using a test-only Codex registration.
use octarium_domain::session::projection::StreamingBlock;
#[path = "support/registration.rs"]
mod registration;
use std::{
    os::unix::fs::PermissionsExt as _,
    time::{Duration, Instant},
};

use octarium_api::{
    Command, CommandResult, Query, QueryResult, RequestPoll, WorkspaceKey, commands::PromptMode,
};
use octarium_codex::CodexConfig;
use octarium_domain::workspace::{ProjectId, ProjectMetadata, WorkspaceDefinition, WorkspaceId};
use octarium_host::{LocalBackendHost, RuntimeDependencies, activate_for_desktop};
use octarium_store::persistence::{
    ActivationV1, DraftStore, UiMetadataStore, UiStateV3, read_generation,
};

#[path = "backend_registration/installed.rs"]
mod installed;

#[test]
fn actual_backend_accepts_codex_registration_and_normalized_reply_without_pi() {
    assert_backend_first_send("rich");
}

#[test]
fn actual_backend_stop_interrupts_codex_without_queue_custody() {
    assert_backend_first_send("active-held");
}

#[test]
fn actual_backend_stop_retains_codex_interrupt_rejection() {
    assert_backend_first_send("active-refused");
}

#[test]
fn startup_logs_stay_out_of_codex_first_send() {
    assert_backend_first_send("rich-startup-warning");
}

fn assert_backend_first_send(mode: &str) {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("workspace");
    std::fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let project = ProjectId::from_persisted_path(&root).unwrap();
    let workspace = WorkspaceId::parse("codex-fixture").unwrap();
    let mut state = UiStateV3::default();
    state.project_order.push(project.clone());
    state.projects.insert(
        project.clone(),
        ProjectMetadata {
            id: project.clone(),
            display_name: "Codex fixture".into(),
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
            name: "Codex".into(),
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
    let rollback = std::fs::read(store.path()).unwrap();
    let drafts = DraftStore::for_metadata_path(store.path());
    let adopted = activate_for_desktop(&store, &drafts).unwrap();
    let workspace = WorkspaceKey {
        backend: adopted.backend_id,
        workspace,
    };
    let launcher = directory.path().join("codex");
    let script =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/app-server.mjs");
    std::fs::write(
        &launcher,
        format!("#!/bin/sh\nexec node '{}' {mode}\n", script.display()),
    )
    .unwrap();
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o700)).unwrap();
    let registration = registration::registration(CodexConfig::new(launcher));
    assert_eq!(registration.profile.identity().key.as_str(), "codex");
    let mut registry = octarium_agent_protocol::AgentRegistry::new();
    registry.register(registration).unwrap();
    assert_eq!(registry.len(), 1, "no Pi implementation is composed");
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
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let handle = host.handle().unwrap();
        let create = retry(|| {
            handle.command(Command::CreateSession {
                workspace: workspace.clone(),
            })
        });
        let RequestPoll::Ready(Ok(CommandResult::SessionCreated(session))) =
            create.wait_timeout(Duration::from_secs(3)).unwrap()
        else {
            panic!("create did not complete")
        };
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            let query = retry(|| {
                handle.query(Query::Settings {
                    session: session.clone(),
                })
            });
            if let RequestPoll::Ready(Ok(QueryResult::Settings(settings))) =
                query.wait_timeout(Duration::from_secs(2)).unwrap()
                && settings.catalog_loaded
            {
                break;
            }
            assert!(Instant::now() < until, "offline catalog did not settle");
            std::thread::sleep(Duration::from_millis(2));
        }
        let request = retry(|| {
            handle.command(Command::Prompt {
                session: session.clone(),
                text: "hello Codex".into(),
                mode: PromptMode::Prompt,
            })
        });
        let outcome = request.wait_timeout(Duration::from_secs(3)).unwrap();
        assert!(
            matches!(outcome, RequestPoll::Ready(Ok(CommandResult::Delivered(_)))),
            "prompt outcome: {outcome:?}"
        );
        if mode.starts_with("active") {
            let until = Instant::now() + Duration::from_secs(3);
            let lease = loop {
                let query = retry(|| {
                    handle.query(Query::Session {
                        session: session.clone(),
                    })
                });
                let snapshot = query.wait_timeout(Duration::from_secs(2)).unwrap();
                if let RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) = &snapshot
                    && snapshot.settings.operation.is_none()
                    && snapshot.conversation.streaming.as_ref().is_some_and(|stream| stream.blocks.values().any(|block|
                        matches!(block, StreamingBlock::Text(text) if text == "Codex fixture reply")))
                    && let Some(lease) = snapshot.settings.confirmed_lease.clone()
                {
                    break lease;
                }
                assert!(
                    Instant::now() < until,
                    "active turn not projected: {snapshot:?}"
                );
                std::thread::sleep(Duration::from_millis(2));
            };
            let clear = retry(|| {
                handle.command(Command::ClearQueue {
                    lease: lease.clone(),
                })
            });
            assert!(
                matches!(clear.wait_timeout(Duration::from_secs(3)).unwrap(),
                RequestPoll::Ready(Err(error)) if error.code == octarium_api::ErrorCode::Unsupported),
                "explicit queue clearing must remain unsupported"
            );
            let stop = retry(|| {
                handle.command(Command::StopWork {
                    lease: lease.clone(),
                })
            });
            if mode == "active-held" {
                let until = Instant::now() + Duration::from_secs(3);
                while !root.join("native-interrupt-requests.jsonl").exists() {
                    assert!(Instant::now() < until, "native interrupt was never sent");
                    std::thread::sleep(Duration::from_millis(2));
                }
                assert!(
                    matches!(
                        stop.wait_timeout(Duration::from_millis(30)).unwrap(),
                        RequestPoll::Pending
                    ),
                    "transport acceptance is not Stop completion"
                );
                std::fs::write(root.join("ack-interrupt"), "release").unwrap();
            }
            let outcome = stop.wait_timeout(Duration::from_secs(3)).unwrap();
            if mode == "active-refused" {
                assert!(
                    matches!(&outcome, RequestPoll::Ready(Ok(CommandResult::QueueControlled(receipt)))
                    if receipt.clear.is_ok() && matches!(&receipt.abort, Some(Err(error))
                        if error.code == octarium_api::ErrorCode::Rejected && error.detail.contains("fixture interruption refused"))),
                    "native interruption refusal must remain an abort error: {outcome:?}"
                );
                assert_eq!(
                    std::fs::read_to_string(root.join("native-interrupt-requests.jsonl"))
                        .unwrap()
                        .lines()
                        .count(),
                    1
                );
                return;
            }
            assert!(
                matches!(&outcome, RequestPoll::Ready(Ok(CommandResult::QueueControlled(receipt)))
                if receipt.kind == octarium_api::QueueControlKind::StopWork
                    && receipt.lease == lease && receipt.clear.is_ok() && receipt.abort == Some(Ok(()))),
                "Codex Stop must acknowledge interruption without queue support: {outcome:?}"
            );
            let until = Instant::now() + Duration::from_secs(3);
            loop {
                let query = retry(|| {
                    handle.query(Query::Session {
                        session: session.clone(),
                    })
                });
                let snapshot = query.wait_timeout(Duration::from_secs(2)).unwrap();
                if let RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) = &snapshot
                    && snapshot.conversation.phase == octarium_domain::ConversationPhase::Settled
                    && snapshot.conversation.timeline.iter().any(|row| matches!(row,
                        octarium_domain::TimelineItem::Message(message) | octarium_domain::TimelineItem::HistoryMessage(message)
                            if message.was_aborted() && message.plain_text() == "Codex fixture reply"))
                {
                    assert_eq!(snapshot.generation, Some(lease.generation), "Stop must not dispose the process");
                    break;
                }
                assert!(
                    Instant::now() < until,
                    "interrupted turn not projected: {snapshot:?}"
                );
                std::thread::sleep(Duration::from_millis(2));
            }
            let interrupts: Vec<serde_json::Value> =
                std::fs::read_to_string(root.join("native-interrupt-requests.jsonl"))
                    .unwrap()
                    .lines()
                    .map(|line| serde_json::from_str(line).unwrap())
                    .collect();
            assert_eq!(
                interrupts.len(),
                1,
                "one native interruption, no queue commands"
            );
            assert_eq!(interrupts[0]["params"]["threadId"], "native-thread");
            assert_eq!(interrupts[0]["params"]["turnId"], "turn-1");
            // A settled Stop is acknowledged locally and must not interrupt a stale turn.
            let idle = retry(|| {
                handle.command(Command::StopWork {
                    lease: lease.clone(),
                })
            });
            let outcome = idle.wait_timeout(Duration::from_secs(3)).unwrap();
            assert!(
                matches!(&outcome, RequestPoll::Ready(Ok(CommandResult::QueueControlled(receipt)))
                if receipt.clear.is_ok() && receipt.abort == Some(Ok(()))),
                "idle Stop: {outcome:?}"
            );
            assert_eq!(
                std::fs::read_to_string(root.join("native-interrupt-requests.jsonl"))
                    .unwrap()
                    .lines()
                    .count(),
                1
            );
            return;
        }
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            let query = retry(|| {
                handle.query(Query::Session {
                    session: session.clone(),
                })
            });
            let result = query.wait_timeout(Duration::from_secs(2)).unwrap();
            if let RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) = &result
                && snapshot
                    .conversation
                    .usage
                    .as_ref()
                    .is_some_and(|usage| usage.last.total == 28)
                && snapshot.conversation.plan.is_some()
                && snapshot
                    .conversation
                    .streaming
                    .as_ref()
                    .is_some_and(|stream| {
                        stream.blocks.values().any(|block|
                    matches!(block, StreamingBlock::Text(text) if text=="Codex fixture reply"))
                    })
            {
                if mode == "rich-startup-warning" {
                    assert!(
                        !format!("{:?}", snapshot.conversation.timeline)
                            .contains("fixture startup warning")
                    );
                }
                assert!(
                    snapshot
                        .conversation
                        .activities
                        .values()
                        .any(
                            |activity| activity.kind == octarium_domain::ActivityKind::Tool
                                && activity.state == octarium_domain::ActivityState::Succeeded
                        )
                );
                assert!(snapshot.conversation.timeline.iter().any(|row| matches!(row, octarium_domain::TimelineItem::HistoryMessage(message)
                    if message.blocks.iter().any(|block| matches!(block, octarium_domain::session::message::ContentBlock::Thinking(text) if text=="Inspect the fixture")))));
                assert!(
                    !snapshot
                        .conversation
                        .timeline
                        .iter()
                        .any(|row| matches!(row, octarium_domain::TimelineItem::Unknown(_))),
                    "known Codex notifications leaked into transcript"
                );
                let usage = snapshot.conversation.usage.as_ref().unwrap();
                assert_eq!(snapshot.conversation.context_tokens, Some(28));
                assert_eq!(usage.total.total, 28);
                assert_eq!(usage.context_window, Some(1000));
                assert_eq!(usage.last.cached_input, 5);
                assert_eq!(usage.last.reasoning_output, 3);
                let plan = snapshot.conversation.plan.as_ref().unwrap();
                assert_eq!(plan.steps.len(), 2);
                assert_eq!(
                    plan.steps[1].status,
                    octarium_domain::session::plan::PlanStepStatus::Running
                );
                assert!(snapshot.conversation.timeline.iter().any(|row| matches!(row,
                    octarium_domain::TimelineItem::Compaction(item) if item.summary.is_none() && item.state == octarium_domain::ActivityState::Succeeded)));
                break;
            }
            assert!(
                Instant::now() < until,
                "live neutral projection not visible: {result:?}"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        std::fs::write(root.join("continue-turn-1"), "release").unwrap();
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            let query = retry(|| {
                handle.query(Query::Session {
                    session: session.clone(),
                })
            });
            let snapshot = query.wait_timeout(Duration::from_secs(2)).unwrap();
            if let RequestPoll::Ready(Ok(QueryResult::Session(ref snapshot))) = snapshot
                && snapshot.conversation.timeline.iter().any(|row| matches!(row,
                    octarium_domain::TimelineItem::HistoryMessage(message) if message.blocks.iter().any(|block| matches!(block, octarium_domain::session::message::ContentBlock::Text(text) if text=="Codex fixture reply"))))
            { break; }
            assert!(
                Instant::now() < until,
                "normalized reply not projected: {snapshot:?}"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        // Parent settlement while settings/history still drain is not authority
        // for automatic disposal. Confirm readiness, then explicitly release the
        // physical generation before proving native continuation.
        let until = Instant::now() + Duration::from_secs(3);
        let lease = loop {
            let query = retry(|| {
                handle.query(Query::Session {
                    session: session.clone(),
                })
            });
            let snapshot = query.wait_timeout(Duration::from_secs(2)).unwrap();
            if let RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) = &snapshot
                && snapshot.settings.operation.is_none()
                && snapshot.conversation.phase == octarium_domain::ConversationPhase::Settled
                && let Some(lease) = snapshot.settings.confirmed_lease.clone()
            {
                assert!(
                    snapshot.summary.session_file.is_none(),
                    "opaque native identity is not a legacy file"
                );
                break lease;
            }
            assert!(
                Instant::now() < until,
                "Codex did not finish attached synchronization: {snapshot:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        let activation = ActivationV1::new(host.generation().into(), host.backend_id().clone());
        let binding = || {
            read_generation(host.paths(), &activation)
                .unwrap()
                .backend_state
                .session_bindings[&session.session]
                .clone()
        };
        let native = binding();
        assert_eq!(native.session_id, session.session);
        assert_eq!(native.workspace_id, workspace.workspace);
        assert_eq!(native.agent.as_str(), "codex");
        assert_eq!(
            native.native.session_id,
            octarium_domain::SessionId::new("native-thread")
        );
        assert_ne!(native.session_id, native.native.session_id);
        assert!(native.native.locator.as_file().is_none());
        let release = retry(|| {
            handle.command(Command::ReleaseSession {
                lease: lease.clone(),
            })
        });
        let released = release.wait_timeout(Duration::from_secs(3)).unwrap();
        assert!(
            matches!(released, RequestPoll::Ready(Ok(CommandResult::Released { lease: ref actual })) if actual == &lease),
            "explicit release: {released:?}"
        );
        let query = retry(|| {
            handle.query(Query::Session {
                session: session.clone(),
            })
        });
        let RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) =
            query.wait_timeout(Duration::from_secs(2)).unwrap()
        else {
            panic!("released snapshot unavailable")
        };
        assert_eq!(snapshot.generation, None);
        assert!(snapshot.summary.session_file.is_none());
        assert_eq!(binding(), native);
        let request = retry(|| {
            handle.command(Command::Prompt {
                session: session.clone(),
                text: "second turn".into(),
                mode: PromptMode::Prompt,
            })
        });
        let outcome = request.wait_timeout(Duration::from_secs(3)).unwrap();
        assert!(
            matches!(outcome, RequestPoll::Ready(Ok(CommandResult::Delivered(_)))),
            "resumed prompt: {outcome:?}"
        );
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            let query = retry(|| {
                handle.query(Query::Session {
                    session: session.clone(),
                })
            });
            let snapshot = query.wait_timeout(Duration::from_secs(2)).unwrap();
            if let RequestPoll::Ready(Ok(QueryResult::Session(snapshot)))=&snapshot
                && snapshot.conversation.usage.as_ref().is_some_and(|usage| usage.total.total == 56)
                && snapshot.conversation.timeline.iter().filter(|row|matches!(row,octarium_domain::TimelineItem::HistoryMessage(message) if message.plain_text()=="Codex fixture reply")).count()==2 {
                    assert!(snapshot.generation.is_some_and(|generation| generation > lease.generation));
                    assert!(snapshot.summary.session_file.is_none());
                    assert_eq!(binding(), native);
                    assert_eq!(snapshot.conversation.context_tokens, Some(28));
                    assert_eq!(snapshot.conversation.timeline.iter().filter(|row| matches!(row, octarium_domain::TimelineItem::Compaction(_))).count(), 2);
                    assert!(!snapshot.conversation.timeline.iter().any(|row| matches!(row, octarium_domain::TimelineItem::Unknown(_))));
                    break;
                }
            assert!(
                Instant::now() < until,
                "resumed history not projected: {snapshot:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        // Seeing the resumed answer and usage is not the end of the native
        // turn or settings/history synchronization. Release generation 2 just
        // as explicitly as generation 1 before asking the host to retire.
        let until = Instant::now() + Duration::from_secs(3);
        let resumed_lease = loop {
            let query = retry(|| {
                handle.query(Query::Session {
                    session: session.clone(),
                })
            });
            let snapshot = query.wait_timeout(Duration::from_secs(2)).unwrap();
            if let RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) = &snapshot
                && snapshot.settings.operation.is_none()
                && snapshot.conversation.phase == octarium_domain::ConversationPhase::Settled
                && let Some(resumed) = snapshot.settings.confirmed_lease.clone()
            {
                assert!(resumed.generation > lease.generation);
                break resumed;
            }
            assert!(
                Instant::now() < until,
                "resumed Codex did not finish attached synchronization: {snapshot:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        let release = retry(|| {
            handle.command(Command::ReleaseSession {
                lease: resumed_lease.clone(),
            })
        });
        let released = release.wait_timeout(Duration::from_secs(3)).unwrap();
        assert!(
            matches!(released, RequestPoll::Ready(Ok(CommandResult::Released { lease: ref actual })) if actual == &resumed_lease),
            "explicit resumed release: {released:?}"
        );
        let query = retry(|| {
            handle.query(Query::Session {
                session: session.clone(),
            })
        });
        let RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) =
            query.wait_timeout(Duration::from_secs(2)).unwrap()
        else {
            panic!("resumed release snapshot unavailable")
        };
        assert_eq!(snapshot.generation, None);
        assert_eq!(binding(), native);
        let startup: Vec<serde_json::Value> =
            std::fs::read_to_string(root.join("native-startup-requests.jsonl"))
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
        assert_eq!(
            startup
                .iter()
                .map(|request| request["method"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["thread/start", "thread/resume"]
        );
        assert_eq!(startup[1]["params"]["threadId"], "native-thread");
        assert_eq!(
            std::fs::read(store.path()).unwrap(),
            rollback,
            "legacy metadata remains read-only"
        );
    }));
    let shutdown = host.shutdown(Duration::from_secs(3));
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
    shutdown.unwrap();
}

fn retry<T>(mut operation: impl FnMut() -> Result<T, octarium_api::BackendError>) -> T {
    let until = Instant::now() + Duration::from_secs(3);
    loop {
        match operation() {
            Ok(value) => return value,
            Err(error) if error.code == octarium_api::ErrorCode::Busy => {
                assert!(Instant::now() < until);
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(error) => panic!("admission failed: {error:?}"),
        }
    }
}
