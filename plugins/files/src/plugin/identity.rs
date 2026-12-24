//! File tab identity in the surface's open vocabulary.
//!
//! A file is addressed by workspace and path; the incarnation distinguishes
//! two live documents of the same file. Nothing here names the client.

use octarium_api::WorkspaceKey;
use octarium_domain::workspace::WorkspaceFileId;
use octarium_ui_surface::plugin::ResourceKey;

use crate::surface::FILE_KIND;

/// One file tab's feature-owned payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileTabData {
    pub workspace: WorkspaceKey,
    pub file: WorkspaceFileId,
}

impl FileTabData {
    pub fn new(workspace: WorkspaceKey, file: WorkspaceFileId) -> Self {
        Self { workspace, file }
    }
}

/// One file resource: the placement identity plus the live document
/// incarnation a close is captured against.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileResource {
    pub workspace: WorkspaceKey,
    pub file: WorkspaceFileId,
    pub incarnation: u64,
}

impl FileResource {
    pub fn new(workspace: WorkspaceKey, file: WorkspaceFileId, incarnation: u64) -> Self {
        Self {
            workspace,
            file,
            incarnation,
        }
    }

    /// The surface resource for this document.
    pub fn id(&self) -> ResourceKey {
        ResourceKey::new(
            FILE_KIND,
            serde_json::json!({
                "identity": {
                    "workspace": self.workspace,
                    "file": self.file,
                },
                "incarnation": self.incarnation,
            })
            .to_string(),
        )
    }
}

/// The placement identity of one file tab.
pub fn tab_key(workspace: &WorkspaceKey, file: &WorkspaceFileId) -> ResourceKey {
    ResourceKey::new(
        FILE_KIND,
        serde_json::json!({ "workspace": workspace, "file": file }).to_string(),
    )
}

/// The workspace scope string used by instance keys.
pub fn workspace_scope(workspace: &WorkspaceKey) -> Option<String> {
    serde_json::to_string(workspace).ok()
}
