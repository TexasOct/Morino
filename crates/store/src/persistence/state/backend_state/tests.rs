use octarium_agent_protocol::{AgentKey, NativeSessionIdentity, NativeSessionRef};
use octarium_api::BackendId;
use octarium_domain::{
    SessionId,
    workspace::{
        ProjectId, ProjectMetadata, WorkspaceDefinition, WorkspaceId, WorkspaceNameProvenance,
    },
};
use tempfile::TempDir;

use super::*;

fn fixture() -> (TempDir, BackendStateV2, WorkspaceId) {
    let dir = tempfile::tempdir().unwrap();
    let project = ProjectId::from_persisted_path(&dir.path().canonicalize().unwrap()).unwrap();
    let id = WorkspaceId::new();
    let mut state = BackendStateV2::new("naming-tests".into(), BackendId::parse("local").unwrap());
    state
        .register_project(ProjectMetadata {
            id: project.clone(),
            display_name: "Project".into(),
            description: None,
        })
        .unwrap();
    state
        .register_workspace(WorkspaceDefinition {
            id: id.clone(),
            project_id: project,
            checkout: None,
            name: "Original".into(),
            session_ids: vec![],
        })
        .unwrap();
    let session = SessionId::new("retained");
    state.assign_session(&id, session.clone()).unwrap();
    state
        .mutate(|candidate| {
            candidate
                .project_agents
                .insert(candidate.workspaces[&id].project_id.clone(), "pi".into());
            candidate
                .session_agents
                .insert(session.clone(), "pi".into());
            Ok(())
        })
        .unwrap();
    state
        .bind_native(SessionBinding::new(
            session,
            id.clone(),
            AgentKey::new("pi"),
            NativeSessionIdentity::new(
                SessionId::new("native-retained"),
                NativeSessionRef::file(dir.path().join("native.jsonl")),
            ),
        ))
        .unwrap();
    (dir, state, id)
}

#[test]
fn browser_links_preserve_legacy_reads_and_survive_current_shard_round_trip() {
    use octarium_domain::workspace::{BrowserTabId, BrowserUrl, SharedBrowserLink};

    let (_, mut state, workspace) = fixture();
    let mut legacy = serde_json::to_value(&state).unwrap();
    legacy["version"] = 7.into();
    assert_eq!(
        decode_backend_state(&serde_json::to_vec(&legacy).unwrap()).unwrap(),
        state
    );
    let mut shards = shards_from_backend_state(&state);
    shards.registry.version = 1;
    shards.registry =
        decode_registry_shard(&serde_json::to_vec(&shards.registry).unwrap()).unwrap();
    assert_eq!(backend_state_from_shards(shards).unwrap(), state);

    let link = SharedBrowserLink {
        id: BrowserTabId::new(),
        url: BrowserUrl::parse("https://example.com/guide").unwrap(),
        revision: state.revision,
    };
    state
        .browser_links
        .insert(workspace.clone(), vec![link.clone()]);
    let shards = shards_from_backend_state(&state);
    assert_eq!(shards.registry.version, 2);
    let mut loaded = backend_state_from_shards(shards).unwrap();
    assert_eq!(loaded.browser_links[&workspace], vec![link]);
    loaded.remove_workspace(&workspace).unwrap();
    assert!(!loaded.browser_links.contains_key(&workspace));
}

#[test]
fn v6_upgrade_and_session_title_round_trip() {
    let (_, state, _) = fixture();
    let mut legacy = serde_json::to_value(&state).unwrap();
    assert!(legacy.get("sessionTitles").is_none());
    legacy["version"] = serde_json::json!(6);
    let bytes = serde_json::to_vec(&legacy).unwrap();
    let mut loaded = decode_backend_state(&bytes).unwrap();
    assert_eq!(loaded, state);

    let session = SessionId::new("retained");
    assert!(
        loaded
            .set_session_title(&session, Some("  Durable  ".into()))
            .unwrap()
    );
    assert_eq!(loaded.session_titles[&session], "Durable");
    assert_eq!(loaded.revision, state.revision + 1);
    assert_eq!(loaded.session_epochs, state.session_epochs);
    assert!(
        !loaded
            .set_session_title(&session, Some("Durable".into()))
            .unwrap()
    );
    assert_eq!(loaded.revision, state.revision + 1);
    let bytes = serde_json::to_vec(&loaded).unwrap();
    assert_eq!(decode_backend_state(&bytes).unwrap(), loaded);
    assert_eq!(
        shards_from_backend_state(&loaded).bindings.session_titles,
        loaded.session_titles
    );
}

#[test]
fn composer_round_trips_in_both_formats_and_is_pruned_with_membership() {
    let (_dir, mut state, workspace) = fixture();
    let id = SessionId::new("retained");
    let legacy = serde_json::to_vec(&state).unwrap();
    assert!(
        decode_backend_state(&legacy)
            .unwrap()
            .session_composer
            .is_empty()
    );
    let choices = SessionComposerSettings {
        model: Some(octarium_agent_protocol::ModelIdentity::new(
            "provider", "model",
        )),
        thinking: Some("opaque".to_string().into()),
        options: vec![octarium_domain::session::settings::SessionOptionChange::new("mode", "plan")],
    };
    state
        .mutate(|candidate| {
            candidate.session_composer.insert(id.clone(), choices);
            Ok(())
        })
        .unwrap();
    assert_eq!(
        decode_backend_state(&serde_json::to_vec(&state).unwrap()).unwrap(),
        state
    );
    assert_eq!(
        backend_state_from_shards(shards_from_backend_state(&state)).unwrap(),
        state
    );
    state.remove_workspace(&workspace).unwrap();
    assert!(state.session_composer.is_empty());
}

#[test]
fn invalid_session_titles_do_not_mutate_and_removed_members_are_pruned() {
    let (_, mut state, workspace) = fixture();
    let id = SessionId::new("retained");
    let before = state.clone();
    for invalid in ["   ".into(), "边".repeat(86), "Title\n".into()] {
        assert_eq!(
            state.set_session_title(&id, Some(invalid)),
            Err(BackendStateError::InvalidSessionTitle)
        );
    }
    assert_eq!(
        state.set_session_title(&SessionId::new("absent"), None),
        Err(BackendStateError::InvalidSessionTitle)
    );
    assert_eq!(state, before);
    assert!(state.set_session_title(&id, Some("Title".into())).unwrap());
    state.remove_workspace(&workspace).unwrap();
    assert!(!state.session_titles.contains_key(&id));
}

#[test]
fn strict_v1_upgrade_preserves_authority_and_settles_every_legacy_name() {
    let (_dir, state, id) = fixture();
    let mut old = serde_json::to_value(&state).unwrap();
    old.as_object_mut()
        .unwrap()
        .remove("provisioningNativeAcks");
    old["version"] = 1.into();
    old.as_object_mut().unwrap().remove("provisioning");
    old.as_object_mut().unwrap().remove("provisioningDispatch");
    old.as_object_mut().unwrap().remove("workspaceNaming");
    let bytes = serde_json::to_vec(&old).unwrap();
    let upgraded = decode_backend_state(&bytes).unwrap();
    let mut expected = state;
    expected
        .workspace_naming
        .insert(id.clone(), WorkspaceNaming::legacy_preserved());
    assert_eq!(upgraded, expected);
    assert_eq!(
        upgraded.workspace_naming[&id].provenance,
        WorkspaceNameProvenance::LegacyPreserved
    );
    assert!(upgraded.workspace_naming[&id].auto_name_settled);
    assert_eq!(upgraded.workspace_naming[&id].revision, 0);
    assert_eq!(
        decode_backend_state(&serde_json::to_vec(&upgraded).unwrap()).unwrap(),
        upgraded
    );
    // Old bytes remain an old record; decoding has no publication side effect.
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
        old
    );
}

#[test]
fn codec_rejects_unknown_fields_missing_naming_future_and_mixed_versions() {
    let (_dir, state, _id) = fixture();
    let current = serde_json::to_value(state).unwrap();
    for version in [1, 2, 3, 4, 5] {
        let mut malformed = current.clone();
        malformed["version"] = version.into();
        if version < 5 {
            malformed
                .as_object_mut()
                .unwrap()
                .remove("provisioningNativeAcks");
        }
        if version < 4 {
            malformed
                .as_object_mut()
                .unwrap()
                .remove("provisioningDispatch");
        }
        if version < 3 {
            malformed.as_object_mut().unwrap().remove("provisioning");
        }
        if version == 1 {
            malformed.as_object_mut().unwrap().remove("workspaceNaming");
        }
        malformed["unknown"] = true.into();
        assert!(decode_backend_state(&serde_json::to_vec(&malformed).unwrap()).is_err());
    }
    let mut missing = current.clone();
    missing.as_object_mut().unwrap().remove("workspaceNaming");
    assert!(decode_backend_state(&serde_json::to_vec(&missing).unwrap()).is_err());
    let mut mixed = current;
    mixed["version"] = 1.into();
    assert!(decode_backend_state(&serde_json::to_vec(&mixed).unwrap()).is_err());
    assert!(decode_backend_state(br#"{"version":2,"version":1}"#).is_err());
}

#[test]
fn invalid_v1_registry_is_not_repaired_by_migration() {
    let (_dir, mut state, id) = fixture();
    state.workspaces.get_mut(&id).unwrap().name = " ".into();
    let mut old = serde_json::to_value(state).unwrap();
    old.as_object_mut()
        .unwrap()
        .remove("provisioningNativeAcks");
    old["version"] = 1.into();
    old.as_object_mut().unwrap().remove("provisioning");
    old.as_object_mut().unwrap().remove("provisioningDispatch");
    old.as_object_mut().unwrap().remove("workspaceNaming");
    assert!(decode_backend_state(&serde_json::to_vec(&old).unwrap()).is_err());
}

#[test]
fn name_only_cas_keeps_concurrent_membership_epochs_and_ownership() {
    let (_dir, mut state, id) = fixture();
    let captured = state.workspace_naming[&id].revision;
    let additional = SessionId::new("concurrent-admission");
    state.assign_session(&id, additional.clone()).unwrap();
    let before = state.clone();
    let receipt = state
        .rename_workspace(&id, captured, "Renamed".into())
        .unwrap();
    assert_eq!(
        state.workspaces[&id].session_ids,
        before.workspaces[&id].session_ids
    );
    assert_eq!(state.session_epochs, before.session_epochs);
    assert_eq!(state.session_agents, before.session_agents);
    assert_eq!(state.session_bindings, before.session_bindings);
    assert_eq!(state.projects, before.projects);
    assert_eq!(state.project_agents, before.project_agents);
    assert_eq!(state.revision, before.revision + 1);
    assert_eq!(receipt.revision, captured + 1);
    assert_eq!(receipt.provenance, WorkspaceNameProvenance::User);
    assert!(receipt.auto_name_settled);
    let committed = state.clone();
    assert_eq!(
        state.rename_workspace(&id, captured, "Stale".into()),
        Err(BackendStateError::StaleNamingRevision)
    );
    assert_eq!(state, committed);
}

#[test]
fn unchanged_user_name_settles_placeholder_and_rejects_late_fence() {
    let (_dir, mut state, id) = fixture();
    state.workspace_naming.get_mut(&id).unwrap().provenance = WorkspaceNameProvenance::Placeholder;
    state
        .workspace_naming
        .get_mut(&id)
        .unwrap()
        .auto_name_settled = false;
    let captured = state.workspace_naming[&id].revision;
    let name = state.workspaces[&id].name.clone();
    let receipt = state.rename_workspace(&id, captured, name).unwrap();
    assert!(receipt.auto_name_settled);
    assert_eq!(receipt.provenance, WorkspaceNameProvenance::User);
    let bytes = serde_json::to_vec(&state).unwrap();
    let mut restored = decode_backend_state(&bytes).unwrap();
    assert_eq!(
        restored.rename_workspace(&id, captured, "Late".into()),
        Err(BackendStateError::StaleNamingRevision)
    );
}

#[test]
fn full_definition_update_cannot_bypass_naming_cas() {
    let (_dir, mut state, id) = fixture();
    let mut stale = state.workspaces[&id].clone();
    stale.name = "Wrong path".into();
    state
        .assign_session(&id, SessionId::new("new-member"))
        .unwrap();
    let before = state.clone();
    assert_eq!(
        state.update_workspace(stale),
        Err(BackendStateError::NameMutationRequiresCas)
    );
    assert_eq!(state, before);
}

#[test]
fn invalid_names_publish_neither_name_nor_fence_while_duplicate_names_succeed() {
    let (_dir, mut state, id) = fixture();
    let mut other = state.workspaces[&id].clone();
    other.id = WorkspaceId::new();
    other.name = "Other".into();
    other.session_ids.clear();
    let other_id = other.id.clone();
    state.register_workspace(other.clone()).unwrap();
    // Duplicate WorkspaceId is still rejected atomically.
    let before_dup_id = state.clone();
    assert_eq!(
        state.register_workspace(other),
        Err(BackendStateError::DuplicateWorkspace)
    );
    assert_eq!(state, before_dup_id);

    let captured = state.workspace_naming[&id].revision;
    let before = state.clone();
    for name in [
        "".to_owned(),
        " ".into(),
        "bad\nname".into(),
        "x".repeat(257),
    ] {
        assert!(state.rename_workspace(&id, captured, name).is_err());
        assert_eq!(state, before);
    }
    state
        .rename_workspace(&id, captured, "oThEr".into())
        .unwrap();
    assert_eq!(state.workspaces[&id].name, "oThEr");
    assert_eq!(state.workspaces[&other_id].name, "Other");
    let next = state.workspace_naming[&id].revision;
    state.rename_workspace(&id, next, "x".repeat(256)).unwrap();
}

#[test]
fn deleting_and_recreating_same_id_never_reuses_old_naming_fence() {
    let (_dir, mut state, id) = fixture();
    let row = state.workspaces[&id].clone();
    let captured = state.workspace_naming[&id].revision;
    state.remove_workspace(&id).unwrap();
    assert!(!state.workspace_naming.contains_key(&id));
    state.register_workspace(row).unwrap();
    assert!(state.workspace_naming[&id].revision > captured);
    let before = state.clone();
    assert_eq!(
        state.rename_workspace(&id, captured, "Old dialog".into()),
        Err(BackendStateError::StaleNamingRevision)
    );
    assert_eq!(state, before);
}

#[test]
fn public_mutate_restoring_removed_row_and_naming_cannot_revive_old_fence() {
    let (_dir, mut state, id) = fixture();
    let row = state.workspaces[&id].clone();
    let naming = state.workspace_naming[&id].clone();
    state.remove_workspace(&id).unwrap();
    state
        .mutate(|candidate| {
            candidate.workspaces.insert(id.clone(), row);
            candidate
                .workspace_naming
                .insert(id.clone(), naming.clone());
            Ok(())
        })
        .unwrap();
    let committed = &state.workspace_naming[&id];
    assert_eq!(committed.revision, state.revision);
    assert!(committed.revision > naming.revision);
    assert_eq!(committed.provenance, naming.provenance);
    assert_eq!(committed.auto_name_settled, naming.auto_name_settled);
    let before = state.clone();
    assert_eq!(
        state.rename_workspace(&id, naming.revision, "Old dialog".into()),
        Err(BackendStateError::StaleNamingRevision)
    );
    assert_eq!(state, before);
}

#[test]
fn placeholder_allocation_keeps_flags_and_rename_returns_committed_naming() {
    let (_dir, mut state, id) = fixture();
    let project = state.workspaces[&id].project_id.clone();
    let row = state.allocate_placeholder_workspace(&project).unwrap();
    assert_eq!(state.workspaces[&row.id], row);
    let naming = state.workspace_naming[&row.id].clone();
    assert_eq!(naming.revision, state.revision);
    assert_eq!(naming.provenance, WorkspaceNameProvenance::Placeholder);
    assert!(!naming.auto_name_settled);
    let receipt = state
        .rename_workspace(&row.id, naming.revision, "User".into())
        .unwrap();
    assert_eq!(receipt, state.workspace_naming[&row.id]);
}

#[test]
fn v2_missing_or_inconsistent_naming_metadata_fails_closed() {
    let (_dir, mut state, id) = fixture();
    state
        .workspace_naming
        .get_mut(&id)
        .unwrap()
        .auto_name_settled = false;
    assert_eq!(
        state.validate(),
        Err(BackendStateError::InvalidWorkspaceNaming)
    );
    state.workspace_naming.remove(&id);
    assert_eq!(
        state.validate(),
        Err(BackendStateError::InvalidWorkspaceNaming)
    );
}

#[test]
fn open_sessions_round_trip_legacy_compat_validation_and_pruning() {
    let (_dir, mut state, id) = fixture();
    let session = SessionId::new("retained");

    let mut legacy = serde_json::to_value(&state).unwrap();
    assert!(legacy.get("openSessions").is_none());
    legacy["version"] = serde_json::json!(7);
    let decoded = decode_backend_state(&serde_json::to_vec(&legacy).unwrap()).unwrap();
    assert!(decoded.open_sessions.is_empty());

    state
        .mutate(|candidate| {
            candidate.open_sessions.insert(session.clone());
            Ok(())
        })
        .unwrap();
    assert!(state.open_sessions.contains(&session));
    let encoded = serde_json::to_vec(&state).unwrap();
    let round_tripped = decode_backend_state(&encoded).unwrap();
    assert_eq!(round_tripped.open_sessions, state.open_sessions);

    let shards = shards_from_backend_state(&state);
    assert!(shards.bindings.open_sessions.contains(&session));
    let from_shards = backend_state_from_shards(shards).unwrap();
    assert!(from_shards.open_sessions.contains(&session));

    let mut invalid = state.clone();
    invalid.open_sessions.insert(SessionId::new("ghost"));
    assert_eq!(invalid.validate(), Err(BackendStateError::InvalidSessionId));

    state.remove_workspace(&id).unwrap();
    assert!(state.open_sessions.is_empty());
}
