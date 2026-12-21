//! Dispatch-slot custody controls. No test here sends native input.
use super::*;
use crate::{
    persistence::{BackendStateError, BackendStateV4},
    workspaces::WorkspaceDispatchAdmission,
};

fn reserve(
    adapter: &WorkspaceRegistryAdapter,
    project: ProjectId,
    index: usize,
) -> WorkspaceReservationRecord {
    adapter
        .reserve_workspace_original(request(project, index), &Policy)
        .unwrap()
}

fn seed_cursor(
    adapter: &WorkspaceRegistryAdapter,
    native_path: std::path::PathBuf,
) -> octarium_api::MessageKey {
    use octarium_agent_protocol::{AgentKey, NativeSessionIdentity, NativeSessionRef};
    let workspace = adapter.snapshot().workspaces[0].id.clone();
    let session = SessionId::new("cursor-session");
    let (_, epoch) = adapter
        .bind_session_launch(&workspace, session.clone(), Some("pi"), "pi")
        .unwrap();
    let native = SessionId::new("native-cursor-session");
    adapter
        .confirm_session_binding(crate::persistence::SessionBinding::new(
            session.clone(),
            workspace.clone(),
            AgentKey::new("pi"),
            NativeSessionIdentity::new(native.clone(), NativeSessionRef::file(native_path)),
        ))
        .unwrap();
    let cursor = octarium_api::MessageKey {
        session: octarium_api::SessionKey {
            workspace: octarium_api::WorkspaceKey {
                backend: backend_id(),
                workspace,
            },
            session: session.clone(),
        },
        source_epoch: epoch,
        native_session: native,
        entry_id: "entry-1".into(),
    };
    adapter
        .compare_and_set_session_read_cursor(&session, None, cursor.clone())
        .unwrap();
    cursor
}

#[test]
fn dispatch_winner_is_call_local_and_drop_duplicate_restart_and_removal_cannot_rearm() {
    let (dir, adapter, paths, project) = setup("dispatch-once");
    let cursor = seed_cursor(&adapter, dir.path().join("project/native.jsonl"));
    let record = reserve(&adapter, project, 0);
    let original_bytes = fs::read(paths.backend_state_path("dispatch-once")).unwrap();
    let naming = adapter
        .workspace_naming(&record.original.workspace)
        .unwrap();
    adapter
        .rename_workspace(
            &record.original.workspace,
            naming.revision,
            "User name".into(),
        )
        .unwrap();
    let before =
        decode_backend_state(&fs::read(paths.backend_state_path("dispatch-once")).unwrap())
            .unwrap();
    let WorkspaceDispatchAdmission::Won(winner) = adapter.arm_workspace_dispatch(&record).unwrap()
    else {
        panic!("first durable arm must win")
    };
    assert_eq!(winner.generation(), "dispatch-once");
    assert_eq!(winner.reservation(), &record);
    assert_eq!(winner.armed().revision, before.revision + 1);
    assert_eq!(winner.armed().reservation_revision, record.revision);
    let armed = winner.armed().clone();
    drop(winner);
    let path = paths.backend_state_path("dispatch-once");
    let written = fs::read(&path).unwrap();
    assert_ne!(written, original_bytes);
    let state = decode_backend_state(&written).unwrap();
    assert_eq!(state.provisioning, vec![record.clone()]);
    assert_eq!(state.provisioning_dispatch, vec![armed.clone()]);
    assert_eq!(state.session_epochs, before.session_epochs);
    assert_eq!(state.session_agents, before.session_agents);
    assert_eq!(state.session_bindings, before.session_bindings);
    assert_eq!(
        before.session_read_cursors.get(&cursor.session.session),
        Some(&cursor)
    );
    assert_eq!(state.session_read_cursors, before.session_read_cursors);
    assert_eq!(state.workspaces, before.workspaces);
    super::super::super::REGISTRY_WRITE_FAULT.with(|fault| fault.set(1));
    assert!(matches!(adapter.arm_workspace_dispatch(&record).unwrap(),
        WorkspaceDispatchAdmission::AlreadyArmed(observed) if observed == armed));
    super::super::super::REGISTRY_WRITE_FAULT.with(|fault| assert_eq!(fault.replace(0), 1));
    assert_eq!(fs::read(&path).unwrap(), written);
    drop(adapter);
    let adapter =
        WorkspaceRegistryAdapter::open_published(paths, "dispatch-once", backend_id()).unwrap();
    adapter
        .remove_workspace(&record.original.workspace)
        .unwrap();
    let removed = fs::read(&path).unwrap();
    assert_eq!(
        adapter
            .session_read_cursor(&cursor.session.session)
            .unwrap(),
        Some(cursor)
    );
    assert_eq!(
        decode_backend_state(&removed).unwrap().session_read_cursors,
        before.session_read_cursors
    );
    assert_eq!(
        adapter
            .workspace_dispatch_armed(&armed.client, &armed.operation)
            .unwrap(),
        Some(armed.clone())
    );
    assert!(matches!(adapter.arm_workspace_dispatch(&record).unwrap(),
        WorkspaceDispatchAdmission::AlreadyArmed(observed) if observed == armed));
    assert_eq!(fs::read(path).unwrap(), removed);
}

#[test]
fn two_adapters_racing_for_one_dispatch_slot_produce_exactly_one_winner() {
    let (_dir, adapter, paths, project) = setup("dispatch-race");
    let record = reserve(&adapter, project, 0);
    let second =
        WorkspaceRegistryAdapter::open_published(paths.clone(), "dispatch-race", backend_id())
            .unwrap();
    let barrier = std::sync::Barrier::new(2);
    let outcomes = std::thread::scope(|scope| {
        let one = scope.spawn(|| {
            barrier.wait();
            adapter.arm_workspace_dispatch(&record).unwrap()
        });
        let two = scope.spawn(|| {
            barrier.wait();
            second.arm_workspace_dispatch(&record).unwrap()
        });
        [one.join().unwrap(), two.join().unwrap()]
    });
    assert_eq!(
        outcomes
            .iter()
            .filter(|outcome| matches!(outcome, WorkspaceDispatchAdmission::Won(_)))
            .count(),
        1
    );
    assert_eq!(
        outcomes
            .iter()
            .filter(|outcome| matches!(outcome, WorkspaceDispatchAdmission::AlreadyArmed(_)))
            .count(),
        1
    );
    let state = decode_backend_state(&fs::read(paths.backend_state_path("dispatch-race")).unwrap())
        .unwrap();
    assert_eq!(state.revision, record.revision + 1);
    assert_eq!(state.provisioning_dispatch.len(), 1);
}

#[test]
fn dispatch_write_failures_never_return_a_winner_and_observation_never_retries() {
    for fault in [1, 2] {
        let (_dir, adapter, paths, project) = setup("dispatch-uncertain");
        let record = reserve(&adapter, project, 0);
        let path = paths.backend_state_path("dispatch-uncertain");
        let before = fs::read(&path).unwrap();
        super::super::super::REGISTRY_WRITE_FAULT.with(|value| value.set(fault));
        assert_eq!(
            adapter.arm_workspace_dispatch(&record).unwrap_err().code,
            ErrorCode::WriteFailed
        );
        let observed = adapter
            .workspace_dispatch_armed(&record.original.client, &record.original.intent.operation)
            .unwrap();
        assert_eq!(observed.is_some(), fault == 2);
        if fault == 1 {
            assert_eq!(fs::read(&path).unwrap(), before);
        }
        drop(adapter);
        let adapter =
            WorkspaceRegistryAdapter::open_published(paths, "dispatch-uncertain", backend_id())
                .unwrap();
        let bytes = fs::read(&path).unwrap();
        assert_eq!(
            adapter
                .workspace_dispatch_armed(
                    &record.original.client,
                    &record.original.intent.operation
                )
                .unwrap(),
            observed
        );
        assert_eq!(fs::read(&path).unwrap(), bytes);
        // No automatic arm after missing: the caller retains an uncertain result.
        if fault == 2 {
            assert!(matches!(
                adapter.arm_workspace_dispatch(&record).unwrap(),
                WorkspaceDispatchAdmission::AlreadyArmed(_)
            ));
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
    }
}

#[test]
fn dispatch_refuses_missing_changed_foreign_and_recreated_member_fences_without_writes() {
    for case in 0..10 {
        let (_dir, adapter, paths, project) = setup("dispatch-fences");
        let record = reserve(&adapter, project, 0);
        let path = paths.backend_state_path("dispatch-fences");
        let mut expected = record.clone();
        match case {
            0 => expected.original.intent.payload.text.push_str("changed"),
            1 => expected.original.client = WorkspaceProvisioningClient::parse("foreign").unwrap(),
            2 => expected.original.intent.operation = WorkspaceProvisioningId::generate().unwrap(),
            3 => {
                adapter
                    .remove_workspace(&record.original.workspace)
                    .unwrap();
            }
            4 => {
                let definition = adapter
                    .snapshot()
                    .workspaces
                    .into_iter()
                    .find(|row| row.id == record.original.workspace)
                    .unwrap();
                adapter.remove_workspace(&definition.id).unwrap();
                adapter.register_workspace(definition).unwrap();
            }
            5..=9 => {
                // Simulate another trusted registry owner changing project,
                // agent or membership before the dispatch transaction rereads it.
                let mut state = decode_backend_state(&fs::read(&path).unwrap()).unwrap();
                state
                    .mutate(|candidate| {
                        match case {
                            5 => {
                                candidate
                                    .session_agents
                                    .insert(record.original.session.clone(), "codex".into());
                            }
                            6 => {
                                let other = candidate
                                    .workspaces
                                    .values()
                                    .find(|row| row.id != record.original.workspace)
                                    .unwrap()
                                    .id
                                    .clone();
                                candidate
                                    .workspaces
                                    .get_mut(&record.original.workspace)
                                    .unwrap()
                                    .session_ids
                                    .clear();
                                candidate
                                    .workspaces
                                    .get_mut(&other)
                                    .unwrap()
                                    .session_ids
                                    .push(record.original.session.clone());
                            }
                            7 => {
                                candidate
                                    .workspaces
                                    .get_mut(&record.original.workspace)
                                    .unwrap()
                                    .session_ids
                                    .clear();
                            }
                            _ => {
                                let new_project = ProjectId::from_persisted_path(
                                    std::path::Path::new("/other-project"),
                                )
                                .unwrap();
                                candidate.projects.insert(
                                    new_project.clone(),
                                    octarium_domain::workspace::ProjectMetadata {
                                        id: new_project.clone(),
                                        display_name: "Other project".into(),
                                        description: None,
                                    },
                                );
                                candidate
                                    .workspaces
                                    .get_mut(&record.original.workspace)
                                    .unwrap()
                                    .project_id = new_project;
                                if case == 9 {
                                    // Move all remaining rows before unregistering
                                    // the captured project so the state stays valid.
                                    let new_project = candidate.workspaces
                                        [&record.original.workspace]
                                        .project_id
                                        .clone();
                                    for row in candidate.workspaces.values_mut() {
                                        row.project_id = new_project.clone();
                                    }
                                    candidate
                                        .projects
                                        .remove(&record.original.intent.target.project);
                                }
                            }
                        }
                        Ok(())
                    })
                    .unwrap();
                crate::persistence::write_backend_state_atomic(&path, &state).unwrap();
            }
            _ => unreachable!(),
        }
        let before = fs::read(&path).unwrap();
        assert!(
            adapter.arm_workspace_dispatch(&expected).is_err(),
            "case {case}"
        );
        assert_eq!(fs::read(&path).unwrap(), before, "case {case}");
        assert!(
            adapter
                .workspace_dispatch_armed(
                    &record.original.client,
                    &record.original.intent.operation
                )
                .unwrap()
                .is_none()
        );
    }
}

#[test]
fn dispatch_history_is_append_only_and_invalid_correlations_are_not_repaired() {
    let (_dir, adapter, paths, project) = setup("dispatch-corruption");
    let record = reserve(&adapter, project, 0);
    let WorkspaceDispatchAdmission::Won(winner) = adapter.arm_workspace_dispatch(&record).unwrap()
    else {
        panic!("winner")
    };
    let marker = winner.armed().clone();
    drop(winner);
    let path = paths.backend_state_path("dispatch-corruption");
    let state = decode_backend_state(&fs::read(&path).unwrap()).unwrap();
    for change in [0, 1] {
        let mut candidate = state.clone();
        let before = candidate.clone();
        assert_eq!(
            candidate.mutate(|candidate| {
                if change == 0 {
                    candidate.provisioning_dispatch.clear();
                } else {
                    candidate.provisioning_dispatch[0].revision += 1;
                }
                Ok(())
            }),
            Err(BackendStateError::ConflictingProvisioning)
        );
        assert_eq!(candidate, before);
    }
    for case in 0..6 {
        let mut corrupt = state.clone();
        match case {
            0 => corrupt.provisioning_dispatch[0].revision = record.revision,
            1 => corrupt.provisioning_dispatch[0].revision = state.revision + 1,
            2 => corrupt.provisioning_dispatch[0].reservation_revision += 1,
            3 => {
                corrupt.provisioning_dispatch[0].client =
                    WorkspaceProvisioningClient::parse("foreign").unwrap()
            }
            4 => {
                corrupt.provisioning_dispatch[0].operation =
                    WorkspaceProvisioningId::generate().unwrap()
            }
            _ => corrupt.provisioning_dispatch.push(marker.clone()),
        }
        let damaged = serde_json::to_vec_pretty(&corrupt).unwrap();
        fs::write(&path, &damaged).unwrap();
        assert!(decode_backend_state(&damaged).is_err());
        assert!(
            adapter
                .workspace_dispatch_armed(&marker.client, &marker.operation)
                .is_err()
        );
        assert!(adapter.arm_workspace_dispatch(&record).is_err());
        assert_eq!(fs::read(&path).unwrap(), damaged);
    }
}

#[test]
fn consuming_winner_excludes_registry_writers_through_the_original_callback() {
    let (_dir, adapter, paths, project) = setup("dispatch-callback");
    let record = reserve(&adapter, project, 0);
    let WorkspaceDispatchAdmission::Won(winner) = adapter.arm_workspace_dispatch(&record).unwrap()
    else {
        panic!("fresh slot")
    };
    let naming = adapter
        .workspace_naming(&record.original.workspace)
        .unwrap();
    let second =
        WorkspaceRegistryAdapter::open_published(paths.clone(), "dispatch-callback", backend_id())
            .unwrap();
    let (entered, observed) = std::sync::mpsc::sync_channel(1);
    let (release, permitted) = std::sync::mpsc::sync_channel(1);
    let (attempted, waiting) = std::sync::mpsc::sync_channel(1);
    std::thread::scope(|scope| {
        let original = &record;
        let send = scope.spawn(move || {
            winner.with_current_member(|current| {
                assert_eq!(current, original);
                assert!(matches!(
                    adapter.try_snapshot().unwrap(),
                    super::super::super::RegistryAccess::WouldBlock
                ));
                assert!(matches!(
                    crate::persistence::SPLIT_STORE_WRITE_LOCK.try_write(),
                    Err(std::sync::TryLockError::WouldBlock)
                ));
                entered.send(()).unwrap();
                // Test barrier only: production callbacks must never wait like this.
                permitted.recv().unwrap();
                Ok(7)
            })
        });
        observed.recv().unwrap();
        let change = scope.spawn(|| {
            attempted.send(()).unwrap();
            second.rename_workspace(
                &record.original.workspace,
                naming.revision,
                "User after dispatch".into(),
            )
        });
        waiting.recv().unwrap();
        release.send(()).unwrap();
        assert_eq!(send.join().unwrap().unwrap(), 7);
        change.join().unwrap().unwrap();
    });
    assert!(matches!(
        second.arm_workspace_dispatch(&record).unwrap(),
        WorkspaceDispatchAdmission::AlreadyArmed(_)
    ));
    let bytes = fs::read(paths.backend_state_path("dispatch-callback")).unwrap();
    assert_eq!(
        decode_backend_state(&bytes)
            .unwrap()
            .provisioning_dispatch
            .len(),
        1
    );
}

#[test]
fn consumed_winner_never_calls_back_after_member_or_activation_invalidation() {
    for case in 0..4 {
        let (_dir, adapter, paths, project) = setup("dispatch-consumed-fences");
        let record = reserve(&adapter, project, 0);
        let WorkspaceDispatchAdmission::Won(winner) =
            adapter.arm_workspace_dispatch(&record).unwrap()
        else {
            panic!("fresh slot")
        };
        let marker = winner.armed().clone();
        match case {
            0 => {
                adapter
                    .remove_workspace(&record.original.workspace)
                    .unwrap();
            }
            1 => {
                let definition = adapter
                    .snapshot()
                    .workspaces
                    .into_iter()
                    .find(|row| row.id == record.original.workspace)
                    .unwrap();
                adapter.remove_workspace(&definition.id).unwrap();
                adapter.register_workspace(definition).unwrap();
            }
            2 => {
                let path = paths.backend_state_path("dispatch-consumed-fences");
                let mut state = decode_backend_state(&fs::read(&path).unwrap()).unwrap();
                state
                    .mutate(|state| {
                        state
                            .session_agents
                            .insert(record.original.session.clone(), "codex".into());
                        Ok(())
                    })
                    .unwrap();
                fs::write(path, serde_json::to_vec_pretty(&state).unwrap()).unwrap();
            }
            _ => {
                let mut activation: serde_json::Value =
                    serde_json::from_slice(&fs::read(paths.activation_path()).unwrap()).unwrap();
                activation["generation"] = "replacement".into();
                fs::write(
                    paths.activation_path(),
                    serde_json::to_vec(&activation).unwrap(),
                )
                .unwrap();
            }
        }
        let before = fs::read(paths.backend_state_path("dispatch-consumed-fences")).unwrap();
        let called = std::cell::Cell::new(false);
        assert!(
            winner
                .with_current_member(|_| {
                    called.set(true);
                    Ok(())
                })
                .is_err()
        );
        assert!(!called.get());
        assert_eq!(
            fs::read(paths.backend_state_path("dispatch-consumed-fences")).unwrap(),
            before
        );
        assert!(
            decode_backend_state(&before)
                .unwrap()
                .provisioning_dispatch
                .contains(&marker)
        );
    }
}

#[test]
fn callback_error_consumes_the_winner_without_granting_a_second_attempt() {
    let (_dir, adapter, paths, project) = setup("dispatch-callback-error");
    let record = reserve(&adapter, project, 0);
    let WorkspaceDispatchAdmission::Won(winner) = adapter.arm_workspace_dispatch(&record).unwrap()
    else {
        panic!("fresh slot")
    };
    let path = paths.backend_state_path("dispatch-callback-error");
    let before = fs::read(&path).unwrap();
    let calls = std::cell::Cell::new(0);
    assert_eq!(
        winner
            .with_current_member::<()>(|_| {
                calls.set(calls.get() + 1);
                Err(octarium_api::BackendError::new(
                    ErrorCode::Backpressure,
                    "native send refused",
                ))
            })
            .unwrap_err()
            .code,
        ErrorCode::Backpressure
    );
    assert_eq!(calls.get(), 1);
    assert!(matches!(
        adapter.arm_workspace_dispatch(&record).unwrap(),
        WorkspaceDispatchAdmission::AlreadyArmed(_)
    ));
    assert_eq!(fs::read(path).unwrap(), before);
}

#[test]
fn multiple_dispatch_markers_retain_strict_commit_order() {
    let (_dir, adapter, paths, project) = setup("dispatch-order");
    let first = reserve(&adapter, project.clone(), 0);
    let second = reserve(&adapter, project, 1);
    let mut markers = Vec::new();
    for record in [&first, &second] {
        let WorkspaceDispatchAdmission::Won(winner) =
            adapter.arm_workspace_dispatch(record).unwrap()
        else {
            panic!("unused slot must win")
        };
        markers.push(winner.armed().clone());
        drop(winner);
    }
    assert!(markers[0].revision < markers[1].revision);
    let path = paths.backend_state_path("dispatch-order");
    let bytes = fs::read(&path).unwrap();
    let state = decode_backend_state(&bytes).unwrap();
    assert_eq!(state.provisioning_dispatch, markers);
    for case in 0..2 {
        let mut invalid = state.clone();
        if case == 0 {
            invalid.provisioning_dispatch[1].revision = markers[0].revision;
        } else {
            invalid.provisioning_dispatch.swap(0, 1);
        }
        assert!(decode_backend_state(&serde_json::to_vec(&invalid).unwrap()).is_err());
    }
    drop(adapter);
    let reopened =
        WorkspaceRegistryAdapter::open_published(paths, "dispatch-order", backend_id()).unwrap();
    for (record, marker) in [&first, &second].into_iter().zip(markers) {
        assert!(matches!(reopened.arm_workspace_dispatch(record).unwrap(),
            WorkspaceDispatchAdmission::AlreadyArmed(observed) if observed == marker));
    }
    assert_eq!(fs::read(&path).unwrap(), bytes);
}

#[test]
fn stale_activation_cannot_arm_or_masquerade_as_missing_dispatch() {
    let (_dir, adapter, paths, project) = setup("dispatch-activation");
    let record = reserve(&adapter, project, 0);
    let path = paths.backend_state_path("dispatch-activation");
    let before = fs::read(&path).unwrap();
    let activation = fs::read(paths.activation_path()).unwrap();
    for field in ["generation", "backendId"] {
        let mut stale: serde_json::Value = serde_json::from_slice(&activation).unwrap();
        stale[field] = "other-generation-or-backend".into();
        fs::write(paths.activation_path(), serde_json::to_vec(&stale).unwrap()).unwrap();
        assert_eq!(
            adapter.arm_workspace_dispatch(&record).unwrap_err().code,
            ErrorCode::StaleService
        );
        assert_eq!(
            adapter
                .workspace_dispatch_armed(
                    &record.original.client,
                    &record.original.intent.operation
                )
                .unwrap_err()
                .code,
            ErrorCode::StaleService
        );
        assert_eq!(fs::read(&path).unwrap(), before);
    }
    fs::write(paths.activation_path(), activation).unwrap();
}

#[test]
fn strict_v1_v2_keep_their_existing_one_mib_read_limit() {
    let (_dir, _adapter, paths, _project) = setup("dispatch-legacy-budget");
    let current: serde_json::Value = serde_json::from_slice(
        &fs::read(paths.backend_state_path("dispatch-legacy-budget")).unwrap(),
    )
    .unwrap();
    for version in [1, 2] {
        let mut old = current.clone();
        old["version"] = version.into();
        old.as_object_mut()
            .unwrap()
            .remove("provisioningNativeAcks");
        old.as_object_mut().unwrap().remove("provisioning");
        old.as_object_mut().unwrap().remove("provisioningDispatch");
        if version == 1 {
            old.as_object_mut().unwrap().remove("workspaceNaming");
        }
        let mut bytes = serde_json::to_vec(&old).unwrap();
        decode_backend_state(&bytes).unwrap();
        bytes.resize(crate::persistence::MAX_METADATA_BYTES + 1, b' ');
        assert!(
            decode_backend_state(&bytes)
                .unwrap_err()
                .to_string()
                .contains("legacy backend registry exceeds byte budget")
        );
    }
}

#[test]
fn strict_v3_upgrade_preserves_originals_read_only_then_arm_writes_current_version_at_same_path() {
    let (dir, adapter, paths, project) = setup("dispatch-v3");
    let cursor = seed_cursor(&adapter, dir.path().join("project/native.jsonl"));
    let mut original = request(project, 0);
    // >1MiB v3 remains within its existing 32MiB budget, unlike v1/v2.
    original.intent.payload.text = "x".repeat(1024 * 1024 + 1);
    let record = adapter
        .reserve_workspace_original(original, &Policy)
        .unwrap();
    let path = paths.backend_state_path("dispatch-v3");
    let current = decode_backend_state(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        current.session_read_cursors.get(&cursor.session.session),
        Some(&cursor)
    );
    let mut old = serde_json::to_value(&current).unwrap();
    old["version"] = 3.into();
    old.as_object_mut()
        .unwrap()
        .remove("provisioningNativeAcks");
    old.as_object_mut().unwrap().remove("openSessions");
    old.as_object_mut().unwrap().remove("provisioningDispatch");
    let legacy = serde_json::to_vec_pretty(&old).unwrap();
    fs::write(&path, &legacy).unwrap();
    drop(adapter);
    let adapter =
        WorkspaceRegistryAdapter::open_published(paths.clone(), "dispatch-v3", backend_id())
            .unwrap();
    assert_eq!(fs::read(&path).unwrap(), legacy);
    let mut expected = current.clone();
    expected.open_sessions.clear();
    assert_eq!(decode_backend_state(&legacy).unwrap(), expected);
    assert!(
        adapter
            .workspace_dispatch_armed(&record.original.client, &record.original.intent.operation)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        adapter
            .reserve_workspace_original(record.original.clone(), &Policy)
            .unwrap(),
        record
    );
    assert_eq!(fs::read(&path).unwrap(), legacy);
    assert!(matches!(
        adapter.arm_workspace_dispatch(&record).unwrap(),
        WorkspaceDispatchAdmission::Won(_)
    ));
    let written: BackendStateV4 = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(written.version, crate::persistence::BACKEND_STATE_VERSION);
    assert_eq!(written.revision, current.revision + 1);
    assert_eq!(written.provisioning, current.provisioning);
    assert_eq!(written.session_read_cursors, current.session_read_cursors);
    assert_eq!(written.provisioning_dispatch.len(), 1);
    let value = serde_json::to_value(&written).unwrap();
    let mut unknown_marker = value.clone();
    unknown_marker["provisioningDispatch"][0]["permission_to_execute"] = true.into();
    assert!(decode_backend_state(&serde_json::to_vec(&unknown_marker).unwrap()).is_err());
    let mut duplicate_version = serde_json::to_vec(&value).unwrap();
    duplicate_version.pop();
    duplicate_version.extend_from_slice(b",\"version\":5}");
    assert!(decode_backend_state(&duplicate_version).is_err());
    for field in [
        "provisioning",
        "provisioningDispatch",
        "provisioningNativeAcks",
    ] {
        let mut missing = value.clone();
        missing.as_object_mut().unwrap().remove(field);
        assert!(decode_backend_state(&serde_json::to_vec(&missing).unwrap()).is_err());
        let mut null = value.clone();
        null[field] = serde_json::Value::Null;
        assert!(decode_backend_state(&serde_json::to_vec(&null).unwrap()).is_err());
        let mut bytes = serde_json::to_vec(&value).unwrap();
        bytes.pop();
        bytes.extend_from_slice(format!(",\"{field}\":[]}}").as_bytes());
        assert!(decode_backend_state(&bytes).is_err());
    }
    for version in [1, 2, 3, 4] {
        let mut mixed = value.clone();
        mixed["version"] = version.into();
        assert!(decode_backend_state(&serde_json::to_vec(&mixed).unwrap()).is_err());
    }
}
