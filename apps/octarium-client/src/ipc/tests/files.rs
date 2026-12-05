//! Persisted file identity adaptation over an authenticated production lane.

use octarium_domain::workspace::WorkspaceFileId;
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    files::{WireFileFailure, WireFileOperation, WireFileReply, WireFileValue},
    ids::WirePath,
    registry::WireClientImport,
};

use octarium_api::WorkspaceKey;
use octarium_client_ipc::files::FileAccess;
use octarium_ui_files::{directory_stream::DirectoryLane, editor::source::CapturedSource};

#[path = "files/create_tests.rs"]
mod create_tests;
#[cfg(unix)]
#[path = "files/tree_tests.rs"]
mod tree_tests;
use crate::ipc::fixtures::ScriptedControl;

fn peer(workspace: WorkspaceKey, path: WorkspaceFileId, reply: WireFileReply) -> ScriptedControl {
    let artifact = WireClientImport {
        schema: WIRE_SCHEMA_VERSION,
        backend: octarium_wire::ids::WireBackendId::from_api(&workspace.backend),
        format: octarium_wire::registry::CLIENT_IMPORT_FORMAT.into(),
        bytes: vec![],
    };
    ScriptedControl::with_files(
        artifact,
        serde_json::json!({"projects": [], "workspaces": [], "workspace_naming": {}}),
        move |request| {
            assert_eq!(request.schema, WIRE_SCHEMA_VERSION);
            assert_eq!(request.workspace.to_api().unwrap(), workspace);
            let WireFileOperation::Resolve { path: requested } = request.operation else {
                panic!("expected persisted file resolution");
            };
            assert_eq!(requested.to_path_buf(), path.as_path());
            reply.clone()
        },
    )
}

fn workspace() -> WorkspaceKey {
    WorkspaceKey {
        backend: octarium_api::BackendId::parse("settings-import").unwrap(),
        workspace: octarium_domain::workspace::WorkspaceId::new(),
    }
}

#[test]
fn files_tree_refuses_missing_capabilities_before_opening_a_stream() {
    use octarium_wire::files::{FEATURE_FILES_TREE_DELTA, FEATURE_FILES_TREE_STREAM};

    let workspace = workspace();
    let artifact = WireClientImport {
        schema: WIRE_SCHEMA_VERSION,
        backend: octarium_wire::ids::WireBackendId::from_api(&workspace.backend),
        format: octarium_wire::registry::CLIENT_IMPORT_FORMAT.into(),
        bytes: vec![],
    };
    let peer = ScriptedControl::new(
        artifact,
        serde_json::json!({"projects": [], "workspaces": [], "workspace_naming": {}}),
    );
    for features in [
        vec![],
        vec![FEATURE_FILES_TREE_STREAM],
        vec![FEATURE_FILES_TREE_DELTA],
    ] {
        let mut bootstrap = peer.control.bootstrap().clone();
        bootstrap.capabilities.features = features.into_iter().map(str::to_owned).collect();
        let files = DirectoryLane::new(
            peer.control.client().requests.clone(),
            workspace.clone(),
            octarium_client_ipc::files::tree::supports_directory_patches(&bootstrap),
        );
        assert!(
            matches!(files.replica(), Err(detail) if detail.contains("does not support Files directory patches"))
        );
    }
}

#[test]
fn persisted_file_identity_decodes_relative_and_absolute_paths() {
    let directory = tempfile::tempdir().unwrap();
    for resolved in [
        std::path::PathBuf::from("src/main.rs"),
        directory.path().join("main.rs"),
    ] {
        let workspace = workspace();
        let file = WorkspaceFileId::new("main.rs").unwrap();
        let peer = peer(
            workspace.clone(),
            file.clone(),
            WireFileReply {
                schema: WIRE_SCHEMA_VERSION,
                workspace: (&workspace).into(),
                outcome: Ok(WireFileValue::Resolved {
                    path: WirePath::from_path(&resolved).unwrap(),
                }),
            },
        );
        let files = CapturedSource::new(peer.control.client().requests.clone(), workspace);
        assert_eq!(files.resolve_identity(&file).unwrap().as_path(), resolved);
    }
}

#[test]
fn persisted_file_identity_preserves_failures_and_rejects_foreign_replies() {
    let workspace = workspace();
    let file = WorkspaceFileId::new("main.rs").unwrap();
    let good = WireFileReply {
        schema: WIRE_SCHEMA_VERSION,
        workspace: (&workspace).into(),
        outcome: Ok(WireFileValue::Closed),
    };
    let mut denied = good.clone();
    denied.outcome = Err(WireFileFailure::Denied);
    let mut schema = good.clone();
    schema.schema += 1;
    let mut foreign = good.clone();
    foreign.workspace = (&WorkspaceKey {
        backend: workspace.backend.clone(),
        workspace: octarium_domain::workspace::WorkspaceId::new(),
    })
        .into();
    for (reply, expected) in [
        (denied, "daemon file identity: Denied"),
        (good, "unexpected daemon file identity response"),
        (schema, "file response names another workspace or schema"),
        (foreign, "file response names another workspace or schema"),
    ] {
        let peer = peer(workspace.clone(), file.clone(), reply);
        let files = CapturedSource::new(peer.control.client().requests.clone(), workspace.clone());
        assert_eq!(files.resolve_identity(&file).unwrap_err(), expected);
    }
}

#[test]
fn load_image_async_reassembles_chunks_verifies_digest_and_closes_handle() {
    use std::sync::{Arc, Mutex};

    use octarium_store::files::{FileOperationError, WorkspaceService};
    use octarium_wire::files::WireFileFingerprint;

    let workspace = workspace();
    let dir = tempfile::tempdir().unwrap();
    let assets_dir = dir.path().join("assets");
    std::fs::create_dir_all(&assets_dir).unwrap();
    let payload: Vec<u8> = (0..=255_u8).cycle().take(1024).collect();
    std::fs::write(assets_dir.join("demo.png"), &payload).unwrap();
    let file = WorkspaceFileId::new("assets/demo.png").unwrap();
    let fingerprint = WorkspaceService::for_workspace(dir.path(), workspace.workspace.clone())
        .unwrap()
        .load_image(&workspace.workspace, &file)
        .unwrap()
        .fingerprint()
        .clone();
    let closed = Arc::new(Mutex::new(Vec::<u64>::new()));
    let closed_hook = closed.clone();
    let payload_for_peer = payload.clone();
    let workspace_for_peer = workspace.clone();
    let artifact = WireClientImport {
        schema: WIRE_SCHEMA_VERSION,
        backend: octarium_wire::ids::WireBackendId::from_api(&workspace.backend),
        format: octarium_wire::registry::CLIENT_IMPORT_FORMAT.into(),
        bytes: vec![],
    };
    let peer = ScriptedControl::with_files(
        artifact,
        serde_json::json!({"projects": [], "workspaces": [], "workspace_naming": {}}),
        move |request| {
            let outcome = match request.operation {
                WireFileOperation::ImageOpen { path } => Ok(WireFileValue::Image {
                    image: 42,
                    path,
                    fingerprint: WireFileFingerprint::from(&fingerprint),
                    size: payload_for_peer.len() as u64,
                }),
                WireFileOperation::ImageRead { image, offset } => {
                    assert_eq!(image, 42);
                    let start = offset as usize;
                    let end = (start + 300).min(payload_for_peer.len());
                    Ok(WireFileValue::ImageChunk {
                        image,
                        offset,
                        bytes: payload_for_peer[start..end].to_vec(),
                    })
                }
                WireFileOperation::ImageClose { image } => {
                    closed_hook.lock().unwrap().push(image);
                    Ok(WireFileValue::Closed)
                }
                other => panic!("unexpected operation {other:?}"),
            };
            WireFileReply {
                schema: WIRE_SCHEMA_VERSION,
                workspace: (&workspace_for_peer).into(),
                outcome,
            }
        },
    );
    let backend = workspace.backend.clone();
    let files = CapturedSource::new(peer.control.client().requests.clone(), workspace);
    let loaded = crate::async_runtime::block_on(files.load_image_async(&file)).unwrap();
    assert_eq!(loaded.file_id(), &file);
    assert_eq!(loaded.bytes().as_ref(), payload.as_slice());
    assert_eq!(*closed.lock().unwrap(), vec![42]);

    let bad_files = CapturedSource::new(
        peer.control.client().requests.clone(),
        WorkspaceKey {
            backend: backend.clone(),
            workspace: octarium_domain::workspace::WorkspaceId::new(),
        },
    );
    assert!(matches!(
        crate::async_runtime::block_on(bad_files.load_image_async(&file)),
        Err(FileOperationError::ReadFailed(_))
    ));
}

#[test]
fn load_image_async_rejects_digest_mismatch_and_closes_handle() {
    use std::sync::{Arc, Mutex};

    use octarium_store::files::{FileFingerprint, FileOperationError};
    use octarium_wire::files::WireFileFingerprint;

    let workspace = workspace();
    let file = WorkspaceFileId::new("assets/bad.png").unwrap();
    let payload = b"corrupted-bytes".to_vec();
    let fingerprint = FileFingerprint {
        size: payload.len() as u64,
        modified_nanos: None,
        identity: None,
        content_digest: [9_u8; 32],
    };
    let closed = Arc::new(Mutex::new(Vec::<u64>::new()));
    let closed_hook = closed.clone();
    let workspace_for_peer = workspace.clone();
    let artifact = WireClientImport {
        schema: WIRE_SCHEMA_VERSION,
        backend: octarium_wire::ids::WireBackendId::from_api(&workspace.backend),
        format: octarium_wire::registry::CLIENT_IMPORT_FORMAT.into(),
        bytes: vec![],
    };
    let peer = ScriptedControl::with_files(
        artifact,
        serde_json::json!({"projects": [], "workspaces": [], "workspace_naming": {}}),
        move |request| {
            let outcome = match request.operation {
                WireFileOperation::ImageOpen { path } => Ok(WireFileValue::Image {
                    image: 7,
                    path,
                    fingerprint: WireFileFingerprint::from(&fingerprint),
                    size: payload.len() as u64,
                }),
                WireFileOperation::ImageRead { image, offset } => Ok(WireFileValue::ImageChunk {
                    image,
                    offset,
                    bytes: payload.clone(),
                }),
                WireFileOperation::ImageClose { image } => {
                    closed_hook.lock().unwrap().push(image);
                    Ok(WireFileValue::Closed)
                }
                other => panic!("unexpected operation {other:?}"),
            };
            WireFileReply {
                schema: WIRE_SCHEMA_VERSION,
                workspace: (&workspace_for_peer).into(),
                outcome,
            }
        },
    );
    let files = CapturedSource::new(peer.control.client().requests.clone(), workspace);
    let err = crate::async_runtime::block_on(files.load_image_async(&file)).unwrap_err();
    assert!(matches!(err, FileOperationError::ChangedDuringOperation));
    assert_eq!(*closed.lock().unwrap(), vec![7]);
}

#[test]
fn rename_and_delete_entry_async_round_trip_over_wire() {
    use std::path::Path;

    use octarium_api::BackendId;
    use octarium_domain::workspace::{WorkspaceFileId, WorkspaceId};
    use octarium_ui_files::mutate::TreeMutation;

    let workspace = WorkspaceKey {
        backend: BackendId::parse("local").unwrap(),
        workspace: WorkspaceId::new(),
    };
    let workspace_for_peer = workspace.clone();
    let artifact = WireClientImport {
        schema: WIRE_SCHEMA_VERSION,
        backend: octarium_wire::ids::WireBackendId::from_api(&workspace.backend),
        format: octarium_wire::registry::CLIENT_IMPORT_FORMAT.into(),
        bytes: vec![],
    };
    let peer = ScriptedControl::with_files(
        artifact,
        serde_json::json!({"projects": [], "workspaces": [], "workspace_naming": {}}),
        move |request| {
            let outcome = match request.operation {
                WireFileOperation::Rename { path, new_name } => {
                    assert_eq!(path.to_path_buf(), Path::new("old.txt"));
                    assert_eq!(new_name, "new.txt");
                    Ok(WireFileValue::Renamed {
                        path: WirePath::new("new.txt").unwrap(),
                    })
                }
                WireFileOperation::Delete { path } => {
                    assert_eq!(path.to_path_buf(), Path::new("new.txt"));
                    Ok(WireFileValue::Deleted)
                }
                other => panic!("unexpected operation {other:?}"),
            };
            WireFileReply {
                schema: WIRE_SCHEMA_VERSION,
                workspace: (&workspace_for_peer).into(),
                outcome,
            }
        },
    );
    let access = || FileAccess::new(&peer.control.client().requests, &workspace);
    let old = WorkspaceFileId::new("old.txt").unwrap();
    let renamed = WorkspaceFileId::new("new.txt").unwrap();
    crate::async_runtime::block_on(TreeMutation::Rename("new.txt".into()).execute(access(), &old))
        .unwrap();
    crate::async_runtime::block_on(TreeMutation::Delete.execute(access(), &renamed)).unwrap();
}

impl crate::ClientControl {
    pub(crate) fn inspect_file_create(
        &self,
        original: &octarium_client_ipc::file_create::FileCreateOriginal,
    ) -> octarium_client_ipc::file_create::FileCreateOutcome {
        use octarium_client_ipc::file_create::FileCreateOutcome;

        match self.control_client() {
            Ok(lane) => original.inspect_on(&lane.requests),
            Err(crate::RemoteError::Operation(error))
                if error.code == octarium_api::ErrorCode::Busy =>
            {
                FileCreateOutcome::Busy(error.detail)
            }
            Err(error) => FileCreateOutcome::Unknown(error.to_string()),
        }
    }
}
