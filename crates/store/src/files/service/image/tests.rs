use super::*;

#[test]
fn image_read_is_bounded_scoped_and_preserves_binary_bytes() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("photo.PNG"), [0, 255, 1, 0]).unwrap();
    let service = WorkspaceService::new(root.path()).unwrap();
    let workspace = service.workspace_id().unwrap();
    let file = WorkspaceFileId::new("photo.PNG").unwrap();
    assert!(is_image_path(file.as_path()));
    assert!(!is_image_path(Path::new("vector.svg")));
    let image = service.load_image(&workspace, &file).unwrap();
    assert_eq!(&*image.bytes(), &[0, 255, 1, 0]);
    assert!(matches!(
        service.load_image(&WorkspaceId::new(), &file),
        Err(FileOperationError::Denied)
    ));
    let huge = fs::File::create(root.path().join("huge.png")).unwrap();
    huge.set_len(MAX_IMAGE_BYTES + 1).unwrap();
    assert!(matches!(
        service.load_image(&workspace, &WorkspaceFileId::new("huge.png").unwrap()),
        Err(FileOperationError::Oversized { .. })
    ));
    assert_eq!(
        read_image_bytes(io::repeat(1)).unwrap().len() as u64,
        MAX_IMAGE_BYTES + 1
    );
}

#[cfg(unix)]
#[test]
fn image_read_resolves_absolute_path_through_symlinked_parent() {
    let root = tempfile::tempdir().unwrap();
    let real = tempfile::tempdir().unwrap();
    fs::write(real.path().join("shot.png"), [0u8, 255, 1, 0]).unwrap();
    let link_holder = tempfile::tempdir().unwrap();
    let link = link_holder.path().join("shots");
    std::os::unix::fs::symlink(real.path(), &link).unwrap();

    let service = WorkspaceService::new(root.path()).unwrap();
    let workspace = service.workspace_id().unwrap();
    // The requested spelling stays unresolved, exactly like a Markdown image
    // source under macOS `/tmp`, which is a symlink to `/private/tmp`.
    let file = WorkspaceFileId::from_absolute_path(link.join("shot.png")).unwrap();
    let image = service.load_image(&workspace, &file).unwrap();
    assert_eq!(&*image.bytes(), &[0u8, 255, 1, 0]);
    assert_eq!(image.file_id(), &file);

    let missing = WorkspaceFileId::from_absolute_path(link.join("absent.png")).unwrap();
    assert!(matches!(
        service.load_image(&workspace, &missing),
        Err(FileOperationError::Missing)
    ));
}

#[cfg(unix)]
#[test]
fn image_read_rejects_symlink_substitution_before_open() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(root.path().join("photo.png"), "inside").unwrap();
    fs::write(outside.path().join("secret.png"), "outside").unwrap();
    let service = WorkspaceService::new(root.path()).unwrap();
    let result = service.load_image_with(
        &service.workspace_id().unwrap(),
        &WorkspaceFileId::new("photo.png").unwrap(),
        || {
            fs::remove_file(root.path().join("photo.png")).unwrap();
            std::os::unix::fs::symlink(
                outside.path().join("secret.png"),
                root.path().join("photo.png"),
            )
            .unwrap();
        },
    );
    assert!(result.is_err());
}
#[test]
fn image_resource_is_readonly_and_rejects_stale_loads() {
    use crate::files::{FileResource, resource::FileResourceCommand};
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("photo.png"), "bytes").unwrap();
    let service = WorkspaceService::new(root.path()).unwrap();
    let workspace = service.workspace_id().unwrap();
    let file = WorkspaceFileId::new("photo.png").unwrap();
    let mut resource = FileResource::new(workspace.clone(), file.clone());
    let old = resource.begin_load().unwrap();
    let current = resource.begin_load().unwrap();
    let image = service.load_image(&workspace, &file).unwrap();
    assert_eq!(
        resource.finish_image_load(old.generation, Ok(image.clone())),
        FileResourceCommand::IgnoredStale
    );
    assert!(matches!(
        resource.finish_image_load(current.generation, Ok(image)),
        FileResourceCommand::ReplaceImage(_)
    ));
    resource.observe_dirty(true);
    assert!(!resource.is_dirty());
    assert!(resource.baseline().is_none());
    assert_eq!(
        resource
            .begin_save(|| panic!("must not materialize image text"))
            .unwrap(),
        FileResourceCommand::None
    );
    assert_eq!(resource.request_close(), FileResourceCommand::CloseReady);
}
