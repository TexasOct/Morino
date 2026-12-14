//! Shared launcher for the stream-json fixture CLI.
use std::{
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use octarium_agent_protocol::{AgentEvent, AgentLaunchRequest, AgentRuntimeHost};
use octarium_claude::{ClaudeConfig, ClaudeHost};
use octarium_domain::SessionId;

pub const SESSION: &str = "3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5b";

pub struct Fixture {
    _directory: tempfile::TempDir,
    pub home: tempfile::TempDir,
    _workspace: tempfile::TempDir,
    pub workspace: PathBuf,
    pub config: ClaudeConfig,
}

impl Fixture {
    pub fn new(mode: &str) -> Self {
        let directory = tempfile::tempdir().expect("launcher");
        let home = tempfile::tempdir().expect("home");
        let workspace = tempfile::tempdir().expect("workspace");
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/claude.mjs");
        let launcher = directory.path().join("claude");
        std::fs::write(
            &launcher,
            format!(
                "#!/bin/sh\nexec node '{}' {mode} \"$@\"\n",
                script.display()
            ),
        )
        .expect("launcher contents");
        std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755))
            .expect("launcher mode");
        let config = ClaudeConfig::new(&launcher)
            .with_native_home(home.path())
            .with_startup_timeout(Duration::from_secs(20));
        Self {
            _directory: directory,
            home,
            workspace: workspace.path().to_path_buf(),
            _workspace: workspace,
            config,
        }
    }

    pub fn request(&self) -> AgentLaunchRequest {
        AgentLaunchRequest::new(SessionId::new(SESSION), &self.workspace)
    }
}

pub fn drain_until(
    host: &mut ClaudeHost,
    until: impl Fn(&AgentEvent) -> bool,
    label: &str,
) -> Vec<AgentEvent> {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut seen = Vec::new();
    while Instant::now() < deadline {
        for envelope in host.poll() {
            let done = until(&envelope.kind);
            seen.push(envelope.kind);
            if done {
                return seen;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("timed out waiting for {label}: {seen:#?}");
}
