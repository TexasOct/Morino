use std::sync::mpsc;

use morino_api::BackendId;
use morino_domain::workspace::WorkspaceId;

use super::*;
fn key() -> WorkspaceKey {
    WorkspaceKey {
        backend: BackendId::parse("file-resource-test").unwrap(),
        workspace: WorkspaceId::parse("workspace").unwrap(),
    }
}
fn generation(service: &FileService, origin: u64, key: &WorkspaceKey) -> u64 {
    service.state.lock().unwrap().origins[&origin].scopes[key]
}
#[test]
fn files_tree_drain_waits_for_the_revoked_workspaces_own_holds() {
    let files = FileService::default();
    let archived = key();
    let neighbor = WorkspaceKey {
        workspace: WorkspaceId::parse("neighbor").unwrap(),
        ..archived.clone()
    };
    files.register_origin(1);
    files.acquire_scope(1, &archived);
    files.acquire_scope(1, &neighbor);
    let old_generation = generation(&files, 1, &archived);
    let old = files.hold_tree(1, &archived, old_generation).unwrap();
    let other = files
        .hold_tree(1, &neighbor, generation(&files, 1, &neighbor))
        .unwrap();

    files.retire(&archived);
    assert!(files.hold_tree(1, &archived, old_generation).is_none());
    assert_eq!(
        files
            .drain_workspace(&archived, Instant::now())
            .unwrap_err()
            .code,
        WireErrorCode::DeadlineExceeded
    );
    drop(old);
    files.drain_workspace(&archived, Instant::now()).unwrap();
    assert_eq!(
        files
            .drain_workspace(&neighbor, Instant::now())
            .unwrap_err()
            .code,
        WireErrorCode::DeadlineExceeded
    );
    drop(other);
    files.drain_workspace(&neighbor, Instant::now()).unwrap();
}

#[test]
fn image_reads_reserve_their_allocation_until_the_reader_finishes() {
    let service = FileService::default();
    let workspace = key();
    service.register_origin(1);
    service.acquire_scope(1, &workspace);
    service.register_origin(2);
    service.acquire_scope(2, &workspace);
    let first = service
        .reserve_image(1, &workspace, generation(&service, 1, &workspace))
        .unwrap();
    let second = service
        .reserve_image(2, &workspace, generation(&service, 2, &workspace))
        .unwrap();
    assert!(
        service
            .reserve_image(1, &workspace, generation(&service, 1, &workspace))
            .is_err()
    );
    service.release_origin(1);
    // EOF revokes publication authority, but cannot pretend its active reader
    // has released an allocation before it actually returns.
    assert!(
        service
            .reserve_image(2, &workspace, generation(&service, 2, &workspace))
            .is_err()
    );
    drop(first);
    let next = service
        .reserve_image(2, &workspace, generation(&service, 2, &workspace))
        .unwrap();
    assert_eq!(service.state.lock().unwrap().loading_images.len(), 2);
    drop((second, next));
    assert!(service.state.lock().unwrap().loading_images.is_empty());
}
#[test]
fn an_image_open_cannot_publish_after_scope_release_and_reacquisition() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("image.png"), "snapshot").unwrap();
    let files = Arc::new(FileService::default());
    let workspace = key();
    files.register_origin(1);
    files.acquire_scope(1, &workspace);
    let old = generation(&files, 1, &workspace);
    let (started_tx, started_rx) = mpsc::channel();
    let (resume_tx, resume_rx) = mpsc::channel();
    let worker_files = files.clone();
    let worker_key = workspace.clone();
    let service =
        WorkspaceService::for_workspace(root.path(), workspace.workspace.clone()).unwrap();
    let worker = std::thread::spawn(move || {
        worker_files.run(
            1,
            &worker_key,
            || {
                started_tx.send(()).unwrap();
                resume_rx.recv().unwrap();
                Ok(service)
            },
            WireFileOperation::ImageOpen {
                path: WirePath::new("image.png").unwrap(),
            },
        )
    });
    started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    files.release_scope(1, &workspace);
    files.acquire_scope(1, &workspace);
    assert_ne!(generation(&files, 1, &workspace), old);
    resume_tx.send(()).unwrap();
    assert_eq!(worker.join().unwrap().unwrap_err(), WireFileFailure::Denied);
    let state = files.state.lock().unwrap();
    assert!(state.origins[&1].images.is_empty());
    assert!(state.loading_images.is_empty());
}
#[test]
fn file_resources_expire_and_can_be_closed_after_the_root_disappears() {
    let root = tempfile::tempdir().unwrap();
    let files = FileService::default();
    let workspace = key();
    files.register_origin(1);
    files.acquire_scope(1, &workspace);
    let service =
        WorkspaceService::for_workspace(root.path(), workspace.workspace.clone()).unwrap();
    let WireFileValue::Watch { watch } = files
        .run(1, &workspace, || Ok(service), WireFileOperation::WatchOpen)
        .unwrap()
    else {
        panic!("watch")
    };
    let unavailable = || Err(read_failure("root no longer mounted"));
    assert!(matches!(
        files
            .run(
                1,
                &workspace,
                unavailable,
                WireFileOperation::WatchClose { watch }
            )
            .unwrap(),
        WireFileValue::Closed
    ));
    let mut state = files.state.lock().unwrap();
    state.origins.get_mut(&1).unwrap().images.insert(
        999,
        Image {
            workspace: workspace.clone(),
            bytes: Arc::from(&b"bytes"[..]),
            used: Instant::now() - RESOURCE_IDLE - Duration::from_secs(1),
        },
    );
    expire(&mut state);
    assert!(state.origins[&1].images.is_empty());
    drop(state);
    files.shutdown();
    assert!(files.state.lock().unwrap().origins.is_empty());
}

#[test]
fn rename_and_delete_require_relative_workspace_paths() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("note.txt"), "hi").unwrap();
    let files = FileService::default();
    let workspace = key();
    files.register_origin(1);
    files.acquire_scope(1, &workspace);
    let make_service = || {
        WorkspaceService::for_workspace(root.path(), workspace.workspace.clone())
            .map_err(|e| read_failure(e.to_string()))
    };
    let WireFileValue::Renamed { path } = files
        .run(
            1,
            &workspace,
            make_service,
            WireFileOperation::Rename {
                path: WirePath::new("note.txt").unwrap(),
                new_name: "renamed.txt".into(),
            },
        )
        .unwrap()
    else {
        panic!("expected Renamed")
    };
    assert_eq!(path.to_path_buf(), std::path::Path::new("renamed.txt"));
    assert!(root.path().join("renamed.txt").exists());
    assert!(matches!(
        files
            .run(
                1,
                &workspace,
                make_service,
                WireFileOperation::Delete {
                    path: WirePath::new("renamed.txt").unwrap(),
                },
            )
            .unwrap(),
        WireFileValue::Deleted
    ));
    assert!(!root.path().join("renamed.txt").exists());
    assert_eq!(
        files
            .run(
                1,
                &workspace,
                make_service,
                WireFileOperation::Delete {
                    path: WirePath::from_path(&root.path().join("outside")).unwrap(),
                },
            )
            .unwrap_err(),
        WireFileFailure::Denied
    );
}
