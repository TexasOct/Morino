//! Process configuration captured before constructing the window's services.

use std::path::PathBuf;

use octarium_paths::UserPaths;

/// Capture the shared per-user paths once before constructing backend owners.
pub struct StartupConfig {
    pub session_root_override: Option<PathBuf>,
    pub data_dir: PathBuf,
}

impl StartupConfig {
    pub fn from_environment() -> Self {
        let paths = UserPaths::discover();
        Self {
            session_root_override: Some(paths.sessions().to_path_buf()),
            data_dir: paths.data().to_path_buf(),
        }
    }
}
