//! Host contracts for the Files runtime plugin and compatible re-exports.
//!
//! The plugin installation entry point, handle, publication payload, and
//! `FeatureRuntime` implementation live in [`crate::plugin`].

use std::{
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
};

use octarium_api::{
    BackendId, DraftScope, ServiceId, SessionKey, WorkspaceKey, files::FilesClientPersistence,
};
use octarium_domain::settings::file_tree::FileTreePreferences;
use octarium_ui_ipc::request::Requests;

use crate::browser::FilesScope;
#[cfg(feature = "test-support")]
pub use crate::plugin::FileCreateTicket;
pub use crate::plugin::{FilesFeature, FilesHandle, FilesPublication, install};

/// Transport-neutral capabilities required from the host workspace owner.
pub trait FilesWorkspaceOwner: Send + Sync + 'static {
    fn key(&self) -> &WorkspaceKey;
    fn workspace_root(&self) -> &Path;
    fn daemon_service_id(&self) -> Result<ServiceId, String>;
    fn requests(&self) -> &Arc<Requests>;
    fn supports_directory_patches(&self) -> bool;
    fn register_file_creation(&self) -> crate::create::FileCreateTarget;
    fn cached_session_keys(&self) -> Vec<SessionKey>;
}

/// Host handle for reading and persisting file-tree preferences.
pub trait FileTreePreferencesStore: Send + Sync + 'static {
    fn file_tree(&self) -> Option<FileTreePreferences>;
    fn error(&self) -> Option<String>;
    fn save_file_tree(&self, preferences: FileTreePreferences) -> Result<(), String>;
    fn retry_open(&self) {}
}

/// Asynchronous seed fetch outcome returned by [`DraftPersistenceHost::fetch_seed`].
pub type SeedFuture<S> = Pin<Box<dyn Future<Output = Result<Option<S>, String>> + Send>>;

/// Host adapter for asynchronous remote preference seeding and draft store setup.
pub trait DraftPersistenceHost<O: FilesWorkspaceOwner>: Send + Sync + 'static {
    type Control: Clone + Send + Sync + 'static;
    type Seed: Send + 'static;

    fn fetch_seed(
        &self,
        control: Self::Control,
        client_directory: PathBuf,
        backend: BackendId,
    ) -> SeedFuture<Self::Seed>;

    fn open_drafts(
        &self,
        control: &Self::Control,
        client_directory: &Path,
        workspace: &Arc<O>,
        seed: Option<Self::Seed>,
        draft_scope: DraftScope,
    ) -> Result<Arc<dyn FilesClientPersistence>, String>;
}

/// Captured workspace and daemon identity for queued file/directory creation.
#[derive(Clone)]
pub struct FileCreateCapture {
    pub scope: FilesScope,
    /// Acquired workspace service, not the daemon control epoch.
    pub service: ServiceId,
}
