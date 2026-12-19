//! Agent process ownership with an observed wait/reap barrier.
//!
//! The SDK no longer hands out the child it spawns, so we launch the configured
//! agent ourselves (or delegate to a [`ProcessHost`]) and keep the same
//! guarantees: the child leads its own process group, and every non-handoff exit
//! path kills that group before reaping.
use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
};

use agent_client_protocol::AcpAgentConfig;
use async_process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use futures_lite::io::{AsyncRead, AsyncWrite};
use octarium_agent_protocol::process_host::{
    AdoptedPipes, AgentHandoffMeta, HostedProcess, PipesSpawnSpec, ProcessHost,
};

pub(crate) enum PipeStdin {
    Local(ChildStdin),
    #[cfg(unix)]
    Supervised(async_io::Async<std::fs::File>),
}

impl AsyncWrite for PipeStdin {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Local(inner) => Pin::new(inner).poll_write(cx, buf),
            #[cfg(unix)]
            Self::Supervised(inner) => Pin::new(inner).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Local(inner) => Pin::new(inner).poll_flush(cx),
            #[cfg(unix)]
            Self::Supervised(inner) => Pin::new(inner).poll_flush(cx),
        }
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Local(inner) => Pin::new(inner).poll_close(cx),
            #[cfg(unix)]
            Self::Supervised(inner) => Pin::new(inner).poll_close(cx),
        }
    }
}

pub(crate) enum PipeStdout {
    Local(ChildStdout),
    #[cfg(unix)]
    Supervised(async_io::Async<std::fs::File>),
}

impl AsyncRead for PipeStdout {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Local(inner) => Pin::new(inner).poll_read(cx, buf),
            #[cfg(unix)]
            Self::Supervised(inner) => Pin::new(inner).poll_read(cx, buf),
        }
    }
}

pub(crate) enum PipeStderr {
    Local(ChildStderr),
    #[cfg(unix)]
    Supervised(async_io::Async<std::fs::File>),
}

impl AsyncRead for PipeStderr {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Local(inner) => Pin::new(inner).poll_read(cx, buf),
            #[cfg(unix)]
            Self::Supervised(inner) => Pin::new(inner).poll_read(cx, buf),
        }
    }
}

enum ProcessBacking {
    Local(Child),
    #[cfg(unix)]
    Supervised(std::sync::Arc<dyn HostedProcess>),
}

pub(crate) struct Process {
    backing: ProcessBacking,
    reaped: bool,
}

#[cfg(unix)]
fn into_async_file(fd: std::os::fd::OwnedFd) -> io::Result<async_io::Async<std::fs::File>> {
    // `async_io::Async::new` configures nonblocking mode on Unix pipe descriptors.
    async_io::Async::new(std::fs::File::from(fd))
}

impl Process {
    /// Spawn `config` as its own process group leader.
    pub(crate) fn spawn(
        config: &AcpAgentConfig,
    ) -> io::Result<(Self, PipeStdin, PipeStdout, PipeStderr)> {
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
                backing: ProcessBacking::Local(child),
                reaped: false,
            },
            PipeStdin::Local(stdin),
            PipeStdout::Local(stdout),
            PipeStderr::Local(stderr),
        ))
    }

    #[cfg(unix)]
    pub(crate) fn spawn_supervised(
        host: &dyn ProcessHost,
        spec: PipesSpawnSpec,
    ) -> io::Result<(Self, PipeStdin, PipeStdout, PipeStderr)> {
        let stdio = host.spawn_pipes(spec).map_err(io::Error::other)?;
        Ok((
            Self {
                backing: ProcessBacking::Supervised(std::sync::Arc::from(stdio.process)),
                reaped: false,
            },
            PipeStdin::Supervised(into_async_file(stdio.stdin)?),
            PipeStdout::Supervised(into_async_file(stdio.stdout)?),
            PipeStderr::Supervised(into_async_file(stdio.stderr)?),
        ))
    }

    #[cfg(unix)]
    pub(crate) fn from_adopted(
        adopted: AdoptedPipes,
    ) -> io::Result<(Self, PipeStdin, PipeStdout, PipeStderr, AgentHandoffMeta)> {
        let stdio = adopted.stdio;
        Ok((
            Self {
                backing: ProcessBacking::Supervised(std::sync::Arc::from(stdio.process)),
                reaped: false,
            },
            PipeStdin::Supervised(into_async_file(stdio.stdin)?),
            PipeStdout::Supervised(into_async_file(stdio.stdout)?),
            PipeStderr::Supervised(into_async_file(stdio.stderr)?),
            adopted.meta,
        ))
    }

    pub(crate) fn is_handoff(&self) -> bool {
        #[cfg(unix)]
        if let ProcessBacking::Supervised(hosted) = &self.backing {
            return hosted.is_handoff();
        }
        false
    }

    pub(crate) fn update_meta(&self, meta: AgentHandoffMeta) {
        #[cfg(unix)]
        if let ProcessBacking::Supervised(hosted) = &self.backing {
            hosted.update_meta(meta);
        }
        #[cfg(not(unix))]
        let _ = meta;
    }

    pub fn terminate(&mut self) {
        if self.reaped {
            return;
        }
        match &mut self.backing {
            ProcessBacking::Local(child) => {
                #[cfg(unix)]
                if let Some(pid) = rustix::process::Pid::from_raw(child.id().cast_signed()) {
                    let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
                }
                let _ = child.kill();
            }
            #[cfg(unix)]
            ProcessBacking::Supervised(hosted) => {
                if !hosted.is_handoff() {
                    let _ = hosted.close(500);
                }
            }
        }
    }

    pub async fn reap(&mut self) -> io::Result<std::process::ExitStatus> {
        if let ProcessBacking::Local(_) = &self.backing {
            self.terminate();
        }
        match &mut self.backing {
            ProcessBacking::Local(child) => {
                let status = child.status().await?;
                self.reaped = true;
                Ok(status)
            }
            #[cfg(unix)]
            ProcessBacking::Supervised(hosted) => {
                if hosted.is_handoff() {
                    self.reaped = true;
                    use std::os::unix::process::ExitStatusExt;
                    return Ok(std::process::ExitStatus::from_raw(0));
                }
                let hosted = std::sync::Arc::clone(hosted);
                let code = tokio::task::spawn_blocking(move || hosted.close(500))
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or(0);
                self.reaped = true;
                use std::os::unix::process::ExitStatusExt;
                Ok(std::process::ExitStatus::from_raw(code << 8))
            }
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if !self.is_handoff() {
            self.terminate();
        }
    }
}
