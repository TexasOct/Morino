//! Resident admission is not a substitute for the current durable launch fence.
use octarium_agent_protocol::{AgentKey, NativeSessionIdentity, NativeSessionRef};

use super::*;
use crate::persistence::SessionBinding;

#[test]
fn fresh_launch_checks_never_write_or_create_membership_and_final_confirmation_is_new_only() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("project");
    fs::create_dir(&root).unwrap();
    let (adapter, paths) = open(dir.path(), "fresh-launch-checks");
    let workspace = register_project_with_workspace(&adapter, root, "Original", None);
    let id = SessionId::new("existing-reserved-member");
    let (_, epoch) = adapter
        .bind_session_launch(&workspace.id, id.clone(), Some("pi"), "pi")
        .unwrap();
    let generation = "fresh-launch-checks";
    let before = shard_bytes(&paths, generation);
    adapter
        .check_fresh_session_member(&workspace.id, &id, "pi", epoch)
        .unwrap();
    assert_eq!(
        adapter
            .bind_fresh_session_launch(&workspace.id, &id, "pi", epoch)
            .unwrap(),
        ("pi".to_owned(), epoch)
    );
    for (target, session, agent, captured) in [
        (workspace.id.clone(), id.clone(), "pi", 0),
        (workspace.id.clone(), id.clone(), "pi", epoch + 1),
        (WorkspaceId::new(), id.clone(), "pi", epoch),
        (workspace.id.clone(), SessionId::new("missing"), "pi", epoch),
        (workspace.id.clone(), id.clone(), "other", epoch),
    ] {
        assert!(
            adapter
                .check_fresh_session_member(&target, &session, agent, captured)
                .is_err()
        );
        assert!(
            adapter
                .bind_fresh_session_launch(&target, &session, agent, captured)
                .is_err()
        );
        assert_eq!(shard_bytes(&paths, generation), before);
    }
    assert_eq!(
        shard_bytes(&paths, generation),
        before,
        "even valid admission is read-only"
    );
    let binding = SessionBinding::new(
        id.clone(),
        workspace.id.clone(),
        AgentKey::new("pi"),
        NativeSessionIdentity::new(
            SessionId::new("new-native"),
            NativeSessionRef::opaque("pi", "new-native"),
        ),
    );
    adapter
        .confirm_fresh_session_launch(binding.clone(), epoch)
        .unwrap();
    let confirmed = shard_bytes(&paths, generation);
    assert!(
        adapter
            .confirm_fresh_session_launch(binding.clone(), epoch)
            .is_err(),
        "identical native metadata is not proof of this speculative launch"
    );
    assert!(
        adapter
            .check_fresh_session_member(&workspace.id, &id, "pi", epoch)
            .is_err()
    );
    assert!(
        adapter
            .bind_fresh_session_launch(&workspace.id, &id, "pi", epoch)
            .is_err()
    );
    assert_eq!(shard_bytes(&paths, generation), confirmed);
    adapter
        .confirm_session_launch(binding.clone(), epoch)
        .unwrap();
    assert_eq!(
        adapter.session_binding(&id),
        Some(binding),
        "ordinary identical confirmation still succeeds without changing native ownership"
    );
    assert_eq!(adapter.session_membership_epoch(&id).unwrap(), Some(epoch));
}

#[test]
fn fresh_confirmation_revalidates_current_owner_agent_and_removal_in_its_write_transaction() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("project");
    let other_root = dir.path().join("other-project");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&other_root).unwrap();
    let (adapter, paths) = open(dir.path(), "fresh-confirm-current-member");
    let workspace = register_project_with_workspace(&adapter, root, "Original", None);
    let other = register_project_with_workspace(&adapter, other_root, "Other", None);
    let id = SessionId::new("current-member");
    let (_, epoch) = adapter
        .bind_session_launch(&workspace.id, id.clone(), Some("pi"), "pi")
        .unwrap();
    let generation = "fresh-confirm-current-member";
    let before = shard_bytes(&paths, generation);
    for (owner, agent) in [
        (WorkspaceId::new(), "pi"),
        (other.id, "pi"),
        (workspace.id.clone(), "other-agent"),
    ] {
        let binding = SessionBinding::new(
            id.clone(),
            owner,
            AgentKey::new(agent),
            NativeSessionIdentity::new(
                SessionId::new("speculative-child"),
                NativeSessionRef::opaque("pi", "speculative-child"),
            ),
        );
        assert!(
            adapter
                .confirm_fresh_session_launch(binding, epoch)
                .is_err()
        );
        assert_eq!(shard_bytes(&paths, generation), before);
    }
    let second = WorkspaceRegistryAdapter::open_published(
        paths.clone(),
        "fresh-confirm-current-member",
        backend_id(),
    )
    .unwrap();
    let mut removed = second
        .snapshot()
        .workspaces
        .into_iter()
        .find(|row| row.id == workspace.id)
        .unwrap();
    removed.session_ids.clear();
    second.update_workspace(removed).unwrap();
    let after_removal = shard_bytes(&paths, generation);
    let binding = SessionBinding::new(
        id.clone(),
        workspace.id,
        AgentKey::new("pi"),
        NativeSessionIdentity::new(
            SessionId::new("late-child"),
            NativeSessionRef::opaque("pi", "late-child"),
        ),
    );
    assert!(
        adapter
            .confirm_fresh_session_launch(binding, epoch)
            .is_err()
    );
    assert_eq!(shard_bytes(&paths, generation), after_removal);
    assert!(second.session_membership_epoch(&id).unwrap().is_none());
    assert!(second.session_binding(&id).is_none());
}

#[test]
fn a_stale_resident_admission_cannot_authorize_a_durable_launch_after_membership_aba() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("project");
    fs::create_dir(&root).unwrap();
    let (adapter, paths) = open(dir.path(), "fresh-launch-aba");
    let workspace = register_project_with_workspace(&adapter, root, "Original", None);
    let id = SessionId::new("aba-member");
    let (_, old_epoch) = adapter
        .bind_session_launch(&workspace.id, id.clone(), Some("pi"), "pi")
        .unwrap();
    let second =
        WorkspaceRegistryAdapter::open_published(paths.clone(), "fresh-launch-aba", backend_id())
            .unwrap();
    let mut changed = second
        .snapshot()
        .workspaces
        .into_iter()
        .find(|row| row.id == workspace.id)
        .unwrap();
    changed.session_ids.clear();
    second.update_workspace(changed).unwrap();
    let (_, current_epoch) = second
        .bind_session_launch(&workspace.id, id.clone(), Some("pi"), "pi")
        .unwrap();
    assert_ne!(old_epoch, current_epoch);
    let generation = "fresh-launch-aba";
    let before = shard_bytes(&paths, generation);
    adapter
        .check_fresh_session_member(&workspace.id, &id, "pi", old_epoch)
        .unwrap();
    assert!(
        adapter
            .bind_fresh_session_launch(&workspace.id, &id, "pi", old_epoch)
            .is_err(),
        "current durable read, not resident acceptance, authorizes launch"
    );
    let binding = SessionBinding::new(
        id.clone(),
        workspace.id.clone(),
        AgentKey::new("pi"),
        NativeSessionIdentity::new(
            SessionId::new("stale-child"),
            NativeSessionRef::opaque("pi", "stale-child"),
        ),
    );
    assert!(
        adapter
            .confirm_fresh_session_launch(binding, old_epoch)
            .is_err()
    );
    assert_eq!(shard_bytes(&paths, generation), before);
    assert!(second.session_binding(&id).is_none());
    assert_eq!(
        adapter
            .bind_fresh_session_launch(&workspace.id, &id, "pi", current_epoch)
            .unwrap(),
        ("pi".to_owned(), current_epoch)
    );
    assert_eq!(shard_bytes(&paths, generation), before);
}
