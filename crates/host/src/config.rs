//! Process configuration captured before constructing the window's services.

use std::path::PathBuf;

use morino_paths::UserPaths;

/// Capture the shared per-user paths once before constructing backend owners.
pub struct StartupConfig {
    pub session_root_override: Option<PathBuf>,
    pub data_dir: PathBuf,
    /// Disposable runtime-history cache; `None` keeps the legacy placement
    /// under the daemon data root for isolated fixtures.
    pub runtime_history_dir: Option<PathBuf>,
    /// Managed worktree root; `None` keeps `<data_dir>/worktrees` for fixtures.
    pub worktrees_dir: Option<PathBuf>,
}

impl StartupConfig {
    pub fn from_environment() -> Self {
        let paths = UserPaths::discover();
        Self {
            session_root_override: Some(paths.sessions().to_path_buf()),
            data_dir: paths.data().to_path_buf(),
            runtime_history_dir: Some(paths.runtime_history_store()),
            worktrees_dir: Some(paths.worktrees()),
        }
    }
}
