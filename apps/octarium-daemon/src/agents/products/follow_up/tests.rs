use std::{
    os::unix::fs::PermissionsExt as _,
    time::{Duration, Instant},
};

use octarium_api::snapshots::SessionSnapshot;
use octarium_api::{
    Command, CommandResult, Query, QueryResult, RequestPoll, WorkspaceKey, commands::PromptMode,
};
use octarium_codex::CodexConfig;
use octarium_domain::session::{
    PromptImage,
    conversation::TimelineItem,
    message::{ContentBlock, MessageRole},
};
use octarium_domain::workspace::{ProjectId, ProjectMetadata, WorkspaceDefinition, WorkspaceId};
use octarium_host::{LocalBackendHost, RuntimeDependencies, activate_for_desktop};
use octarium_store::persistence::{DraftStore, UiMetadataStore, UiStateV3};
#[test]
fn codex_follow_ups_are_visible_before_dispatch_and_land_once_in_order() {
    exercise_queue("codex", "follow-up");
}

#[test]
fn claude_follow_ups_are_visible_before_dispatch_and_land_once_in_order() {
    exercise_queue("claude", "follow-up");
}

#[test]
fn stop_clears_follow_ups_before_interrupt() {
    exercise_queue("codex", "active");
}

#[test]
fn failed_turn_retains_queue_until_explicit_resume() {
    exercise_queue("codex", "follow-up-failed");
}

#[test]
fn both_native_agents_publish_composer_permissions_and_mode_controls() {
    exercise_queue("codex", "permissions-approval");
    exercise_queue("claude", "permission");
}

fn exercise_queue(product: &str, mode: &str) {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("workspace");
    std::fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let project = ProjectId::from_persisted_path(&root).unwrap();
    let workspace = WorkspaceId::parse("queue-fixture").unwrap();
    let mut state = UiStateV3::default();
    state.project_order.push(project.clone());
    state.projects.insert(
        project.clone(),
        ProjectMetadata {
            id: project.clone(),
            display_name: "Queue fixture".into(),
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
            name: "Queue".into(),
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
    let launcher = directory.path().join(product);
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../agents")
        .join(product)
        .join("tests/support")
        .join(if product == "codex" {
            "app-server.mjs"
        } else {
            "claude.mjs"
        });
    std::fs::write(
        &launcher,
        format!(
            "#!/bin/sh\nexec node '{}' {mode} \"$@\"\n",
            script.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o700)).unwrap();
    let registration = if product == "codex" {
        super::super::codex::registration_on(CodexConfig::new(launcher), None)
    } else {
        super::super::claude::registration_on(
            octarium_claude::ClaudeConfig::new(launcher).with_native_home(directory.path()),
        )
    };
    let dependencies = RuntimeDependencies::from_registration(registration).unwrap();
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
        let approval = matches!(mode, "permission" | "permissions-approval");
        let _guard = approval.then(|| handle.permission_consumer(&workspace).unwrap());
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
                text: if approval { "use a tool" } else { "first" }.into(),
                mode: PromptMode::Prompt,
            })
        });
        let outcome = request.wait_timeout(Duration::from_secs(3)).unwrap();
        assert!(
            matches!(outcome, RequestPoll::Ready(Ok(CommandResult::Delivered(_)))),
            "{outcome:?}"
        );
        if approval {
            use octarium_domain::session::permission::PermissionDecision;
            let pending = await_snapshot(&handle, &session, |s| {
                !s.permissions.is_empty() && s.settings.confirmed_lease.is_some()
            });
            assert_eq!(pending.permissions.len(), 1);
            let request = pending.permissions[0].clone();
            assert!(request.accepts(&PermissionDecision::Select("allow".into())));
            let lease = pending.settings.confirmed_lease.unwrap();
            let action = retry(|| {
                handle.command(Command::DecidePermission {
                    lease: lease.clone(),
                    request: request.id.clone(),
                    decision: PermissionDecision::Select("allow".into()),
                })
            });
            let outcome = action.wait_timeout(Duration::from_secs(4)).unwrap();
            assert!(matches!(outcome, RequestPoll::Ready(Ok(_))), "{outcome:?}");
            let finished = await_snapshot(&handle, &session, |s| {
                s.permissions.is_empty() && !s.runtime.blocks_archive()
            });
            let control = finished
                .settings
                .controls
                .options
                .expect("Composer permission mode");
            assert!(control.enabled);
            assert!(control.choices.iter().any(|c| c.selected));
            assert!(control.choices.len() >= 3);
            let target = if product == "codex" {
                "Read Only"
            } else {
                "Plan"
            };
            let choice = control.choices.iter().find(|c| c.label == target).unwrap();
            let octarium_api::snapshots::SettingAction::Settings(intent) = &choice.action else {
                panic!("missing mode action")
            };
            let change = retry(|| {
                handle.command(Command::Settings {
                    session: session.clone(),
                    intent: intent.clone(),
                })
            });
            let outcome = change.wait_timeout(Duration::from_secs(4)).unwrap();
            assert!(
                matches!(outcome, RequestPoll::Ready(Ok(_))),
                "{product}: {outcome:?}"
            );
            await_snapshot(&handle, &session, |s| {
                s.settings
                    .controls
                    .options
                    .as_ref()
                    .is_some_and(|c| c.enabled && c.value == target)
            });
            return;
        }
        let active = await_snapshot(&handle, &session, |s| {
            users(s) == ["first"] && s.settings.operation.is_none()
        });
        assert!(
            active.settings.failure.is_none(),
            "{:?}",
            active.settings.failure
        );
        for text in ["with attachment", "next"] {
            let request = retry(|| {
                handle.command(Command::PromptWithImages {
                    session: session.clone(),
                    text: text.into(),
                    mode: PromptMode::FollowUp,
                    images: if text == "next" {
                        vec![]
                    } else {
                        vec![PromptImage {
                            mime_type: "image/png".into(),
                            data: "aGVsbG8=".into(),
                            display_name: None,
                        }]
                    },
                })
            });
            let outcome = request.wait_timeout(Duration::from_secs(3)).unwrap();
            assert!(
                matches!(outcome, RequestPoll::Ready(Ok(CommandResult::Delivered(_)))),
                "{outcome:?}"
            );
        }
        let queued = await_snapshot(&handle, &session, |s| {
            s.queue.len() == 2 && s.queue.iter().all(|q| q.mutable)
        });
        assert_eq!(users(&queued), ["first"]);
        if mode == "active" {
            let lease = queued.settings.confirmed_lease.unwrap();
            let stop = retry(|| {
                handle.command(Command::StopWork {
                    lease: lease.clone(),
                })
            });
            let result = stop.wait_timeout(Duration::from_secs(5)).unwrap();
            assert!(
                matches!(&result, RequestPoll::Ready(Ok(CommandResult::QueueControlled(r))) if r.clear.is_ok() && r.abort==Some(Ok(()))),
                "{result:?}"
            );
            let stopped = await_snapshot(&handle, &session, |s| {
                s.queue.is_empty() && !s.runtime.blocks_archive()
            });
            assert_eq!(users(&stopped), ["first"]);
            return;
        }
        std::fs::write(root.join("continue-turn-1"), "ok").unwrap();
        if mode == "follow-up-failed" {
            use octarium_api::commands::{QueueItemAction, QueueItemDisposition};
            use octarium_domain::session::queue::QueuePauseReason;
            let paused = await_snapshot(&handle, &session, |s| {
                s.queue_state
                    .is_some_and(|q| q.pause == Some(QueuePauseReason::TurnFailed))
                    && !s.runtime.blocks_archive()
            });
            assert_eq!(users(&paused), ["first"]);
            assert_eq!(paused.queue.len(), 2);
            let lease = paused.settings.confirmed_lease.unwrap();
            let resume = retry(|| {
                handle.command(Command::ChangeQueueItem {
                    lease: lease.clone(),
                    item: paused.queue[0].item.clone(),
                    action: QueueItemAction::Resume,
                })
            });
            let outcome = resume.wait_timeout(Duration::from_secs(5)).unwrap();
            assert!(
                matches!(&outcome,RequestPoll::Ready(Ok(CommandResult::QueueItemChanged(r))) if r.disposition==QueueItemDisposition::Applied),
                "{outcome:?}"
            );
        }
        let complete = await_snapshot(&handle, &session, |s| {
            s.queue.is_empty() && users(s).len() >= 3 && !s.runtime.blocks_archive()
        });
        assert_eq!(users(&complete), ["first", "with attachment", "next"]);
        assert!(complete.conversation.timeline.iter().any(|item| {
            let (TimelineItem::Message(m) | TimelineItem::HistoryMessage(m)) = item else {
                return false;
            };
            m.role == MessageRole::User && m.blocks.iter().any(|block| {
                matches!(block, ContentBlock::Image{data:Some(data),..} if data=="aGVsbG8=")
            })
        }));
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
fn snapshot(
    handle: &octarium_api::BackendHandle,
    session: &octarium_api::SessionKey,
) -> Box<SessionSnapshot> {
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
    snapshot
}
#[track_caller]
fn await_snapshot(
    handle: &octarium_api::BackendHandle,
    session: &octarium_api::SessionKey,
    ready: impl Fn(&SessionSnapshot) -> bool,
) -> Box<SessionSnapshot> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let snapshot = snapshot(handle, session);
        if ready(&snapshot) {
            return snapshot;
        }
        assert!(
            Instant::now() < deadline,
            "queue did not settle: rows {:?}, queue {}, state {:?}, settings {:?}, runtime {:?}",
            users(&snapshot),
            snapshot.queue.len(),
            snapshot.queue_state,
            snapshot.settings.operation,
            snapshot.runtime
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}
fn users(snapshot: &SessionSnapshot) -> Vec<String> {
    snapshot
        .conversation
        .timeline
        .iter()
        .filter_map(|item| match item {
            TimelineItem::Message(message) | TimelineItem::HistoryMessage(message)
                if message.role == MessageRole::User =>
            {
                Some(
                    message
                        .blocks
                        .iter()
                        .filter_map(|block| match block {
                            ContentBlock::Text(text) => Some(text.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join(""),
                )
            }
            _ => None,
        })
        .collect()
}
