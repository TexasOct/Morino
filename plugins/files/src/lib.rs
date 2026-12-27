//! The Files feature: workspace tree, canonical file editor and their NSH
//! views. Git lives in `morino-ui-git`.
//!
//! [`navigator`] is the tree model and its projection; [`browser`] is the
//! directory actor over the injected [`WorkspaceService`] and its
//! [`DirectoryWatch`]. [`editor`] owns retained canonical buffers, each with one
//! `store::FileResource`, and runs source I/O through
//! [`editor::source::SourceFiles`] and draft recovery through the existing
//! `FilesClientPersistence`. [`view`] holds the NSH panes; the Git reader and
//! its panes live in the `morino-ui-git` crate. Remote/Wire
//! encoding stays in the client's IPC adapters; nothing here names a transport.
//! Localized tree copy is [`copy`].
pub mod browser;
pub mod copy;
pub mod create;
pub mod editor;
mod file_access;
pub mod hybrid;
pub mod i18n;
#[cfg(any(test, feature = "test-support"))]
pub use file_access::FileAccess;
pub mod mutate;
pub mod navigator;
pub mod plugin;
pub mod ports;
pub mod runtime;
pub(crate) mod style;
pub mod surface;
pub mod view;

pub use hybrid::rust_plugin;
pub use navigator::{
    model::{
        FileNode, FileNodeKind, FileNodeState, FilesTreeModel, FilesTreePath, TreeLoadRequest,
        TreeModelError,
    },
    projection::{TreeProjectionItem, TreeProjectionKey, TreeProjectionKind},
};
pub use ports::{
    DirectoryChanges, DirectoryEntry, DirectoryFailure, DirectoryReplica, DirectoryUpdate,
    DirectoryWatch, WorkspaceService,
};
