//! Authenticated file creation inside the workspace-removal fence.
use std::path::Path;

use morino_api::{
    BackendError, ErrorCode, WorkspaceKey,
    files::operations::{FileOperationIntent, FileOperationKey, FileOperationRecord},
};
use morino_store::files::WorkspaceService;
use morino_sync::PoisonExt;
use morino_wire::error::{WireBackendError, WireErrorCode};

use super::DaemonState;
use crate::backend::files::create::{DirectoryCapture, inspect};

struct FileMutation<'a> {
    state: &'a DaemonState,
    workspace: WorkspaceKey,
    ticket: u64,
}
impl Drop for FileMutation<'_> {
    fn drop(&mut self) {
        let mut slots = self.state.workspaces.lock_or_recover();
        if let Some(slot) = slots
            .get_mut(&self.workspace)
            .filter(|slot| slot.ticket == self.ticket)
        {
            slot.active_file_creates -= 1;
            // Also covers failure/unwind. No proof observed during an external
            // mutation is usable when the removal fence is finally released.
            slot.release = None;
        }
    }
}

impl DaemonState {
    pub(crate) fn capture_file_create(
        &self,
        origin: u64,
        workspace: &WorkspaceKey,
        relative: &Path,
    ) -> Result<DirectoryCapture, WireBackendError> {
        let _admission = self.workspace_operation()?;
        self.handle(origin, workspace)?;
        self.files
            .capture_create(origin, workspace, &self.service, relative, || {
                let root = self
                    .file_workspace_root(workspace)
                    .map_err(|error| BackendError::new(ErrorCode::ReadFailed, error.to_string()))?;
                WorkspaceService::for_workspace(root, workspace.workspace.clone())
                    .map_err(|error| BackendError::new(ErrorCode::ReadFailed, error.to_string()))
            })
            .map_err(|error| WireBackendError::from(&error))
    }

    pub(crate) fn create_file(
        &self,
        origin: u64,
        workspace: &WorkspaceKey,
        grant: u64,
        intent: FileOperationIntent,
    ) -> Result<FileOperationRecord, WireBackendError> {
        let _admission = self.workspace_operation()?;
        self.handle(origin, workspace)?;
        let admitted = self
            .files
            .admit_create(origin, workspace, grant, intent)
            .map_err(|error| WireBackendError::from(&error))?;
        // Revoke earlier proof and fence concurrent release preparation through
        // effect AND receipt. No workspace/owner mutex survives filesystem IO.
        let _mutation = self.begin_file_create(workspace)?;
        admitted
            .execute(&self.file_operations, &self.service)
            .map_err(|error| WireBackendError::from(&error))
    }

    fn begin_file_create(
        &self,
        workspace: &WorkspaceKey,
    ) -> Result<FileMutation<'_>, WireBackendError> {
        let mut slots = self.workspaces.lock_or_recover();
        let slot = slots.get_mut(workspace).ok_or_else(|| {
            WireBackendError::new(
                WireErrorCode::NotOpen,
                "file workspace is no longer retained",
            )
        })?;
        let active = slot.active_file_creates.checked_add(1).ok_or_else(|| {
            WireBackendError::new(
                WireErrorCode::QueueFull,
                "workspace file mutation count exhausted",
            )
        })?;
        slot.release_revision = slot.release_revision.checked_add(1).ok_or_else(|| {
            WireBackendError::new(
                WireErrorCode::QueueFull,
                "workspace command revision exhausted",
            )
        })?;
        slot.release = None;
        slot.active_file_creates = active;
        Ok(FileMutation {
            state: self,
            workspace: workspace.clone(),
            ticket: slot.ticket,
        })
    }

    /// Shared-token backend namespace, not a per-GUI privacy boundary. Query
    /// neither acquires a workspace nor reconstructs a root/grant after restart.
    pub(crate) fn inspect_file_operation(
        &self,
        key: &FileOperationKey,
    ) -> Result<Option<FileOperationRecord>, WireBackendError> {
        inspect(&self.file_operations, key).map_err(|error| WireBackendError::from(&error))
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::Cell,
        time::{Duration, Instant},
    };

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    use morino_api::files::operations::FileOperationRefusal;
    use morino_api::{
        BackendId, Command,
        files::operations::{FileCreateKind, FileOperationId, FileOperationStatus},
    };
    use morino_host::StartupConfig;
    use morino_protocol::Epoch;
    use morino_wire::catalog::WireWorkspacePoll;

    use super::*;
    use crate::backend::host::Host;

    mod wire {
        //! Exercise the real named dispatcher and strict typed DTOs over the real store.
        use morino_protocol::{OperationName, OperationRequest, Outcome, RequestId};
        use morino_wire::{WIRE_SCHEMA_VERSION, files::create::*};
        use serde_json::Value;

        use super::*;

        fn scope(state: &DaemonState, workspace: &WorkspaceKey) -> WireFileCreateScope {
            WireFileCreateScope {
                backend: workspace.backend.as_str().into(),
                epoch: state.service.epoch,
                workspace: workspace.workspace.as_str().into(),
            }
        }
        fn answer(
            state: &DaemonState,
            origin: u64,
            action: WireFileCreateAction,
        ) -> Result<WireFileCreateReply, String> {
            answer_json(
                state,
                origin,
                serde_json::to_value(WireFileCreateRequest {
                    schema: WIRE_SCHEMA_VERSION,
                    action,
                })
                .unwrap(),
            )
        }
        fn answer_json(
            state: &DaemonState,
            origin: u64,
            arguments: Value,
        ) -> Result<WireFileCreateReply, String> {
            let request = OperationRequest {
                id: RequestId::new(state.info().backend_id.clone(), state.info().epoch, 1),
                name: OperationName::new(OPERATION_FILE_CREATE).unwrap(),
                arguments,
            };
            match crate::ipc::dispatch::answer(state, origin, &request) {
                Outcome::Completed { body } => {
                    let reply: WireFileCreateReply = serde_json::from_value(body).unwrap();
                    reply.validate().unwrap();
                    Ok(reply)
                }
                Outcome::Failed { error } => Err(error.code),
                other => panic!("unexpected wire outcome {other:?}"),
            }
        }
        fn capture(
            state: &DaemonState,
            workspace: &WorkspaceKey,
        ) -> (WireFileCreateScope, u64, WireFileOperationAuthority) {
            let scope = scope(state, workspace);
            let reply = answer(
                state,
                1,
                WireFileCreateAction::Capture {
                    scope: scope.clone(),
                    parent_relative: String::new(),
                },
            )
            .unwrap();
            let WireFileCreateValue::Captured {
                scope: returned,
                grant,
                authority,
            } = reply.value
            else {
                panic!("capture reply");
            };
            assert_eq!(returned, scope);
            (scope, grant, authority)
        }
        fn original(
            workspace: &WorkspaceKey,
            authority: WireFileOperationAuthority,
            name: &str,
        ) -> WireFileOperationIntent {
            WireFileOperationIntent {
                key: WireFileOperationKey {
                    backend: workspace.backend.as_str().into(),
                    workspace: workspace.workspace.as_str().into(),
                    operation: FileOperationId::generate().unwrap().as_str().into(),
                },
                authority,
                kind: WireFileCreateKind::File,
                name: name.into(),
            }
        }

        #[test]
        fn typed_dispatch_creates_once_and_inspects_without_current_workspace_or_root() {
            let (dir, state, workspace) = fixture();
            assert!(
                state
                    .bootstrap()
                    .capabilities
                    .features
                    .iter()
                    .any(|f| f == FEATURE_FILE_CREATE)
            );
            acquire(&state, 1, &workspace);
            let (scope, grant, authority) = capture(&state, &workspace);
            let intent = original(&workspace, authority, "typed");
            let reply = answer(
                &state,
                1,
                WireFileCreateAction::Execute {
                    scope: scope.clone(),
                    grant,
                    intent: intent.clone(),
                },
            )
            .unwrap();
            let WireFileCreateValue::Original {
                key,
                record: Some(record),
            } = reply.value
            else {
                panic!("original receipt");
            };
            assert_eq!(record.intent, intent);
            assert!(matches!(
                record.status,
                WireFileOperationStatus::Completed { .. }
            ));
            assert!(dir.path().join("project/typed").is_file());
            assert_eq!(
                answer(
                    &state,
                    1,
                    WireFileCreateAction::Execute {
                        scope,
                        grant,
                        intent
                    }
                )
                .unwrap_err(),
                "denied"
            );
            state.release_origin(1);
            std::fs::rename(dir.path().join("project"), dir.path().join("moved")).unwrap();
            let observed = answer(
                &state,
                9,
                WireFileCreateAction::Inspect { key: key.clone() },
            )
            .unwrap();
            assert_eq!(
                observed.value,
                WireFileCreateValue::Original {
                    key,
                    record: Some(record)
                }
            );
            state.shutdown().unwrap();
        }

        #[test]
        fn typed_dispatch_refuses_wrong_scope_and_damaged_payload_without_consuming_grant() {
            let (dir, state, workspace) = fixture();
            acquire(&state, 1, &workspace);
            let (scope, grant, authority) = capture(&state, &workspace);
            let intent = original(&workspace, authority, "safe");
            let mut stale_scope = scope.clone();
            stale_scope.epoch += 1;
            let mut stale_intent = intent.clone();
            stale_intent.authority.service_epoch = stale_scope.epoch;
            assert_eq!(
                answer(
                    &state,
                    1,
                    WireFileCreateAction::Execute {
                        scope: stale_scope,
                        grant,
                        intent: stale_intent
                    }
                )
                .unwrap_err(),
                "stale_revision"
            );
            assert_eq!(
                answer(
                    &state,
                    2,
                    WireFileCreateAction::Execute {
                        scope: scope.clone(),
                        grant,
                        intent: intent.clone()
                    }
                )
                .unwrap_err(),
                "denied"
            );
            let mut replaced = intent.clone();
            replaced.authority.parent = WireFileObjectIdentity::Unix {
                device: 9,
                inode: 9,
            };
            assert_eq!(
                answer(
                    &state,
                    1,
                    WireFileCreateAction::Execute {
                        scope: scope.clone(),
                        grant,
                        intent: replaced
                    }
                )
                .unwrap_err(),
                "conflict"
            );
            let good = serde_json::to_value(WireFileCreateRequest {
                schema: WIRE_SCHEMA_VERSION,
                action: WireFileCreateAction::Execute {
                    scope: scope.clone(),
                    grant,
                    intent: intent.clone(),
                },
            })
            .unwrap();
            for (path, value) in [
                ("/schema", serde_json::json!(WIRE_SCHEMA_VERSION + 1)),
                ("/action/intent/name", serde_json::json!("../escape")),
            ] {
                let mut bad = good.clone();
                *bad.pointer_mut(path).unwrap() = value;
                assert!(answer_json(&state, 1, bad).is_err());
            }
            assert!(!dir.path().join("project/safe").exists());
            answer(
                &state,
                1,
                WireFileCreateAction::Execute {
                    scope,
                    grant,
                    intent,
                },
            )
            .unwrap();
            assert!(dir.path().join("project/safe").is_file());
            state.shutdown().unwrap();
        }

        #[test]
        fn typed_directory_has_a_durable_result_and_missing_inspection_is_not_execution() {
            let (dir, state, workspace) = fixture();
            acquire(&state, 1, &workspace);
            let (scope, grant, authority) = capture(&state, &workspace);
            let mut intent = original(&workspace, authority, "folder");
            intent.kind = WireFileCreateKind::Directory;
            let reply = answer(
                &state,
                1,
                WireFileCreateAction::Execute {
                    scope,
                    grant,
                    intent: intent.clone(),
                },
            )
            .unwrap();
            #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
            assert!(matches!(
                reply.value,
                WireFileCreateValue::Original {
                    record: Some(WireFileOperationRecord {
                        status: WireFileOperationStatus::Refused {
                            reason: WireFileOperationRefusal::Unsupported,
                            ..
                        },
                        ..
                    }),
                    ..
                }
            ));
            #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
            assert!(!dir.path().join("project/folder").exists());
            #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
            {
                assert!(matches!(
                    reply.value,
                    WireFileCreateValue::Original {
                        record: Some(WireFileOperationRecord {
                            status: WireFileOperationStatus::Completed { .. },
                            ..
                        }),
                        ..
                    }
                ));
                assert!(dir.path().join("project/folder").is_dir());
            }
            intent.key.operation = FileOperationId::generate().unwrap().as_str().into();
            let reply = answer(
                &state,
                1,
                WireFileCreateAction::Inspect {
                    key: intent.key.clone(),
                },
            )
            .unwrap();
            assert_eq!(
                reply.value,
                WireFileCreateValue::Original {
                    key: intent.key,
                    record: None
                }
            );
            state.shutdown().unwrap();
        }
    }

    fn fixture() -> (tempfile::TempDir, DaemonState, WorkspaceKey) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir(&root).unwrap();
        super::super::tests::fixture_with_dependencies(
            dir,
            root,
            crate::agents::fixture_dependencies(),
        )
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
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        {
            assert!(matches!(
                receipt.status,
                FileOperationStatus::Completed { .. }
            ));
            assert!(dir.path().join("project/folder").is_dir());
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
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
        let called = Cell::new(false);
        let command = Command::PrepareWorkspaceRelease {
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
        let host = Host::open(
            StartupConfig {
                session_root_override: Some(dir.path().join("sessions")),
                data_dir: dir.path().to_path_buf(),
                runtime_history_dir: None,
                worktrees_dir: None,
            },
            Epoch(2),
            crate::agents::fixture_dependencies(),
        )
        .unwrap();
        let (owner, info, capabilities) = host.into_parts();
        let service =
            morino_api::identity::allocate_service_id(owner.backend_id().clone()).unwrap();
        let reopened = DaemonState::new(owner, info, capabilities, service);
        assert_eq!(
            reopened.inspect_file_operation(&key).unwrap(),
            Some(receipt)
        );
        let mut foreign = key;
        foreign.backend = BackendId::parse("foreign-backend").unwrap();
        assert_eq!(
            reopened.inspect_file_operation(&foreign).unwrap_err().code,
            WireErrorCode::WrongBackend
        );
        assert!(reopened.workspaces.lock().unwrap().is_empty());
        reopened.shutdown().unwrap();
    }
}
