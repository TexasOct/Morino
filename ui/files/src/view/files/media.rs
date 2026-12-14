//! Workspace file identities and media types for links rendered in the client.
use std::{path::PathBuf, rc::Rc, sync::Arc};

use octarium_api::WorkspaceKey;
use octarium_domain::workspace::WorkspaceFileId;
use octarium_ui_core::ipc::{async_runtime, request::Requests};
use octarium_ui_kit::file_links::parse_file_link;
use octarium_ui_text::{image::ImageRequest, markdown::ImageLoadSink};

use crate::editor::source::CapturedSource;

pub fn register_image_loader(
    connected: bool,
    observe: impl Fn() -> Option<(WorkspaceKey, Option<PathBuf>)> + 'static,
    requests: impl Fn(&WorkspaceKey) -> Option<Arc<Requests>> + 'static,
) -> ImageLoadSink {
    let requests = Rc::new(requests);
    Rc::new(move |src, alt| {
        let observation = observe();
        let requests = requests.clone();
        let src = src.to_owned();
        let alt = alt.to_owned();
        Box::pin(async move {
            if !connected {
                return Err("Daemon connection is unavailable".into());
            }
            let (workspace, root) = observation.ok_or("Workspace is unavailable")?;
            let target = parse_file_link(&src)
                .filter(|target| target.line.is_none() && target.column.is_none())
                .ok_or("Invalid image path")?;
            let file = resolve_image_file_id(&target.path, root.as_deref())?;
            let requests = requests(&workspace)
                .ok_or_else(|| octarium_domain::files::FileOperationError::Denied.to_string())?;
            let source = CapturedSource::new(requests, workspace);
            let loaded = async_runtime::spawn(async move { source.load_image_async(&file).await })
                .await
                .map_err(|error| {
                    octarium_domain::files::FileOperationError::ReadFailed(error.to_string())
                        .to_string()
                })?
                .map_err(|error| error.to_string())?;
            let path = loaded.file_id().as_path();
            let label = if alt.trim().is_empty() {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or_default()
                    .to_owned()
            } else {
                alt
            };
            Ok(ImageRequest::new(
                loaded.bytes(),
                mime_for_image_path(path),
                label,
            ))
        })
    })
}

/// Resolve a link's path to a workspace file. Relative paths resolve against
/// the workspace root and reject any escape above it.
pub fn resolve_image_file_id(
    path: &std::path::Path,
    workspace_root: Option<&std::path::Path>,
) -> Result<WorkspaceFileId, String> {
    if path.is_absolute() {
        return WorkspaceFileId::from_absolute_path(path).map_err(|error| error.to_string());
    }
    if let Ok(relative) = WorkspaceFileId::new(path) {
        return Ok(relative);
    }
    let root = workspace_root.ok_or_else(|| "Workspace root is unavailable".to_owned())?;
    let mut normalized = std::path::PathBuf::new();
    for component in root.join(path).components() {
        match component {
            std::path::Component::ParentDir => {
                if !normalized.pop() {
                    return Err("Invalid image path".to_owned());
                }
            }
            std::path::Component::CurDir => {}
            other => normalized.push(other.as_os_str()),
        }
    }
    WorkspaceFileId::from_absolute_path(normalized).map_err(|error| error.to_string())
}

/// The media type of an image path, or `application/octet-stream` when the
/// extension is not a supported image.
pub fn mime_for_image_path(path: &std::path::Path) -> &'static str {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("bmp") => "image/bmp",
        Some("tif" | "tiff") => "image/tiff",
        _ => "application/octet-stream",
    }
}
