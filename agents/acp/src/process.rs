//! Agent process ownership with an observed wait/reap barrier.
//!
//! The SDK no longer hands out the child it spawns, so we launch the configured
//! agent ourselves and keep the same guarantees: the child leads its own
//! process group, and every exit path kills that group before reaping.
use std::io;

use agent_client_protocol::AcpAgentConfig;
use async_process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};

pub(crate) struct Process {
    child: Child,
    reaped: bool,
}

impl Process {
    /// Spawn `config` as its own process group leader.
    ///
    /// Agents are commonly distributed behind wrapper launchers (`npx`, `uvx`):
    /// killing only the immediate child orphans the real agent, which
    /// re-parents and does not reliably exit on stdin EOF.
    pub(crate) fn spawn(
        config: &AcpAgentConfig,
    ) -> io::Result<(Self, ChildStdin, ChildStdout, ChildStderr)> {
        let mut command = std::process::Command::new(config.command());
        command.args(config.arguments()).envs(config.environment());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            command.process_group(0);
        }
        let mut child = Command::from(command)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("agent stdin was not piped"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("agent stdout was not piped"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("agent stderr was not piped"))?;
        Ok((
            Self {
                child,
                reaped: false,
            },
            stdin,
            stdout,
            stderr,
        ))
    }
    pub fn terminate(&mut self) {
        if self.reaped {
            return;
        }
        #[cfg(unix)]
        if let Some(pid) = rustix::process::Pid::from_raw(self.child.id().cast_signed()) {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        }
        let _ = self.child.kill();
    }

    pub async fn reap(&mut self) -> std::io::Result<std::process::ExitStatus> {
        self.terminate();
        let status = self.child.status().await?;
        self.reaped = true;
        Ok(status)
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.terminate();
    }
}
