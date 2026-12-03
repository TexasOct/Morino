#[cfg(not(any(target_os = "linux", target_os = "macos")))]
use octarium_api::files::operations::FileOperationRefusal;
use octarium_api::files::operations::{FileCreateKind, FileOperationId, FileOperationStatus};

use super::*;

mod wire;

fn fixture() -> (tempfile::TempDir, DaemonState, WorkspaceKey) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir(&root).unwrap();
    super::super::tests::fixture_with_dependencies(dir, root, crate::agents::fixture_dependencies())
}
fn acquire(state: &DaemonState, origin: u64, workspace: &WorkspaceKey) {
    state.register_close_owner(origin);
    state.files.register_origin(origin);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut poll = state.acquire(origin, workspace);
    loop {
        match poll {
            WireWorkspacePoll::Ready { .. } => return,
            WireWorkspacePoll::Pending { ticket } => {
                assert!(Instant::now() < deadline, "fixture acquisition timed out");
                std::thread::sleep(Duration::from_millis(2));
                poll = state.poll(origin, ticket);
            }
            other => panic!("fixture acquisition failed: {other:?}"),
        }
    }
}
fn operation_key(workspace: &WorkspaceKey, operation: FileOperationId) -> FileOperationKey {
    FileOperationKey {
        backend: workspace.backend.clone(),
        workspace: workspace.workspace.clone(),
        operation,
    }
}

fn intent(
    capture: &DirectoryCapture,
    workspace: &WorkspaceKey,
    operation: FileOperationId,
    kind: FileCreateKind,
    name: &str,
) -> FileOperationIntent {
    FileOperationIntent {
        key: operation_key(workspace, operation),
        authority: capture.authority.clone(),
        kind,
        name: name.into(),
    }
}

#[test]
fn internal_create_requires_acquired_origin_and_original_directory_custody() {
    let (dir, state, workspace) = fixture();
    assert_eq!(
        state
            .capture_file_create(1, &workspace, Path::new(""))
            .unwrap_err()
            .code,
        WireErrorCode::NotOpen
    );
    acquire(&state, 1, &workspace);
    state.files.register_origin(2);
    assert_eq!(
        state
            .capture_file_create(2, &workspace, Path::new(""))
            .unwrap_err()
            .code,
        WireErrorCode::Denied
    );
    let capture = state
        .capture_file_create(1, &workspace, Path::new(""))
        .unwrap();
    let operation = FileOperationId::generate().unwrap();
    assert_eq!(
        state
            .create_file(
                2,
                &workspace,
                capture.grant,
                intent(
                    &capture,
                    &workspace,
                    operation.clone(),
                    FileCreateKind::File,
                    "created"
                )
            )
            .unwrap_err()
            .code,
        WireErrorCode::Denied
    );
    let before = state.workspaces.lock().unwrap()[&workspace].release_revision;
    let receipt = state
        .create_file(
            1,
            &workspace,
            capture.grant,
            intent(
                &capture,
                &workspace,
                operation.clone(),
                FileCreateKind::File,
                "created",
            ),
        )
        .unwrap();
    assert!(matches!(
        receipt.status,
        FileOperationStatus::Completed { .. }
    ));
    assert_eq!(
        state.workspaces.lock().unwrap()[&workspace].release_revision,
        before + 1
    );
    assert!(dir.path().join("project/created").is_file());
    assert_eq!(
        state
            .create_file(
                1,
                &workspace,
                capture.grant,
                intent(
                    &capture,
                    &workspace,
                    FileOperationId::generate().unwrap(),
                    FileCreateKind::File,
                    "again"
                )
            )
            .unwrap_err()
            .code,
        WireErrorCode::Denied
    );
    state.release(1, &workspace).unwrap();
    assert_eq!(
        state
            .inspect_file_operation(&operation_key(&workspace, operation))
            .unwrap(),
        Some(receipt)
    );
    assert!(!dir.path().join("project/again").exists());
    state.shutdown().unwrap();
}

#[test]
fn removal_fence_and_scope_reacquisition_cannot_retarget_a_capture() {
    let (dir, state, workspace) = fixture();
    acquire(&state, 1, &workspace);
    let capture = state
        .capture_file_create(1, &workspace, Path::new(""))
        .unwrap();
    let operation = FileOperationId::generate().unwrap();
    {
        let _removal = state.workspace_admission.try_write().unwrap();
        assert_eq!(
            state
                .capture_file_create(1, &workspace, Path::new(""))
                .unwrap_err()
                .code,
            WireErrorCode::Busy
        );
        assert_eq!(
            state
                .create_file(
                    1,
                    &workspace,
                    capture.grant,
                    intent(
                        &capture,
                        &workspace,
                        operation.clone(),
                        FileCreateKind::File,
                        "blocked"
                    )
                )
                .unwrap_err()
                .code,
            WireErrorCode::Busy
        );
    }
    state.release(1, &workspace).unwrap();
    acquire(&state, 1, &workspace);
    assert_eq!(
        state
            .create_file(
                1,
                &workspace,
                capture.grant,
                intent(
                    &capture,
                    &workspace,
                    operation.clone(),
                    FileCreateKind::File,
                    "blocked"
                )
            )
            .unwrap_err()
            .code,
        WireErrorCode::Denied
    );
    assert_eq!(
        state
            .inspect_file_operation(&operation_key(&workspace, operation))
            .unwrap(),
        None
    );
    assert!(!dir.path().join("project/blocked").exists());
    let capture = state
        .capture_file_create(1, &workspace, Path::new(""))
        .unwrap();
    let receipt = state
        .create_file(
            1,
            &workspace,
            capture.grant,
            intent(
                &capture,
                &workspace,
                FileOperationId::generate().unwrap(),
                FileCreateKind::Directory,
                "folder",
            ),
        )
        .unwrap();
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        assert!(matches!(
            receipt.status,
            FileOperationStatus::Completed { .. }
        ));
        assert!(dir.path().join("project/folder").is_dir());
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        assert!(matches!(
            receipt.status,
            FileOperationStatus::Refused {
                reason: FileOperationRefusal::Unsupported,
                ..
            }
        ));
        assert!(!dir.path().join("project/folder").exists());
    }
    state.shutdown().unwrap();
}

#[test]
fn release_preparation_and_retirement_wait_for_external_mutation_receipts() {
    let (_dir, state, workspace) = fixture();
    acquire(&state, 1, &workspace);
    let before = state.workspaces.lock().unwrap()[&workspace].release_revision;
    let mutation = state.begin_file_create(&workspace).unwrap();
    assert_eq!(
        state.workspaces.lock().unwrap()[&workspace].active_file_creates,
        1
    );
    let called = std::cell::Cell::new(false);
    let command = octarium_api::Command::PrepareWorkspaceRelease {
        workspace: workspace.clone(),
    };
    let result = state.admit_command(&workspace, &command, || {
        called.set(true);
        Ok(())
    });
    assert_eq!(result.unwrap_err().code, ErrorCode::Busy);
    assert!(!called.get());
    assert_eq!(
        state.retire(1, &workspace).unwrap_err().code,
        WireErrorCode::Busy
    );
    drop(mutation);
    let slots = state.workspaces.lock().unwrap();
    assert_eq!(slots[&workspace].active_file_creates, 0);
    assert!(slots[&workspace].release.is_none());
    assert_eq!(slots[&workspace].release_revision, before + 1);
    drop(slots);
    assert!(state.admit_command(&workspace, &command, || Ok(())).is_ok());
    state.shutdown().unwrap();
}

#[test]
fn original_receipts_survive_daemon_reconstruction_without_workspace_reacquisition() {
    let (dir, state, workspace) = fixture();
    acquire(&state, 1, &workspace);
    let capture = state
        .capture_file_create(1, &workspace, Path::new(""))
        .unwrap();
    let operation = FileOperationId::generate().unwrap();
    let receipt = state
        .create_file(
            1,
            &workspace,
            capture.grant,
            intent(
                &capture,
                &workspace,
                operation.clone(),
                FileCreateKind::File,
                "retained",
            ),
        )
        .unwrap();
    let key = operation_key(&workspace, operation);
    state.release_origin(1);
    state.shutdown().unwrap();
    drop(state);
    // Same activated backend, new service epoch; no acquired workspace or root
    // reconstruction is involved in asking about the original durable record.
    let host = crate::backend::host::Host::open(
        octarium_host::StartupConfig {
            session_root_override: Some(dir.path().join("sessions")),
            metadata_path: dir.path().join("metadata.json"),
        },
        octarium_protocol::Epoch(2),
        crate::agents::fixture_dependencies(),
    )
    .unwrap();
    let (owner, info, capabilities) = host.into_parts();
    let service = octarium_api::identity::allocate_service_id(owner.backend_id().clone()).unwrap();
    let reopened = DaemonState::new(owner, info, capabilities, service);
    assert_eq!(
        reopened.inspect_file_operation(&key).unwrap(),
        Some(receipt)
    );
    let mut foreign = key;
    foreign.backend = octarium_api::BackendId::parse("foreign-backend").unwrap();
    assert_eq!(
        reopened.inspect_file_operation(&foreign).unwrap_err().code,
        WireErrorCode::WrongBackend
    );
    assert!(reopened.workspaces.lock().unwrap().is_empty());
    reopened.shutdown().unwrap();
}
