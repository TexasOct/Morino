//! Startup coordination lock for desktop client launches.
use std::io;

use octarium_paths::{
    UserPaths,
    private::{DeploymentLock, ensure_private_directory},
};

const STARTUP_LOCK: &str = "desktop.lock";

/// Hold this through preference shutdown as well as the UI event loop so two
/// launches do not race update swaps or shared client storage.
pub(crate) fn enter() -> io::Result<DeploymentLock> {
    let user = UserPaths::discover();
    let directory = user.root().join("update-coordination");
    ensure_private_directory(&directory)?;
    DeploymentLock::acquire_shared(&directory.join(STARTUP_LOCK))
}
