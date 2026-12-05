//! Directory outcomes supplied by the desktop adapter.
pub use octarium_client_ipc::files::tree::{
    DirectoryEntry as WorkspaceNode, DirectoryFailure as WorkspaceError, DirectoryUpdate,
};
use std::path::PathBuf;

pub trait DirectoryReplica: Send {
    /// Replace the complete interest set. A changed token requests a fresh snapshot.
    fn set_interest(&mut self, directories: Vec<(PathBuf, u64)>);
    /// Memory-only, with a terminal error on an invalidated replica.
    fn take_updates(&mut self) -> Result<Vec<DirectoryUpdate>, String>;
    fn set_wake(&mut self, wake: std::sync::Arc<dyn Fn() + Send + Sync>);
}

#[derive(Clone)]
pub struct WorkspaceService {
    workspace: octarium_domain::workspace::WorkspaceId,
    list: std::sync::Arc<DirectoryList>,
    watch: Option<std::sync::Arc<WatchFactory>>,
    root: Option<PathBuf>,
}
/// Native monitoring is composed by Desktop; `poll` must stay memory-only.
pub trait DirectoryWatch: Send {
    fn poll(&mut self) -> Option<DirectoryChanges>;
    /// Register a coalesced mailbox wake, never a filesystem operation.
    /// Publishing adapters must implement this (including already-ready mail);
    /// the default is suitable only for inert watches. Consumers do not poll.
    fn set_wake(&mut self, _wake: std::sync::Arc<dyn Fn() + Send + Sync>) {}
    /// Replace expanded-directory interest. Native registration runs off-thread.
    fn set_directories(&mut self, _directories: Vec<PathBuf>) {}
}
#[derive(Default)]
#[non_exhaustive]
pub struct DirectoryChanges {
    pub directories: Vec<PathBuf>,
    pub all: bool,
    pub failure: Option<String>,
}
impl DirectoryChanges {
    pub fn new(directories: Vec<PathBuf>, all: bool, failure: Option<String>) -> Self {
        Self {
            directories,
            all,
            failure,
        }
    }
}
type WatchFactory = dyn Fn() -> Result<Box<dyn DirectoryWatch>, String> + Send + Sync;
type DirectoryList =
    dyn Fn(&std::path::Path) -> Result<Vec<WorkspaceNode>, WorkspaceError> + Send + Sync;
impl WorkspaceService {
    pub fn new(
        workspace: octarium_domain::workspace::WorkspaceId,
        list: impl Fn(&std::path::Path) -> Result<Vec<WorkspaceNode>, WorkspaceError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            workspace,
            list: std::sync::Arc::new(list),
            watch: None,
            root: None,
        }
    }
    pub fn with_root(mut self, root: PathBuf) -> Self {
        self.root = Some(root);
        self
    }
    pub fn root(&self) -> Option<&std::path::Path> {
        self.root.as_deref()
    }
    /// Factory admission is nonblocking; native registration belongs on its worker.
    pub fn with_watch(
        mut self,
        watch: impl Fn() -> Result<Box<dyn DirectoryWatch>, String> + Send + Sync + 'static,
    ) -> Self {
        self.watch = Some(std::sync::Arc::new(watch));
        self
    }
    /// Obtain the workspace's directory watch, if this service was built with one.
    /// The caller owns the watch; this crate never polls or spawns on its own.
    pub fn watch(&self) -> Result<Option<Box<dyn DirectoryWatch>>, String> {
        self.watch.as_ref().map(|watch| watch()).transpose()
    }
    pub fn workspace_id(
        &self,
    ) -> Result<octarium_domain::workspace::WorkspaceId, octarium_domain::workspace::IdentityError>
    {
        Ok(self.workspace.clone())
    }
    pub fn list_dir(&self, path: &std::path::Path) -> Result<Vec<WorkspaceNode>, WorkspaceError> {
        (self.list)(path)
    }
}
