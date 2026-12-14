//! Executable identity fixture without installed agents or copied platform binaries.
use std::{path::Path, time::Duration};

pub(super) fn install(root: &Path) {
    for product in ["claude", "codex"] {
        std::fs::copy(std::env::current_exe().unwrap(), root.join(product)).unwrap();
    }
}

pub(super) fn command(root: &Path, product: &str, seconds: u32) -> String {
    format!(
        "OCTARIUM_TEST_AGENT_SECONDS={seconds} '{}' --exact backend::pty::fixture::agent_process --nocapture\n",
        root.join(product).display()
    )
}

#[test]
fn agent_process() {
    // Runs instantly in the ordinary suite; only the exact child invocation waits.
    if let Ok(seconds) = std::env::var("OCTARIUM_TEST_AGENT_SECONDS") {
        std::thread::sleep(Duration::from_secs(seconds.parse().unwrap()));
    }
}
