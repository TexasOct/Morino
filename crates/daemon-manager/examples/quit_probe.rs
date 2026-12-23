//! Temporary probe: exercises `shutdown_local` against the installed app's
//! live deployment, the way the tray's full quit does.
use std::{
    path::Path,
    time::{Duration, Instant},
};

use octarium_daemon_manager::{LocalLaunch, LocalProfile, shutdown_local};
use octarium_paths::UserPaths;

fn main() {
    let paths = UserPaths::discover();
    let launch = LocalLaunch::new(
        "/Applications/Morino.app/Contents/MacOS/morino-daemon",
        "/Applications/Morino.app/Contents/MacOS/morino-supervisor",
        paths.data(),
        paths.sessions(),
    );
    let socket = Path::new(paths.data()).join("run/daemon.sock");
    let profile = LocalProfile::managed(socket, launch);
    let started = Instant::now();
    let result = shutdown_local(&profile, Duration::from_secs(5));
    println!("{result:?} after {:?}", started.elapsed());
}
