//! Contained workspace filesystem and retained file policy, without GPUI.

pub(crate) mod api;
pub(crate) mod editor;
pub mod instrumentation;
pub(crate) mod resource;
pub(crate) mod service;
pub(crate) mod tree;
mod watch;
pub use api::{FileServiceAdapter, map_file_error};
pub use editor::io::{FileIoExecutor, FileIoOutcome, FileIoRequest, FileOpenRequest};
pub use resource::FileResource;
#[allow(
    unused_imports,
    reason = "file resource facade shared by store domains and tests"
)]
pub(crate) use resource::{
    BatchApproval, CloseDecision, CloseRequest, ConflictDecision, FileLoadRequest,
    FileResourceActionError, FileResourceCommand, FileResourceOperation, FileResourceState,
    FileSaveRequest, FileSaveTarget, FileStatRequest, RecreateDecision, SavedBaseline,
};
#[cfg(unix)]
pub use service::FileCreateGrant;
#[allow(
    unused_imports,
    reason = "domain file types used by store domains and tests"
)]
pub(crate) use service::{
    DEFAULT_HISTORY_PREVIEW_BYTES, EditableText, FileConflict, FileFingerprint, FileImage,
    FileOperationError, LineEnding, MAX_IMAGE_BYTES, MAX_PREVIEW_BYTES, encode_line_endings,
    is_image_path, valid_entry_name,
};
pub use service::{
    FileImageSnapshotExt, PreviewState, WorkspaceError, WorkspaceNode, WorkspaceService,
};
pub use tree::{
    FileNode, FileNodeKind, FileNodeState, FilesTreeModel, FilesTreePath, TreeLoadRequest,
    TreeModelError,
};
pub use watch::{StructureChanges, StructureWatch, StructureWatchPool};
