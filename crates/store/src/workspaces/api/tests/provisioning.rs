//! Registry-only first-Send reservation regressions, not executor tests.
mod dispatch;
mod native_ack;
use octarium_api::{
    ErrorCode,
    workspace::{drafts::*, provisioning::*},
};
use octarium_domain::workspace::{ProjectId, WorkspaceNameProvenance};

use super::*;
use crate::persistence::{BackendStateV3, decode_backend_state};

struct Policy;
impl WorkspaceReservationPreflight for Policy {
    fn validate_session(
        &self,
        agent: &str,
        settings: &WorkspaceDraftSettings,
        payload: &WorkspaceDraftPayload,
    ) -> Result<(), octarium_api::BackendError> {
        if agent != "pi"
            || settings.thinking.as_deref().is_some_and(|s| s != "low")
            || settings.model.is_some()
            || payload
                .attachments
                .iter()
                .any(|a| matches!(a, WorkspaceDraftAttachment::Image { .. }))
        {
            return Err(octarium_api::BackendError::new(
                ErrorCode::Unsupported,
                "unsupported cached agent/settings/payload",
            ));
        }
        Ok(())
    }
}
fn request(project: ProjectId, index: usize) -> WorkspaceReservationRequest {
    WorkspaceReservationRequest {
        client: WorkspaceProvisioningClient::parse("trusted-client").unwrap(),
        workspace: WorkspaceId::new(),
        session: SessionId::new(format!("reserved-{index}")),
        intent: WorkspaceDraftIntent {
            operation: WorkspaceProvisioningId::parse(format!("{index:048x}")).unwrap(),
            draft: WorkspaceDraftId::generate().unwrap(),
            source_revision: 1,
            target: WorkspaceDraftTarget {
                worktree_base: None,
                backend: backend_id(),
                project,
                agent: WorkspaceDraftAgent::Session { agent: "pi".into() },
                settings: WorkspaceDraftSettings::default(),
            },
            payload: WorkspaceDraftPayload {
                text: "first payload".into(),
                attachments: vec![
                    WorkspaceDraftAttachment::TextFile {
                        name: "first.txt".into(),
                        text: "frozen".into()
                    };
                    2
                ],
            },
        },
    }
}
fn setup(
    generation: &str,
) -> (
    tempfile::TempDir,
    WorkspaceRegistryAdapter,
    SplitStorePaths,
    ProjectId,
) {
    let dir = tempdir().unwrap();
    let root = dir.path().join("project");
    fs::create_dir(&root).unwrap();
    let (adapter, paths) = open(dir.path(), generation);
    let workspace = register_project_with_workspace(&adapter, root, "New workspace", None);
    (dir, adapter, paths, workspace.project_id)
}

#[test]
fn reservation_identity_boundaries_preserve_durable_sessions_and_refuse_atomically() {
    let (_dir, adapter, paths, project) = setup("reservation-identities");
    let path = paths.backend_state_path("reservation-identities");
    let mut retained = Vec::new();
    for (index, session) in [
        "s".repeat(128),
        "s".repeat(129),
        "é".repeat(256),
        " leading inner trailing ".into(),
    ]
    .into_iter()
    .enumerate()
    {
        let mut original = request(project.clone(), index);
        original.session = SessionId::new(session);
        retained.push(
            adapter
                .reserve_workspace_original(original, &Policy)
                .unwrap(),
        );
    }
    struct UnexpectedPolicy;
    impl WorkspaceReservationPreflight for UnexpectedPolicy {
        fn validate_session(
            &self,
            _: &str,
            _: &WorkspaceDraftSettings,
            _: &WorkspaceDraftPayload,
        ) -> Result<(), octarium_api::BackendError> {
            panic!("invalid identity must be refused before host preflight")
        }
    }
    let before = fs::read(&path).unwrap();
    for session in [
        String::new(),
        "s".repeat(513),
        "é".repeat(257),
        "line\nbreak".into(),
    ] {
        let mut original = request(project.clone(), 10);
        original.session = SessionId::new(session);
        assert_eq!(
            adapter
                .reserve_workspace_original(original, &UnexpectedPolicy)
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput
        );
        assert_eq!(fs::read(&path).unwrap(), before);
    }
    for agent in [
        "a".repeat(129),
        "a b".into(),
        "é".into(),
        "agent/name".into(),
    ] {
        let mut original = request(project.clone(), 10);
        original.intent.target.agent = WorkspaceDraftAgent::Session { agent };
        assert_eq!(
            adapter
                .reserve_workspace_original(original, &UnexpectedPolicy)
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput
        );
        assert_eq!(fs::read(&path).unwrap(), before);
    }
    drop(adapter);
    let reopened =
        WorkspaceRegistryAdapter::open_published(paths, "reservation-identities", backend_id())
            .unwrap();
    for record in retained {
        assert_eq!(
            reopened
                .workspace_reservation(&record.original.client, &record.original.intent.operation)
                .unwrap(),
            Some(record)
        );
    }
}

#[test]
fn reservation_atomically_retains_original_destination_epoch_settings_and_restart() {
    let (_dir, adapter, paths, project) = setup("reservation");
    let path = paths.backend_state_path("reservation");
    let before = decode_backend_state(&fs::read(&path).unwrap()).unwrap();
    let mut original = request(project, 1);
    original.intent.target.settings.thinking = Some("low".into());
    let record = adapter
        .reserve_workspace_original(original.clone(), &Policy)
        .unwrap();
    let state = decode_backend_state(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(state.revision, before.revision + 1);
    assert_eq!(state.provisioning, vec![record.clone()]);
    assert_eq!(record.original, original);
    assert_eq!(record.revision, state.revision);
    assert_eq!(
        state.session_epochs[&original.session],
        record.membership_epoch
    );
    assert_eq!(state.session_agents[&original.session], "pi");
    assert_eq!(
        state.workspaces[&original.workspace].session_ids,
        vec![original.session.clone()]
    );
    assert_eq!(state.workspaces[&original.workspace].name, "New workspace");
    assert_eq!(
        state.workspace_naming[&original.workspace].provenance,
        WorkspaceNameProvenance::Placeholder
    );
    assert!(!state.workspace_naming[&original.workspace].auto_name_settled);
    assert_eq!(state.project_agents, before.project_agents);
    assert_eq!(state.session_bindings, before.session_bindings);
    let bytes = fs::read(&path).unwrap();
    struct Unavailable;
    impl WorkspaceReservationPreflight for Unavailable {
        fn validate_session(
            &self,
            _: &str,
            _: &WorkspaceDraftSettings,
            _: &WorkspaceDraftPayload,
        ) -> Result<(), octarium_api::BackendError> {
            panic!("duplicate must be an original read, not a fresh preflight");
        }
    }
    assert_eq!(
        adapter
            .reserve_workspace_original(original.clone(), &Unavailable)
            .unwrap(),
        record
    );
    drop(adapter);
    let reopened =
        WorkspaceRegistryAdapter::open_published(paths, "reservation", backend_id()).unwrap();
    assert_eq!(
        reopened
            .workspace_reservation(&original.client, &original.intent.operation)
            .unwrap(),
        Some(record.clone())
    );
    assert_eq!(
        reopened
            .reserve_workspace_original(original.clone(), &Policy)
            .unwrap(),
        record
    );
    assert_eq!(fs::read(&path).unwrap(), bytes);
    for changed in 0..7 {
        let mut conflict = original.clone();
        match changed {
            0 => conflict.intent.payload.text.push('!'),
            1 => conflict.intent.target.settings.thinking = None,
            2 => {
                conflict.intent.target.agent = WorkspaceDraftAgent::Session {
                    agent: "other".into(),
                }
            }
            3 => conflict.workspace = WorkspaceId::new(),
            4 => conflict.session = SessionId::new("different"),
            5 => {
                conflict.intent.target.project =
                    ProjectId::from_persisted_path(std::path::Path::new("/elsewhere")).unwrap()
            }
            _ => conflict.intent.payload.attachments.reverse(),
        }
        // Identical duplicate occurrences are intentionally indistinguishable.
        if changed == 6 {
            conflict.intent.payload.attachments.pop();
        }
        assert!(
            reopened
                .reserve_workspace_original(conflict, &Policy)
                .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
}

#[test]
fn preflight_rejection_after_concurrent_commit_returns_only_the_exact_original() {
    struct CommitThenRefuse<'a> {
        adapter: &'a WorkspaceRegistryAdapter,
        competing: WorkspaceReservationRequest,
    }
    impl WorkspaceReservationPreflight for CommitThenRefuse<'_> {
        fn validate_session(
            &self,
            _: &str,
            _: &WorkspaceDraftSettings,
            _: &WorkspaceDraftPayload,
        ) -> Result<(), octarium_api::BackendError> {
            let adapter = self.adapter;
            let competing = self.competing.clone();
            std::thread::scope(|scope| {
                scope
                    .spawn(move || adapter.reserve_workspace_original(competing, &Policy))
                    .join()
                    .unwrap()
                    .unwrap();
            });
            Err(octarium_api::BackendError::new(
                ErrorCode::Unsupported,
                "policy unavailable after another observer committed",
            ))
        }
    }
    for changed in [false, true] {
        let (_dir, adapter, paths, project) = setup("concurrent-duplicate");
        let original = request(project, 0);
        let mut competing = original.clone();
        if changed {
            competing.intent.payload.text.push('!');
        }
        let result = adapter.reserve_workspace_original(
            original.clone(),
            &CommitThenRefuse {
                adapter: &adapter,
                competing: competing.clone(),
            },
        );
        let record = adapter
            .workspace_reservation(&original.client, &original.intent.operation)
            .unwrap()
            .unwrap();
        assert_eq!(record.original, competing);
        if changed {
            assert_eq!(result.unwrap_err().code, ErrorCode::Rejected);
        } else {
            assert_eq!(result.unwrap(), record);
        }
        let state = decode_backend_state(
            &fs::read(paths.backend_state_path("concurrent-duplicate")).unwrap(),
        )
        .unwrap();
        assert_eq!(state.provisioning, vec![record.clone()]);
        assert_eq!(state.revision, record.revision);
        assert_eq!(state.workspaces.len(), 2);
    }
}

#[test]
fn preflight_reentrant_snapshot_and_rejection_never_publish_or_write() {
    struct Reentrant<'a> {
        adapter: &'a WorkspaceRegistryAdapter,
        project: ProjectId,
    }
    impl WorkspaceReservationPreflight for Reentrant<'_> {
        fn validate_session(
            &self,
            _: &str,
            _: &WorkspaceDraftSettings,
            _: &WorkspaceDraftPayload,
        ) -> Result<(), octarium_api::BackendError> {
            // The reservation must not hold registry locks here: this call
            // previously reported `WouldBlock` instead of reading a snapshot.
            assert!(self.adapter.try_snapshot().is_ok());
            assert!(
                self.adapter
                    .snapshot()
                    .workspaces
                    .iter()
                    .any(|workspace| workspace.project_id == self.project)
            );
            Err(octarium_api::BackendError::new(
                ErrorCode::Unsupported,
                "policy refused after reading authority",
            ))
        }
    }
    let (_dir, adapter, paths, project) = setup("reentrant");
    let path = paths.backend_state_path("reentrant");
    let bytes = fs::read(&path).unwrap();
    let workspaces = adapter.snapshot().workspaces.len();
    let refused = adapter
        .reserve_workspace_original(
            request(project.clone(), 0),
            &Reentrant {
                adapter: &adapter,
                project,
            },
        )
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::Unsupported);
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(adapter.snapshot().workspaces.len(), workspaces);
}

#[test]
fn preflight_authority_mutation_is_revalidated_before_commit() {
    struct Mutating<'a> {
        adapter: &'a WorkspaceRegistryAdapter,
        project: ProjectId,
        workspace: WorkspaceId,
        session: SessionId,
    }
    impl WorkspaceReservationPreflight for Mutating<'_> {
        fn validate_session(
            &self,
            _: &str,
            _: &WorkspaceDraftSettings,
            _: &WorkspaceDraftPayload,
        ) -> Result<(), octarium_api::BackendError> {
            assert!(self.adapter.try_snapshot().is_ok());
            self.adapter
                .register_workspace(octarium_domain::workspace::WorkspaceDefinition {
                    id: self.workspace.clone(),
                    project_id: self.project.clone(),
                    checkout: None,
                    name: "policy mutation".into(),
                    session_ids: vec![self.session.clone()],
                })
                .unwrap();
            Ok(())
        }
    }
    let (_dir, adapter, paths, project) = setup("revalidate");
    let original = request(project.clone(), 0);
    let refused = adapter
        .reserve_workspace_original(
            original.clone(),
            &Mutating {
                adapter: &adapter,
                project,
                workspace: original.workspace.clone(),
                session: original.session.clone(),
            },
        )
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::Rejected);
    assert_eq!(
        adapter
            .workspace_reservation(&original.client, &original.intent.operation)
            .unwrap(),
        None
    );
    let state =
        decode_backend_state(&fs::read(paths.backend_state_path("revalidate")).unwrap()).unwrap();
    assert!(state.provisioning.is_empty());
    assert_eq!(
        state.workspaces[&original.workspace].name,
        "policy mutation"
    );
}

#[test]
fn preflight_refusals_missing_foreign_project_and_terminal_have_no_effects() {
    let (_dir, adapter, paths, project) = setup("preflight");
    let path = paths.backend_state_path("preflight");
    let bytes = fs::read(&path).unwrap();
    for case in 0..7 {
        let mut original = request(project.clone(), case);
        match case {
            0 => {
                original.intent.target.agent = WorkspaceDraftAgent::Session {
                    agent: "unknown".into(),
                }
            }
            1 => {
                original.intent.target.agent = WorkspaceDraftAgent::Terminal {
                    product: octarium_domain::workspace::TerminalAgentKind::ClaudeCode,
                }
            }
            2 => original.intent.target.settings.thinking = Some("invalid".into()),
            3 => {
                original.intent.target.project =
                    ProjectId::from_persisted_path(std::path::Path::new("/missing")).unwrap()
            }
            4 => original.intent.target.backend = BackendId::parse("foreign").unwrap(),
            5 => original.intent.payload.text = "x".repeat(4 * 1024 * 1024 + 1),
            _ => original
                .intent
                .payload
                .attachments
                .push(WorkspaceDraftAttachment::Image {
                    mime_type: "image/png".into(),
                    data: "data".into(),
                    display_name: None,
                }),
        }
        assert!(
            adapter
                .reserve_workspace_original(original, &Policy)
                .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
}

#[test]
fn uncertain_write_before_and_after_publication_never_changes_proposed_identity() {
    for fault in [1, 2] {
        let (_dir, adapter, paths, project) = setup("uncertain");
        let original = request(project, 1);
        let path = paths.backend_state_path("uncertain");
        let before = fs::read(&path).unwrap();
        super::super::REGISTRY_WRITE_FAULT.with(|value| value.set(fault));
        assert!(
            adapter
                .reserve_workspace_original(original.clone(), &Policy)
                .is_err()
        );
        let observed = adapter
            .workspace_reservation(&original.client, &original.intent.operation)
            .unwrap();
        assert_eq!(observed.is_some(), fault == 2);
        if fault == 1 {
            assert_eq!(fs::read(&path).unwrap(), before);
        }
        drop(adapter);
        let adapter =
            WorkspaceRegistryAdapter::open_published(paths, "uncertain", backend_id()).unwrap();
        let record = adapter
            .reserve_workspace_original(original.clone(), &Policy)
            .unwrap();
        assert_eq!(record.original, original);
        assert_eq!(adapter.snapshot().workspaces.len(), 2);
        if let Some(observed) = observed {
            assert_eq!(observed, record);
        }
    }
}

#[test]
fn capacity_never_evicts_originals_and_exact_duplicate_is_read_only() {
    // `MAX_WORKSPACES` in `persistence/metadata/validation.rs` is 16. Live rows
    // and the 64-record historical ledger are separate bounds.
    const MAX_LIVE_WORKSPACES: usize = 16;
    let (_dir, adapter, paths, project) = setup("capacity");
    let first = request(project.clone(), 0);
    adapter
        .reserve_workspace_original(first.clone(), &Policy)
        .unwrap();
    adapter.remove_workspace(&first.workspace).unwrap();

    let mut retained = vec![first];
    for index in 1..MAX_LIVE_WORKSPACES {
        let original = request(project.clone(), index);
        adapter
            .reserve_workspace_original(original.clone(), &Policy)
            .unwrap();
        retained.push(original);
    }
    assert_eq!(adapter.snapshot().workspaces.len(), MAX_LIVE_WORKSPACES);
    let path = paths.backend_state_path("capacity");
    let bytes = fs::read(&path).unwrap();
    let refused = adapter
        .reserve_workspace_original(request(project.clone(), MAX_LIVE_WORKSPACES), &Policy)
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::Unsupported);
    assert_eq!(fs::read(&path).unwrap(), bytes);

    for original in &retained[1..] {
        adapter.remove_workspace(&original.workspace).unwrap();
    }
    assert_eq!(adapter.snapshot().workspaces.len(), 1);
    for index in MAX_LIVE_WORKSPACES..MAX_WORKSPACE_RESERVATIONS {
        let original = request(project.clone(), index);
        adapter
            .reserve_workspace_original(original.clone(), &Policy)
            .unwrap();
        adapter.remove_workspace(&original.workspace).unwrap();
    }
    let state = decode_backend_state(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(state.provisioning.len(), MAX_WORKSPACE_RESERVATIONS);
    let bytes = fs::read(&path).unwrap();
    let refused = adapter
        .reserve_workspace_original(request(project, MAX_WORKSPACE_RESERVATIONS), &Policy)
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::Oversized);
    assert_eq!(fs::read(&path).unwrap(), bytes);
    let first = retained[0].clone();
    assert_eq!(
        adapter
            .reserve_workspace_original(first.clone(), &Policy)
            .unwrap()
            .original,
        first
    );
    assert_eq!(fs::read(path).unwrap(), bytes);
}

#[test]
fn whole_serialized_budget_refuses_atomically_and_large_payload_reopens() {
    let (_dir, adapter, paths, project) = setup("budget");
    // Escaping expands each body from 4MiB to 24MiB, still valid draft budget.
    let mut first = request(project.clone(), 0);
    first.intent.payload = WorkspaceDraftPayload {
        text: "\0".repeat(4 * 1024 * 1024),
        attachments: vec![],
    };
    adapter
        .reserve_workspace_original(first.clone(), &Policy)
        .unwrap();
    let path = paths.backend_state_path("budget");
    let bytes = fs::read(&path).unwrap();
    assert!(bytes.len() > crate::persistence::MAX_METADATA_BYTES);
    assert!(bytes.len() < MAX_BACKEND_REGISTRY_BYTES);
    let mut second = request(project, 1);
    second.intent.payload = first.intent.payload.clone();
    let refused = adapter
        .reserve_workspace_original(second, &Policy)
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::Oversized);
    assert_eq!(fs::read(&path).unwrap(), bytes);
    drop(adapter);
    let reopened = WorkspaceRegistryAdapter::open_published(paths, "budget", backend_id()).unwrap();
    assert_eq!(
        reopened
            .workspace_reservation(&first.client, &first.intent.operation)
            .unwrap()
            .unwrap()
            .original,
        first
    );
}

#[test]
fn strict_v2_upgrade_is_read_only_preserves_fences_and_next_write_is_current_version() {
    let (_dir, adapter, paths, project) = setup("v2-upgrade");
    let original = request(project, 1);
    let path = paths.backend_state_path("v2-upgrade");
    let state = decode_backend_state(&fs::read(&path).unwrap()).unwrap();
    let mut old = serde_json::to_value(&state).unwrap();
    old["version"] = 2.into();
    old.as_object_mut()
        .unwrap()
        .remove("provisioningNativeAcks");
    old.as_object_mut().unwrap().remove("provisioning");
    old.as_object_mut().unwrap().remove("provisioningDispatch");
    let bytes = serde_json::to_vec(&old).unwrap();
    fs::write(&path, &bytes).unwrap();
    drop(adapter);
    let adapter =
        WorkspaceRegistryAdapter::open_published(paths.clone(), "v2-upgrade", backend_id())
            .unwrap();
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(decode_backend_state(&bytes).unwrap(), state);
    adapter
        .reserve_workspace_original(original, &Policy)
        .unwrap();
    let current: BackendStateV3 = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(current.version, crate::persistence::BACKEND_STATE_VERSION);
    assert_eq!(current.revision, state.revision + 1);
    assert_eq!(current.session_bindings, state.session_bindings);
    for (id, naming) in &state.workspace_naming {
        assert_eq!(&current.workspace_naming[id], naming);
    }
    let mut malformed = serde_json::to_value(&current).unwrap();
    malformed.as_object_mut().unwrap().remove("provisioning");
    assert!(decode_backend_state(&serde_json::to_vec(&malformed).unwrap()).is_err());
    malformed = serde_json::to_value(&current).unwrap();
    malformed["version"] = (crate::persistence::BACKEND_STATE_VERSION + 1).into();
    assert!(decode_backend_state(&serde_json::to_vec(&malformed).unwrap()).is_err());
    malformed = old;
    malformed["provisioning"] = serde_json::json!([]);
    assert!(decode_backend_state(&serde_json::to_vec(&malformed).unwrap()).is_err());
}

#[test]
fn corrupt_original_is_not_repaired_and_foreign_client_cannot_claim_it() {
    let (_dir, adapter, paths, project) = setup("corrupt-original");
    let original = request(project, 1);
    let record = adapter
        .reserve_workspace_original(original.clone(), &Policy)
        .unwrap();
    let foreign = WorkspaceProvisioningClient::parse("another-authenticated-caller").unwrap();
    assert!(
        adapter
            .workspace_reservation(&foreign, &original.intent.operation)
            .unwrap()
            .is_none()
    );
    let mut conflict = original.clone();
    conflict.client = foreign;
    assert!(
        adapter
            .reserve_workspace_original(conflict, &Policy)
            .is_err()
    );
    let path = paths.backend_state_path("corrupt-original");
    let state = decode_backend_state(&fs::read(&path).unwrap()).unwrap();
    let mut corrupt = serde_json::to_value(&state).unwrap();
    corrupt["provisioning"][0]["membership_epoch"] = (record.membership_epoch + 1).into();
    let damaged = serde_json::to_vec(&corrupt).unwrap();
    fs::write(&path, &damaged).unwrap();
    assert!(
        adapter
            .reserve_workspace_original(original, &Policy)
            .is_err()
    );
    assert_eq!(fs::read(&path).unwrap(), damaged);
    assert!(
        WorkspaceRegistryAdapter::open_published(paths, "corrupt-original", backend_id()).is_err()
    );
}

#[test]
fn removed_destination_keeps_historical_original_but_never_reallocates_it() {
    let (_dir, adapter, paths, project) = setup("historical");
    let original = request(project, 1);
    let record = adapter
        .reserve_workspace_original(original.clone(), &Policy)
        .unwrap();
    adapter.remove_workspace(&original.workspace).unwrap();
    let path = paths.backend_state_path("historical");
    let bytes = fs::read(&path).unwrap();
    assert_eq!(
        adapter
            .reserve_workspace_original(original.clone(), &Policy)
            .unwrap(),
        record
    );
    assert!(
        !adapter
            .snapshot()
            .workspaces
            .iter()
            .any(|w| w.id == original.workspace)
    );
    assert_eq!(fs::read(path).unwrap(), bytes);
}

#[test]
fn racing_checkout_allocators_cannot_replace_the_first_durable_destination() {
    let (dir, adapter, paths, project) = setup("checkout-race");
    let mut original = request(project, 11);
    original.intent.target.worktree_base = Some("a".repeat(40));
    let first = dir.path().join("first");
    let second = dir.path().join("second");
    fs::create_dir(&first).unwrap();
    fs::create_dir(&second).unwrap();
    // A caller without daemon authority cannot fall back to the project root.
    assert_eq!(
        adapter
            .reserve_workspace_original(original.clone(), &Policy)
            .unwrap_err()
            .code,
        ErrorCode::Unsupported
    );
    let (observed, created) = adapter
        .reserve_with_checkout(original.clone(), &Policy, |base| {
            assert_eq!(base, "a".repeat(40));
            let (_, won) =
                adapter.reserve_with_checkout(original.clone(), &Policy, |_| Ok(first.clone()))?;
            assert!(won);
            Ok(second)
        })
        .unwrap();
    assert!(!created);
    let state = decode_backend_state(&fs::read(paths.backend_state_path("checkout-race")).unwrap())
        .unwrap();
    assert_eq!(state.provisioning, vec![observed]);
    assert_eq!(
        state.workspaces[&original.workspace].checkout.as_ref(),
        Some(&first)
    );
    let (_, created) = adapter
        .reserve_with_checkout(original, &Policy, |_| {
            panic!("duplicate must skip allocation")
        })
        .unwrap();
    assert!(!created);
}
