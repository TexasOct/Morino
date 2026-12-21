//! Durable naming fences and strict legacy backend upgrade through real readers.
use octarium_agent_protocol::{AgentKey, NativeSessionIdentity, NativeSessionRef};
use octarium_domain::workspace::WorkspaceNameProvenance;

use super::*;
use crate::persistence::{BackendStateV2, load_activation, read_generation};

#[test]
fn legacy_backend_reads_without_rewrite_then_cas_publishes_current_version_in_place() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("project");
    fs::create_dir(&root).unwrap();
    let (adapter, paths) = open(dir.path(), "legacy-naming");
    let workspace = register_project_with_workspace(&adapter, root, "Project", None);
    let session = SessionId::new("retained");
    let (_, epoch) = adapter
        .bind_session_launch(&workspace.id, session.clone(), Some("pi"), "pi")
        .unwrap();
    adapter
        .confirm_session_launch(
            crate::persistence::SessionBinding::new(
                session,
                workspace.id.clone(),
                AgentKey::new("pi"),
                NativeSessionIdentity::new(
                    SessionId::new("native-retained"),
                    NativeSessionRef::file(dir.path().join("native.jsonl")),
                ),
            ),
            epoch,
        )
        .unwrap();
    let path = paths.backend_state_path("legacy-naming");
    let original: BackendStateV2 = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert!(!original.session_agents.is_empty());
    assert!(!original.session_bindings.is_empty());
    let mut old = serde_json::to_value(&original).unwrap();
    old.as_object_mut()
        .unwrap()
        .remove("provisioningNativeAcks");
    old.as_object_mut().unwrap().remove("openSessions");
    old["version"] = 1.into();
    old.as_object_mut().unwrap().remove("provisioning");
    old.as_object_mut().unwrap().remove("provisioningDispatch");
    old.as_object_mut().unwrap().remove("workspaceNaming");
    let old_bytes = serde_json::to_vec_pretty(&old).unwrap();
    fs::write(&path, &old_bytes).unwrap();
    let activation_before = fs::read(paths.activation_path()).unwrap();
    let client_before = fs::read(paths.client_state_path("legacy-naming")).unwrap();
    drop(adapter);

    let activation = load_activation(&paths).unwrap().unwrap();
    let projected = read_generation(&paths, &activation).unwrap();
    assert_eq!(projected.backend_state.workspaces, original.workspaces);
    assert_eq!(projected.backend_state.revision, original.revision);
    assert_eq!(
        projected.backend_state.session_epochs,
        original.session_epochs
    );
    let reopened =
        WorkspaceRegistryAdapter::open_published(paths.clone(), "legacy-naming", backend_id())
            .unwrap();
    let naming = reopened.workspace_naming(&workspace.id).unwrap();
    assert_eq!(naming.provenance, WorkspaceNameProvenance::LegacyPreserved);
    assert_eq!(naming.revision, 0);
    assert!(naming.auto_name_settled);
    assert_eq!(fs::read(&path).unwrap(), old_bytes);
    reopened
        .rename_workspace(&workspace.id, naming.revision, "Renamed".into())
        .unwrap();
    let written: BackendStateV2 = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(written.version, crate::persistence::BACKEND_STATE_VERSION);
    assert_eq!(written.revision, original.revision + 1);
    assert_eq!(written.workspaces[&workspace.id].name, "Renamed");
    assert_eq!(
        written.workspaces[&workspace.id].session_ids,
        original.workspaces[&workspace.id].session_ids
    );
    assert_eq!(written.session_epochs, original.session_epochs);
    assert_eq!(written.session_agents, original.session_agents);
    assert_eq!(written.session_bindings, original.session_bindings);
    assert_eq!(
        fs::read(paths.activation_path()).unwrap(),
        activation_before
    );
    assert_eq!(
        fs::read(paths.client_state_path("legacy-naming")).unwrap(),
        client_before
    );
    drop(reopened);
    let restored =
        WorkspaceRegistryAdapter::open_published(paths, "legacy-naming", backend_id()).unwrap();
    assert_eq!(
        restored.workspace_naming(&workspace.id).unwrap().provenance,
        WorkspaceNameProvenance::User
    );
    assert_eq!(
        restored.registered(&workspace.id).unwrap().0.name,
        "Renamed"
    );
}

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
    let path = paths.backend_state_path("two-adapters");
    let before = fs::read(&path).unwrap();
    let error = second
        .rename_workspace(&workspace.id, naming.revision, "Stale".into())
        .unwrap_err();
    assert_eq!(error.code, octarium_api::ErrorCode::StaleRevision);
    assert_eq!(fs::read(&path).unwrap(), before);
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
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let workers = [first, second]
        .into_iter()
        .zip(["Alpha", "Beta"])
        .map(|(adapter, name)| {
            let barrier = std::sync::Arc::clone(&barrier);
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
                .is_err_and(|error| error.code == octarium_api::ErrorCode::StaleRevision))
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

use octarium_api::identity::{SessionKey, WorkspaceKey};
use unicode_segmentation::UnicodeSegmentation;

use crate::persistence::{AcceptedWorkspaceUserText, WorkspaceAutoNameOutcome};

fn placeholder(
    adapter: &WorkspaceRegistryAdapter,
    root: std::path::PathBuf,
) -> WorkspaceDefinition {
    let octarium_api::commands::CommandResult::ProjectRegistered(project) = adapter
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
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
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
    let ids: std::collections::HashSet<_> = created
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
            "foreign-backend" => {
                invalid.workspace.backend = octarium_api::BackendId::parse("foreign").unwrap()
            }
            "foreign-session-backend" => {
                invalid.session.workspace.backend =
                    octarium_api::BackendId::parse("foreign").unwrap()
            }
            "foreign-workspace" => invalid.session.workspace.workspace = WorkspaceId::new(),
            "nonmember" => invalid.session.session = SessionId::new("absent"),
            "epoch" => invalid.membership_epoch += 1,
            _ => unreachable!(),
        }
        let before = fs::read(paths.backend_state_path("qualified")).unwrap();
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
        assert_eq!(
            fs::read(paths.backend_state_path("qualified")).unwrap(),
            before
        );
    }
    let mut current = adapter.registered(&workspace.id).unwrap().0;
    current.session_ids.clear();
    adapter.update_workspace(current).unwrap();
    adapter
        .assign_session(&workspace.id, event.session.session.clone())
        .unwrap();
    let before = fs::read(paths.backend_state_path("qualified")).unwrap();
    assert_eq!(
        adapter.apply_accepted_workspace_user_text(&event).unwrap(),
        WorkspaceAutoNameOutcome::SkippedStaleMembership
    );
    assert_eq!(
        fs::read(paths.backend_state_path("qualified")).unwrap(),
        before
    );
}

#[test]
fn first_admitted_text_once_survives_restart_and_preserves_membership() {
    let dir = tempdir().unwrap();
    let (adapter, paths) = open(dir.path(), "one-shot");
    let workspace = placeholder(&adapter, dir.path().join("project"));
    let first = accepted(&adapter, &workspace, "first", "Winner");
    let second = accepted(&adapter, &workspace, "second", "Loser");
    let path = paths.backend_state_path("one-shot");
    let before: BackendStateV2 = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        applied_name(adapter.apply_accepted_workspace_user_text(&first).unwrap()),
        "Winner"
    );
    let committed: BackendStateV2 = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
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
        WorkspaceRegistryAdapter::open_published(paths, "one-shot", backend_id()).unwrap();
    for event in [first, second] {
        let bytes = fs::read(&path).unwrap();
        assert_eq!(
            restored.apply_accepted_workspace_user_text(&event).unwrap(),
            WorkspaceAutoNameOutcome::SkippedSettled
        );
        assert_eq!(fs::read(&path).unwrap(), bytes);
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
                octarium_api::ErrorCode::StaleRevision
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
    let path = paths.backend_state_path("closed");
    let mut state: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    state["version"] = 1.into();
    state
        .as_object_mut()
        .unwrap()
        .remove("provisioningNativeAcks");
    state.as_object_mut().unwrap().remove("openSessions");
    state.as_object_mut().unwrap().remove("workspaceNaming");
    state.as_object_mut().unwrap().remove("provisioning");
    state
        .as_object_mut()
        .unwrap()
        .remove("provisioningDispatch");
    fs::write(&path, serde_json::to_vec(&state).unwrap()).unwrap();
    let before = fs::read(&path).unwrap();
    assert_eq!(
        adapter.apply_accepted_workspace_user_text(&event).unwrap(),
        WorkspaceAutoNameOutcome::SkippedSettled
    );
    assert_eq!(fs::read(&path).unwrap(), before);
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
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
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
                octarium_api::ErrorCode::StaleRevision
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
        let committed: BackendStateV2 =
            serde_json::from_slice(&fs::read(paths.backend_state_path("grapheme-tail")).unwrap())
                .unwrap();
        assert_eq!(committed.workspace_naming[&workspace.id], naming);
        assert_eq!(committed.workspaces[&workspace.id].name, name);
    }
}
