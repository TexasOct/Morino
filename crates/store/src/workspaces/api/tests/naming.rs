//! Durable naming fences and strict legacy backend upgrade through real readers.
use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{Arc, Barrier},
};

use morino_api::{
    BackendId, ErrorCode,
    commands::CommandResult,
    identity::{SessionKey, WorkspaceKey},
};
use morino_domain::workspace::WorkspaceNameProvenance;

use super::*;

#[test]
fn independent_adapters_reread_membership_and_stale_name_cas_writes_nothing() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("project");
    fs::create_dir(&root).unwrap();
    let (first, paths) = open(dir.path(), "two-adapters");
    let workspace = register_project_with_workspace(&first, root, "Project", None);
    let second =
        WorkspaceRegistryAdapter::open_published(paths.clone(), "two-adapters", backend_id())
            .unwrap();
    let naming = first.workspace_naming(&workspace.id).unwrap();
    let member = SessionId::new("concurrent-admission");
    second
        .assign_session(&workspace.id, member.clone())
        .unwrap();
    first
        .rename_workspace(&workspace.id, naming.revision, "Accepted".into())
        .unwrap();
    let before = shard_bytes(&paths, "two-adapters");
    let error = second
        .rename_workspace(&workspace.id, naming.revision, "Stale".into())
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::StaleRevision);
    assert_eq!(shard_bytes(&paths, "two-adapters"), before);
    let current =
        WorkspaceRegistryAdapter::open_published(paths, "two-adapters", backend_id()).unwrap();
    assert_eq!(
        current.registered(&workspace.id).unwrap().0.session_ids,
        vec![member]
    );
    assert_eq!(
        current.registered(&workspace.id).unwrap().0.name,
        "Accepted"
    );
    assert_eq!(
        current.workspace_naming(&workspace.id).unwrap().revision,
        naming.revision + 1
    );
}

#[test]
fn simultaneous_name_cas_has_one_durable_winner() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("project");
    fs::create_dir(&root).unwrap();
    let (first, paths) = open(dir.path(), "rename-race");
    let workspace = register_project_with_workspace(&first, root, "Project", None);
    let second =
        WorkspaceRegistryAdapter::open_published(paths.clone(), "rename-race", backend_id())
            .unwrap();
    let naming = first.workspace_naming(&workspace.id).unwrap();
    let barrier = Arc::new(Barrier::new(2));
    let workers = [first, second]
        .into_iter()
        .zip(["Alpha", "Beta"])
        .map(|(adapter, name)| {
            let barrier = Arc::clone(&barrier);
            let id = workspace.id.clone();
            let revision = naming.revision;
            std::thread::spawn(move || {
                barrier.wait();
                adapter.rename_workspace(&id, revision, name.into())
            })
        })
        .collect::<Vec<_>>();
    let results = workers
        .into_iter()
        .map(|worker| worker.join().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    assert_eq!(
        results
            .iter()
            .filter(|result| result
                .as_ref()
                .is_err_and(|error| error.code == ErrorCode::StaleRevision))
            .count(),
        1
    );
    let restored =
        WorkspaceRegistryAdapter::open_published(paths, "rename-race", backend_id()).unwrap();
    assert_eq!(
        restored.workspace_naming(&workspace.id).unwrap().revision,
        naming.revision + 1
    );
    assert!(
        ["Alpha", "Beta"].contains(&restored.registered(&workspace.id).unwrap().0.name.as_str())
    );
}

use unicode_segmentation::UnicodeSegmentation;

use crate::persistence::{AcceptedWorkspaceUserText, WorkspaceAutoNameOutcome};

fn placeholder(adapter: &WorkspaceRegistryAdapter, root: PathBuf) -> WorkspaceDefinition {
    let CommandResult::ProjectRegistered(project) = adapter
        .register_project(root, "Project".into(), None)
        .unwrap()
    else {
        panic!()
    };
    adapter.allocate_placeholder_workspace(&project.id).unwrap()
}

fn accepted(
    adapter: &WorkspaceRegistryAdapter,
    workspace: &WorkspaceDefinition,
    id: &str,
    text: &str,
) -> AcceptedWorkspaceUserText {
    let session = SessionId::new(id);
    let (_, epoch) = adapter
        .bind_session_launch(&workspace.id, session.clone(), Some("pi"), "pi")
        .unwrap();
    let workspace = WorkspaceKey {
        backend: backend_id(),
        workspace: workspace.id.clone(),
    };
    AcceptedWorkspaceUserText {
        workspace: workspace.clone(),
        session: SessionKey { workspace, session },
        membership_epoch: epoch,
        text: text.into(),
    }
}

fn applied_name(outcome: WorkspaceAutoNameOutcome) -> String {
    match outcome {
        WorkspaceAutoNameOutcome::Applied { name, naming } => {
            assert_eq!(naming.provenance, WorkspaceNameProvenance::FirstUserText);
            assert!(naming.auto_name_settled);
            name
        }
        other => panic!("expected applied, got {other:?}"),
    }
}

#[test]
fn placeholder_allocation_uses_default_name_with_distinct_ids() {
    let dir = tempdir().unwrap();
    let (adapter, paths) = open(dir.path(), "allocate");
    let first = placeholder(&adapter, dir.path().join("project"));
    let fence = adapter.workspace_naming(&first.id).unwrap();
    assert_eq!(first.name, "New workspace");
    assert_eq!(fence.provenance, WorkspaceNameProvenance::Placeholder);
    assert!(!fence.auto_name_settled);
    let manual = WorkspaceDefinition {
        id: WorkspaceId::new(),
        name: "New workspace".into(),
        ..first.clone()
    };
    adapter.register_workspace(manual.clone()).unwrap();
    let other =
        WorkspaceRegistryAdapter::open_published(paths.clone(), "allocate", backend_id()).unwrap();
    let barrier = Arc::new(Barrier::new(2));
    let workers = [adapter.clone(), other]
        .into_iter()
        .map(|adapter| {
            let project = first.project_id.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                adapter.allocate_placeholder_workspace(&project).unwrap()
            })
        })
        .collect::<Vec<_>>();
    let created = workers
        .into_iter()
        .map(|w| w.join().unwrap())
        .collect::<Vec<_>>();
    let names: Vec<_> = created.iter().map(|w| w.name.as_str()).collect();
    assert_eq!(names, ["New workspace", "New workspace"]);
    let ids: HashSet<_> = created
        .iter()
        .map(|w| w.id.clone())
        .chain([first.id.clone(), manual.id])
        .collect();
    assert_eq!(ids.len(), 4);
    let second_project = placeholder(&adapter, dir.path().join("other-project"));
    assert_eq!(second_project.name, "New workspace");
    let restored =
        WorkspaceRegistryAdapter::open_published(paths, "allocate", backend_id()).unwrap();
    assert_eq!(restored.workspace_naming(&first.id).unwrap(), fence);
}

#[test]
fn accepted_text_normalizes_unicode_graphemes_without_collision_suffix() {
    for (input, existing, expected) in [
        (
            "\n  hello\t\0world\r\nagain  ".to_owned(),
            "HELLO WORLD AGAIN".to_owned(),
            "hello world again".to_owned(),
        ),
        (
            "e\u{301}".repeat(40),
            "occupied".into(),
            "e\u{301}".repeat(32),
        ),
        ("👩‍👩‍👧‍👦".repeat(40), "occupied".into(), "👩‍👩‍👧‍👦".repeat(10)),
        (
            "é\u{301}\u{302}\u{303}".repeat(40),
            "é\u{301}\u{302}\u{303}".repeat(32),
            "é\u{301}\u{302}\u{303}".repeat(32),
        ),
        (
            "a\u{301}\u{302}\u{303}".repeat(40),
            "a\u{301}\u{302}\u{303}".repeat(32),
            "a\u{301}\u{302}\u{303}".repeat(32),
        ),
        (
            format!("a{}", "\u{301}".repeat(127)),
            format!("a{}", "\u{301}".repeat(127)),
            format!("a{}", "\u{301}".repeat(127)),
        ),
    ] {
        let dir = tempdir().unwrap();
        let (adapter, _paths) = open(dir.path(), "unicode");
        let workspace = placeholder(&adapter, dir.path().join("project"));
        adapter
            .register_workspace(WorkspaceDefinition {
                id: WorkspaceId::new(),
                name: existing,
                ..workspace.clone()
            })
            .unwrap();
        let event = accepted(&adapter, &workspace, "member", &input);
        let outcome = adapter.apply_accepted_workspace_user_text(&event).unwrap();
        let name = applied_name(outcome);
        assert_eq!(name, expected);
        assert!(name.len() <= 256);
        assert!(name.graphemes(true).count() <= 32);
    }
    // A long single grapheme must never be split, even without a collision.
    let dir = tempdir().unwrap();
    let (adapter, _) = open(dir.path(), "huge-grapheme");
    let workspace = placeholder(&adapter, dir.path().join("project"));
    let event = accepted(
        &adapter,
        &workspace,
        "member",
        &format!("a{}", "\u{301}".repeat(128)),
    );
    assert_eq!(
        adapter.apply_accepted_workspace_user_text(&event).unwrap(),
        WorkspaceAutoNameOutcome::DeferredUnrepresentable
    );
    assert!(
        !adapter
            .workspace_naming(&workspace.id)
            .unwrap()
            .auto_name_settled
    );
}

#[test]
fn empty_foreign_nonmember_and_membership_aba_publish_nothing() {
    let dir = tempdir().unwrap();
    let (adapter, paths) = open(dir.path(), "qualified");
    let workspace = placeholder(&adapter, dir.path().join("project"));
    let event = accepted(&adapter, &workspace, "member", "first qualified text");
    for kind in [
        "image-only",
        "whitespace",
        "foreign-backend",
        "foreign-session-backend",
        "foreign-workspace",
        "nonmember",
        "epoch",
    ] {
        let mut invalid = event.clone();
        match kind {
            "image-only" => invalid.text.clear(),
            "whitespace" => invalid.text = "\n\t\0  ".into(),
            "foreign-backend" => invalid.workspace.backend = BackendId::parse("foreign").unwrap(),
            "foreign-session-backend" => {
                invalid.session.workspace.backend = BackendId::parse("foreign").unwrap()
            }
            "foreign-workspace" => invalid.session.workspace.workspace = WorkspaceId::new(),
            "nonmember" => invalid.session.session = SessionId::new("absent"),
            "epoch" => invalid.membership_epoch += 1,
            _ => unreachable!(),
        }
        let before = shard_bytes(&paths, "qualified");
        let outcome = adapter
            .apply_accepted_workspace_user_text(&invalid)
            .unwrap();
        assert_eq!(
            outcome,
            if ["image-only", "whitespace"].contains(&kind) {
                WorkspaceAutoNameOutcome::DeferredEmpty
            } else {
                WorkspaceAutoNameOutcome::SkippedStaleMembership
            }
        );
        assert_eq!(shard_bytes(&paths, "qualified"), before);
    }
    let mut current = adapter.registered(&workspace.id).unwrap().0;
    current.session_ids.clear();
    adapter.update_workspace(current).unwrap();
    adapter
        .assign_session(&workspace.id, event.session.session.clone())
        .unwrap();
    let before = shard_bytes(&paths, "qualified");
    assert_eq!(
        adapter.apply_accepted_workspace_user_text(&event).unwrap(),
        WorkspaceAutoNameOutcome::SkippedStaleMembership
    );
    assert_eq!(shard_bytes(&paths, "qualified"), before);
}

#[test]
fn first_admitted_text_once_survives_restart_and_preserves_membership() {
    let dir = tempdir().unwrap();
    let (adapter, paths) = open(dir.path(), "one-shot");
    let workspace = placeholder(&adapter, dir.path().join("project"));
    let first = accepted(&adapter, &workspace, "first", "Winner");
    let second = accepted(&adapter, &workspace, "second", "Loser");
    let before = read_state(&paths, "one-shot");
    assert_eq!(
        applied_name(adapter.apply_accepted_workspace_user_text(&first).unwrap()),
        "Winner"
    );
    let committed = read_state(&paths, "one-shot");
    assert_eq!(committed.revision, before.revision + 1);
    assert_eq!(
        committed.workspace_naming[&workspace.id].revision,
        before.workspace_naming[&workspace.id].revision + 1
    );
    assert_eq!(
        committed.workspaces[&workspace.id].session_ids,
        before.workspaces[&workspace.id].session_ids
    );
    assert_eq!(committed.session_epochs, before.session_epochs);
    assert_eq!(committed.session_agents, before.session_agents);
    assert_eq!(committed.session_bindings, before.session_bindings);
    drop(adapter);
    let restored =
        WorkspaceRegistryAdapter::open_published(paths.clone(), "one-shot", backend_id()).unwrap();
    for event in [first, second] {
        let bytes = shard_bytes(&paths, "one-shot");
        assert_eq!(
            restored.apply_accepted_workspace_user_text(&event).unwrap(),
            WorkspaceAutoNameOutcome::SkippedSettled
        );
        assert_eq!(shard_bytes(&paths, "one-shot"), bytes);
    }
}

#[test]
fn auto_and_user_rename_fences_both_orderings_and_legacy_stays_closed() {
    for user_first in [true, false] {
        let dir = tempdir().unwrap();
        let (adapter, paths) = open(dir.path(), "ordering");
        let workspace = placeholder(&adapter, dir.path().join("project"));
        let event = accepted(&adapter, &workspace, "member", "Automatic");
        let fence = adapter.workspace_naming(&workspace.id).unwrap();
        let other =
            WorkspaceRegistryAdapter::open_published(paths.clone(), "ordering", backend_id())
                .unwrap();
        if user_first {
            // Unchanged text is still explicit user intent.
            adapter
                .rename_workspace(&workspace.id, fence.revision, workspace.name.clone())
                .unwrap();
            assert_eq!(
                other.apply_accepted_workspace_user_text(&event).unwrap(),
                WorkspaceAutoNameOutcome::SkippedSettled
            );
        } else {
            other.apply_accepted_workspace_user_text(&event).unwrap();
            assert_eq!(
                adapter
                    .rename_workspace(&workspace.id, fence.revision, "User".into())
                    .unwrap_err()
                    .code,
                ErrorCode::StaleRevision
            );
            let fresh = adapter.workspace_naming(&workspace.id).unwrap();
            adapter
                .rename_workspace(&workspace.id, fresh.revision, "User".into())
                .unwrap();
            assert_eq!(
                other.apply_accepted_workspace_user_text(&event).unwrap(),
                WorkspaceAutoNameOutcome::SkippedSettled
            );
        }
        let restored =
            WorkspaceRegistryAdapter::open_published(paths, "ordering", backend_id()).unwrap();
        assert_eq!(
            restored.workspace_naming(&workspace.id).unwrap().provenance,
            WorkspaceNameProvenance::User
        );
    }
    let dir = tempdir().unwrap();
    let (adapter, paths) = open(dir.path(), "closed");
    let workspace =
        register_project_with_workspace(&adapter, dir.path().join("project"), "Project", None);
    let event = accepted(&adapter, &workspace, "member", "Must not rename");
    let before = shard_bytes(&paths, "closed");
    assert_eq!(
        adapter.apply_accepted_workspace_user_text(&event).unwrap(),
        WorkspaceAutoNameOutcome::SkippedSettled
    );
    assert_eq!(shard_bytes(&paths, "closed"), before);
}

#[test]
fn simultaneous_accepted_text_has_one_winner_and_user_auto_race_never_overwrites_user() {
    for with_user in [false, true] {
        let dir = tempdir().unwrap();
        let (first, paths) = open(dir.path(), "auto-race");
        let workspace = placeholder(&first, dir.path().join("project"));
        let event = accepted(&first, &workspace, "member", "Automatic");
        let fence = first.workspace_naming(&workspace.id).unwrap();
        let second =
            WorkspaceRegistryAdapter::open_published(paths.clone(), "auto-race", backend_id())
                .unwrap();
        let barrier = Arc::new(Barrier::new(2));
        let workers = [first, second]
            .into_iter()
            .enumerate()
            .map(|(index, adapter)| {
                let barrier = barrier.clone();
                let mut event = event.clone();
                event.text = format!("Automatic {index}");
                let id = workspace.id.clone();
                let revision = fence.revision;
                std::thread::spawn(move || {
                    barrier.wait();
                    if with_user && index == 1 {
                        adapter
                            .rename_workspace(&id, revision, "User".into())
                            .map(|_| None)
                    } else {
                        adapter.apply_accepted_workspace_user_text(&event).map(Some)
                    }
                })
            })
            .collect::<Vec<_>>();
        let results = workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect::<Vec<_>>();
        let restored =
            WorkspaceRegistryAdapter::open_published(paths, "auto-race", backend_id()).unwrap();
        if !with_user {
            assert_eq!(
                results
                    .iter()
                    .filter(|result| matches!(
                        result,
                        Ok(Some(WorkspaceAutoNameOutcome::Applied { .. }))
                    ))
                    .count(),
                1
            );
            assert_eq!(
                results
                    .iter()
                    .filter(|result| matches!(
                        result,
                        Ok(Some(WorkspaceAutoNameOutcome::SkippedSettled))
                    ))
                    .count(),
                1
            );
        } else if results[1].is_ok() {
            assert_eq!(restored.registered(&workspace.id).unwrap().0.name, "User");
            assert_eq!(
                restored.workspace_naming(&workspace.id).unwrap().provenance,
                WorkspaceNameProvenance::User
            );
        } else {
            assert_eq!(
                results[1].as_ref().unwrap_err().code,
                ErrorCode::StaleRevision
            );
            assert_eq!(
                restored.workspace_naming(&workspace.id).unwrap().provenance,
                WorkspaceNameProvenance::FirstUserText
            );
        }
        assert_eq!(
            restored.apply_accepted_workspace_user_text(&event).unwrap(),
            WorkspaceAutoNameOutcome::SkippedSettled
        );
    }
}

#[test]
fn prepend_space_tail_trimming_preserves_whole_source_grapheme_prefix() {
    let byte_prefix = format!("a{}b", "\u{301}".repeat(125)); // 252 bytes, two graphemes.
    let exact_fit = format!("a{}b \u{600} yy", "\u{301}".repeat(124)); // 256 bytes, fits intact.
    for (input, existing, expected) in [
        (
            format!("{}\u{600} y", "x".repeat(31)),
            "occupied".to_owned(),
            "x".repeat(31),
        ),
        (
            format!("{}\u{600} y", "x".repeat(31)),
            "x".repeat(31),
            "x".repeat(31),
        ),
        (
            format!("{byte_prefix} \u{600} y"),
            "occupied".to_owned(),
            byte_prefix,
        ),
        (exact_fit.clone(), exact_fit.clone(), exact_fit),
    ] {
        let dir = tempdir().unwrap();
        let (adapter, paths) = open(dir.path(), "grapheme-tail");
        let workspace = placeholder(&adapter, dir.path().join("project"));
        adapter
            .register_workspace(WorkspaceDefinition {
                id: WorkspaceId::new(),
                name: existing,
                ..workspace.clone()
            })
            .unwrap();
        let event = accepted(&adapter, &workspace, "member", &input);
        let WorkspaceAutoNameOutcome::Applied { name, naming } =
            adapter.apply_accepted_workspace_user_text(&event).unwrap()
        else {
            panic!("expected applied")
        };
        assert_eq!(name, expected);
        let source_prefix = input
            .graphemes(true)
            .take(name.graphemes(true).count())
            .collect::<String>();
        assert_eq!(
            name, source_prefix,
            "must retain only whole source graphemes"
        );
        assert!(name.len() <= 256);
        let committed = read_state(&paths, "grapheme-tail");
        assert_eq!(committed.workspace_naming[&workspace.id], naming);
        assert_eq!(committed.workspaces[&workspace.id].name, name);
    }
}

#[test]
fn settle_session_auto_name_inherits_earliest_and_respects_user_overrides() {
    use morino_domain::session::{SessionAutoName, SessionAutoNameProvenance};

    use crate::persistence::SessionAutoNameOutcome;

    let dir = tempdir().unwrap();
    let (adapter, paths) = open(dir.path(), "session-auto-name");
    let workspace = placeholder(&adapter, dir.path().join("project"));
    let ws_key = WorkspaceKey {
        backend: backend_id(),
        workspace: workspace.id.clone(),
    };
    let s1 = SessionId::new("first");
    let s2 = SessionId::new("second");
    let (_, e1) = adapter
        .bind_session_launch(&workspace.id, s1.clone(), Some("pi"), "pi")
        .unwrap();
    let (_, e2) = adapter
        .bind_session_launch(&workspace.id, s2.clone(), Some("pi"), "pi")
        .unwrap();
    let k1 = SessionKey {
        workspace: ws_key.clone(),
        session: s1.clone(),
    };
    let k2 = SessionKey {
        workspace: ws_key.clone(),
        session: s2.clone(),
    };

    // Stale membership / epoch writes nothing.
    let before = shard_bytes(&paths, "session-auto-name");
    assert_eq!(
        adapter
            .settle_session_auto_name(
                &k1,
                e1 + 1,
                "Stale".into(),
                SessionAutoNameProvenance::HostAgent,
            )
            .unwrap(),
        SessionAutoNameOutcome::SkippedStaleMembership
    );
    assert_eq!(shard_bytes(&paths, "session-auto-name"), before);

    // User-titled session skips auto name and does not trigger workspace inheritance.
    adapter
        .set_session_title(&s1, Some("User Session".into()))
        .unwrap();
    let before_user = shard_bytes(&paths, "session-auto-name");
    assert_eq!(
        adapter
            .settle_session_auto_name(
                &k1,
                e1,
                "Ignored Auto".into(),
                SessionAutoNameProvenance::HostAgent,
            )
            .unwrap(),
        SessionAutoNameOutcome::SkippedUserTitle
    );
    assert_eq!(adapter.session_auto_name(&s1).unwrap(), None);
    assert_eq!(
        adapter.workspace_naming(&workspace.id).unwrap().provenance,
        WorkspaceNameProvenance::Placeholder
    );
    assert_eq!(shard_bytes(&paths, "session-auto-name"), before_user);

    // Second session settles first and inherits into placeholder workspace atomically.
    assert_eq!(
        adapter
            .settle_session_auto_name(
                &k2,
                e2,
                "Second Winner".into(),
                SessionAutoNameProvenance::HostAgent,
            )
            .unwrap(),
        SessionAutoNameOutcome::Applied {
            session_name: "Second Winner".into(),
            workspace_inherited: true,
        }
    );
    assert_eq!(
        adapter.session_auto_name(&s2).unwrap(),
        Some(SessionAutoName {
            name: "Second Winner".into(),
            provenance: SessionAutoNameProvenance::HostAgent,
        })
    );
    let naming = adapter.workspace_naming(&workspace.id).unwrap();
    assert_eq!(naming.provenance, WorkspaceNameProvenance::FirstSessionName);
    assert!(naming.auto_name_settled);
    assert_eq!(
        adapter.registered(&workspace.id).unwrap().0.name,
        "Second Winner"
    );

    // Re-settling the same session is a no-op.
    let after_win = shard_bytes(&paths, "session-auto-name");
    assert_eq!(
        adapter
            .settle_session_auto_name(
                &k2,
                e2,
                "Duplicate".into(),
                SessionAutoNameProvenance::FirstUserText,
            )
            .unwrap(),
        SessionAutoNameOutcome::SkippedAlreadySettled
    );
    assert_eq!(shard_bytes(&paths, "session-auto-name"), after_win);

    // A later session in an already settled workspace records its own auto name without overwriting workspace.
    let s3 = SessionId::new("third");
    let (_, e3) = adapter
        .bind_session_launch(&workspace.id, s3.clone(), Some("pi"), "pi")
        .unwrap();
    let k3 = SessionKey {
        workspace: ws_key,
        session: s3.clone(),
    };
    assert_eq!(
        adapter
            .settle_session_auto_name(
                &k3,
                e3,
                "Third Title".into(),
                SessionAutoNameProvenance::FirstUserText,
            )
            .unwrap(),
        SessionAutoNameOutcome::Applied {
            session_name: "Third Title".into(),
            workspace_inherited: false,
        }
    );
    assert_eq!(
        adapter.registered(&workspace.id).unwrap().0.name,
        "Second Winner"
    );
    assert_eq!(
        adapter.session_auto_name(&s3).unwrap(),
        Some(SessionAutoName {
            name: "Third Title".into(),
            provenance: SessionAutoNameProvenance::FirstUserText,
        })
    );

    // User-renamed workspace is never overwritten by a later session auto name.
    let ws2 = placeholder(&adapter, dir.path().join("project-user-ws"));
    let ws2_naming = adapter.workspace_naming(&ws2.id).unwrap();
    adapter
        .rename_workspace(&ws2.id, ws2_naming.revision, "Manual WS".into())
        .unwrap();
    let s4 = SessionId::new("fourth");
    let (_, e4) = adapter
        .bind_session_launch(&ws2.id, s4.clone(), Some("pi"), "pi")
        .unwrap();
    let k4 = SessionKey {
        workspace: WorkspaceKey {
            backend: backend_id(),
            workspace: ws2.id.clone(),
        },
        session: s4,
    };
    assert_eq!(
        adapter
            .settle_session_auto_name(
                &k4,
                e4,
                "Auto Later".into(),
                SessionAutoNameProvenance::HostAgent,
            )
            .unwrap(),
        SessionAutoNameOutcome::Applied {
            session_name: "Auto Later".into(),
            workspace_inherited: false,
        }
    );
    assert_eq!(adapter.registered(&ws2.id).unwrap().0.name, "Manual WS");
    assert_eq!(
        adapter.workspace_naming(&ws2.id).unwrap().provenance,
        WorkspaceNameProvenance::User
    );

    // Removing and re-adding a session changes its epoch and prunes its auto name.
    let mut current = adapter.registered(&workspace.id).unwrap().0;
    current.session_ids.retain(|id| id != &s3);
    adapter.update_workspace(current).unwrap();
    assert_eq!(adapter.session_auto_name(&s3).unwrap(), None);
}

#[test]
fn try_settle_session_auto_name_returns_would_block_under_contention() {
    use morino_domain::session::SessionAutoNameProvenance;

    use crate::persistence::SessionAutoNameOutcome;

    let dir = tempdir().unwrap();
    let (adapter, _paths) = open(dir.path(), "try-settle-contended");
    let workspace = placeholder(&adapter, dir.path().join("project"));
    let session = SessionId::new("contended");
    let (_, epoch) = adapter
        .bind_session_launch(&workspace.id, session.clone(), Some("pi"), "pi")
        .unwrap();
    let key = SessionKey {
        workspace: WorkspaceKey {
            backend: backend_id(),
            workspace: workspace.id.clone(),
        },
        session: session.clone(),
    };

    let holder_adapter = adapter.clone();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        holder_adapter.hold_state_for_test(ready_tx, release_rx, std::time::Duration::from_secs(2));
    });
    ready_rx
        .recv_timeout(std::time::Duration::from_secs(1))
        .unwrap();
    let contended = adapter
        .try_settle_session_auto_name(
            &key,
            epoch,
            "Non-blocking".into(),
            SessionAutoNameProvenance::HostAgent,
        )
        .unwrap();
    assert!(matches!(contended, RegistryAccess::WouldBlock));
    release_tx
        .send(())
        .expect("try_settle must return before lock holder watchdog expires");
    holder.join().unwrap();

    let settled = adapter
        .try_settle_session_auto_name(
            &key,
            epoch,
            "Non-blocking".into(),
            SessionAutoNameProvenance::HostAgent,
        )
        .unwrap();
    assert!(matches!(
        settled,
        RegistryAccess::Ready(SessionAutoNameOutcome::Applied {
            workspace_inherited: true,
            ..
        })
    ));
}

#[test]
fn register_workspace_with_naming_controls_placeholder_inheritance() {
    use morino_domain::{session::SessionAutoNameProvenance, workspace::ProjectId};

    use crate::persistence::SessionAutoNameOutcome;

    let dir = tempdir().unwrap();
    let (adapter, _paths) = open(dir.path(), "register-workspace-naming");
    let project = dir.path().join("project-reg-naming");
    std::fs::create_dir_all(&project).unwrap();
    adapter
        .register_project(project.clone(), "Project".into(), None)
        .unwrap();
    let project_id = ProjectId::from_persisted_path(&project).unwrap();

    let placeholder_ws = WorkspaceDefinition {
        id: WorkspaceId::new(),
        project_id: project_id.clone(),
        checkout: None,
        name: "New workspace".into(),
        session_ids: Vec::new(),
    };
    adapter
        .register_workspace_with_naming(placeholder_ws.clone(), true)
        .unwrap();
    let ph_naming = adapter.workspace_naming(&placeholder_ws.id).unwrap();
    assert_eq!(ph_naming.provenance, WorkspaceNameProvenance::Placeholder);
    assert!(!ph_naming.auto_name_settled);

    let s1 = SessionId::new("ph-first");
    let (_, e1) = adapter
        .bind_session_launch(&placeholder_ws.id, s1.clone(), Some("pi"), "pi")
        .unwrap();
    let k1 = SessionKey {
        workspace: WorkspaceKey {
            backend: backend_id(),
            workspace: placeholder_ws.id.clone(),
        },
        session: s1,
    };
    assert_eq!(
        adapter
            .settle_session_auto_name(
                &k1,
                e1,
                "Inherited Name".into(),
                SessionAutoNameProvenance::HostAgent,
            )
            .unwrap(),
        SessionAutoNameOutcome::Applied {
            session_name: "Inherited Name".into(),
            workspace_inherited: true,
        }
    );
    assert_eq!(
        adapter.registered(&placeholder_ws.id).unwrap().0.name,
        "Inherited Name"
    );
    assert_eq!(
        adapter
            .workspace_naming(&placeholder_ws.id)
            .unwrap()
            .provenance,
        WorkspaceNameProvenance::FirstSessionName
    );

    let user_ws = WorkspaceDefinition {
        id: WorkspaceId::new(),
        project_id,
        checkout: None,
        name: "Explicit Name".into(),
        session_ids: Vec::new(),
    };
    adapter
        .register_workspace_with_naming(user_ws.clone(), false)
        .unwrap();
    let u_naming = adapter.workspace_naming(&user_ws.id).unwrap();
    assert_eq!(u_naming.provenance, WorkspaceNameProvenance::User);
    assert!(u_naming.auto_name_settled);

    let s2 = SessionId::new("user-first");
    let (_, e2) = adapter
        .bind_session_launch(&user_ws.id, s2.clone(), Some("pi"), "pi")
        .unwrap();
    let k2 = SessionKey {
        workspace: WorkspaceKey {
            backend: backend_id(),
            workspace: user_ws.id.clone(),
        },
        session: s2,
    };
    assert_eq!(
        adapter
            .settle_session_auto_name(
                &k2,
                e2,
                "Should Not Inherit".into(),
                SessionAutoNameProvenance::HostAgent,
            )
            .unwrap(),
        SessionAutoNameOutcome::Applied {
            session_name: "Should Not Inherit".into(),
            workspace_inherited: false,
        }
    );
    assert_eq!(
        adapter.registered(&user_ws.id).unwrap().0.name,
        "Explicit Name"
    );
}
