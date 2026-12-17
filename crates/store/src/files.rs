//! Contained workspace filesystem and retained file policy, without GPUI.

pub(crate) mod api;
pub(crate) mod editor;
pub mod instrumentation;
pub(crate) mod resource;
pub(crate) mod service;
pub(crate) mod tree;
mod watch;
pub use api::{FileServiceAdapter, map_file_error, map_workspace_error};
pub use editor::io::{FileIoExecutor, FileIoOutcome, FileIoRequest, FileOpenRequest};
pub use resource::FileResource;
#[cfg(unix)]
pub use service::FileCreateGrant;
pub use service::{
    FileImageSnapshotExt, PreviewState, WorkspaceError, WorkspaceNode, WorkspaceService,
};
pub use tree::{
    FileNode, FileNodeKind, FileNodeState, FilesTreeModel, FilesTreePath, TreeLoadRequest,
    TreeModelError,
};
pub use watch::{StructureChanges, StructureWatch, StructureWatchPool};
