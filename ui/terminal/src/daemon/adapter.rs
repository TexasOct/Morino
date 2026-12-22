//! The Terminal feature's PTY seam over an acquired daemon lane: Wire size,
//! status and agent-snapshot conversion. Stream and agent validation stay in
//! `RemotePty::read`; every call blocks and runs on the terminal observer or
//! launch executor.
use crate::{
    pty::{ProgramState, ProgramStatus, Pty, PtyOpen, PtyRead, PtyStatus as Status},
    runtime::{TerminalSize, TerminalStartError},
};
use octarium_domain::workspace::WorkspaceTerminalId;
use octarium_ui_core::ipc::{async_runtime, request::Requests};
use octarium_wire::pty::WirePtyTarget;

use super::{PtyOpener, PtySize, PtyStatus, RemotePty, exchange::Control};

/// Immutable launch intent: repeated admission for this logical terminal must
/// never silently change a shell into an agent or restore another native run.
struct Managed {
    opener: PtyOpener,
    kind: octarium_domain::workspace::TerminalAgentKind,
    restore: Option<octarium_domain::workspace::TerminalAgentRestore>,
}

/// Read-only attachment capability used for restored or reconnected tabs.
/// Missing processes yield `no_process` instead of spawning a replacement PTY.
struct AttachExisting {
    opener: PtyOpener,
    agent: Option<octarium_domain::workspace::TerminalAgentKind>,
}

impl PtyOpener {
    pub fn managed(
        self,
        kind: octarium_domain::workspace::TerminalAgentKind,
        restore: Option<octarium_domain::workspace::TerminalAgentRestore>,
    ) -> std::sync::Arc<dyn PtyOpen> {
        std::sync::Arc::new(Managed {
            opener: self,
            kind,
            restore,
        })
    }

    pub fn attach_existing(
        self,
        agent: Option<octarium_domain::workspace::TerminalAgentKind>,
    ) -> std::sync::Arc<dyn PtyOpen> {
        std::sync::Arc::new(AttachExisting {
            opener: self,
            agent,
        })
    }
}

impl PtyOpen for AttachExisting {
    fn open_terminal(
        &self,
        _size: TerminalSize,
        terminal: &WorkspaceTerminalId,
    ) -> Result<Box<dyn Pty>, String> {
        self.opener
            .lookup_existing(terminal, self.agent)
            .map(|remote| Box::new(remote) as Box<dyn Pty>)
            .map_err(|error| error.to_string())
    }
    fn open_classified(
        &self,
        _size: TerminalSize,
        terminal: &WorkspaceTerminalId,
    ) -> Result<Box<dyn Pty>, TerminalStartError> {
        self.opener
            .lookup_existing(terminal, self.agent)
            .map(|remote| Box::new(remote) as Box<dyn Pty>)
            .map_err(|error| {
                if error.code == octarium_api::ErrorCode::NotFound {
                    TerminalStartError::no_process(
                        "The terminal process was closed and is no longer active on the daemon."
                            .into(),
                    )
                } else {
                    TerminalStartError::new("openpty", "unavailable", error.to_string())
                }
            })
    }
    fn attach(&self, terminal: u64) -> Result<Box<dyn Pty>, String> {
        PtyOpen::attach(&self.opener, terminal)
    }
    fn stage_image(
        &self,
        mime_type: &str,
        bytes: &[u8],
    ) -> Result<String, octarium_api::BackendError> {
        PtyOpener::stage_image(&self.opener, mime_type, bytes)
    }
}

impl PtyOpen for Managed {
    fn open_terminal(
        &self,
        size: TerminalSize,
        terminal: &WorkspaceTerminalId,
    ) -> Result<Box<dyn Pty>, String> {
        self.opener
            .open_agent(wire_size(size), terminal, self.kind, self.restore.as_ref())
            .map(|remote| Box::new(remote) as Box<dyn Pty>)
            .map_err(|error| error.to_string())
    }
    fn open_classified(
        &self,
        size: TerminalSize,
        terminal: &WorkspaceTerminalId,
    ) -> Result<Box<dyn Pty>, TerminalStartError> {
        let unavailable = |detail| TerminalStartError::new("openpty", "unavailable", detail);
        self.opener
            .open_agent(wire_size(size), terminal, self.kind, self.restore.as_ref())
            .map(|remote| Box::new(remote) as Box<dyn Pty>)
            .map_err(|error| {
                if self.restore.as_ref().is_some_and(|saved| saved.locator().is_none())
                    && error.code == octarium_api::ErrorCode::NotFound
                {
                    TerminalStartError::no_process("The previous terminal process is gone and no exact native session was saved for this tab.".into())
                } else {
                    unavailable(error.to_string())
                }
            })
    }
    fn attach(&self, terminal: u64) -> Result<Box<dyn Pty>, String> {
        PtyOpen::attach(&self.opener, terminal)
    }
    fn stage_image(
        &self,
        mime_type: &str,
        bytes: &[u8],
    ) -> Result<String, octarium_api::BackendError> {
        PtyOpener::stage_image(&self.opener, mime_type, bytes)
    }
}

impl PtyOpen for PtyOpener {
    fn open_terminal(
        &self,
        size: TerminalSize,
        terminal: &WorkspaceTerminalId,
    ) -> Result<Box<dyn Pty>, String> {
        PtyOpener::open_terminal(self, wire_size(size), terminal)
            .map(|remote| Box::new(remote) as Box<dyn Pty>)
            .map_err(|error| error.to_string())
    }

    fn attach(&self, terminal: u64) -> Result<Box<dyn Pty>, String> {
        PtyOpener::attach(self, terminal)
            .map(|remote| Box::new(remote) as Box<dyn Pty>)
            .map_err(|error| error.to_string())
    }

    fn stage_image(
        &self,
        mime_type: &str,
        bytes: &[u8],
    ) -> Result<String, octarium_api::BackendError> {
        PtyOpener::stage_image(self, mime_type, bytes)
    }
}

impl Pty for RemotePty {
    fn id(&self) -> u64 {
        RemotePty::id(self)
    }

    fn mapped_cursor(&self) -> u64 {
        RemotePty::mapped_cursor(self)
    }

    fn read(&self, cursor: u64) -> Result<PtyRead, String> {
        convert(RemotePty::read(self, cursor).map_err(|error| error.to_string())?)
    }
    fn try_pull(&self, _cursor: u64) -> Result<Option<PtyRead>, String> {
        RemotePty::try_pull(self)
            .map_err(|error| error.to_string())?
            .map(convert)
            .transpose()
    }
    fn event_driven(&self) -> bool {
        true
    }
    fn set_wake(&self, wake: std::sync::Arc<dyn Fn() + Send + Sync>) {
        use octarium_sync::PoisonExt;
        *self.wake.lock_or_recover() = Some(wake.clone());
        if let Some(output) = self.output.lock_or_recover().as_ref() {
            output.set_wake(wake);
        }
    }
    fn reattach_output(&self, cursor: u64) -> Result<bool, String> {
        RemotePty::reattach_output(self, cursor)
    }
    fn parsed(&self, next: u64) -> Result<(), String> {
        use octarium_sync::PoisonExt;
        self.output
            .lock_or_recover()
            .as_ref()
            .ok_or_else(|| "control-only PTY handle".to_owned())?
            .parsed(next)
    }
    fn split_control(&self) -> Option<Box<dyn Pty>> {
        Some(Box::new(self.control_handle()))
    }

    fn write(&self, bytes: &[u8]) -> Result<(), String> {
        RemotePty::write(self, bytes).map_err(|error| error.to_string())
    }

    fn resize(&self, size: TerminalSize) -> Result<(), String> {
        RemotePty::resize(self, wire_size(size)).map_err(|error| error.to_string())
    }

    fn close(&self) -> Result<(), String> {
        RemotePty::close(self).map_err(|error| error.to_string())
    }
    fn write_async<'a>(&'a mut self, bytes: &'a [u8]) -> crate::pty::ControlResult<'a> {
        Box::pin(async move {
            use octarium_sync::PoisonExt;
            self.scope.check()?;
            let writer = self.input.lock_or_recover().clone();
            writer.write_async(bytes).await.map_err(|e| e.to_string())
        })
    }
    fn resize_async(&mut self, size: TerminalSize) -> crate::pty::ControlResult<'_> {
        Box::pin(async move {
            self.scope.check()?;
            pty_command(
                self.lane.requests.clone(),
                self.target.clone(),
                Control::Resize(wire_size(size)),
            )
            .await
        })
    }
    fn close_async(&mut self) -> crate::pty::ControlResult<'_> {
        Box::pin(async move {
            self.scope.check()?;
            pty_command(
                self.lane.requests.clone(),
                self.target.clone(),
                Control::Close,
            )
            .await
        })
    }
}

// Only the bounded send runs in the blocking pool, never the wait for a reply.
async fn pty_command(
    requests: std::sync::Arc<Requests>,
    target: WirePtyTarget,
    control: Control,
) -> Result<(), String> {
    let sender = requests.clone();
    let receipt = async_runtime::spawn_blocking(move || control.start(&sender, target))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| super::request_failed(error).to_string())?;
    std::future::poll_fn(move |cx| receipt.poll_result(&requests, cx))
        .await
        .map_err(|error| super::request_failed(error).to_string())
}
fn convert(output: super::PtyOutput) -> Result<PtyRead, String> {
    let agent = output
        .agent
        .as_ref()
        .map(|agent| agent.to_api())
        .transpose()
        .map_err(|error| error.to_string())?;
    Ok(PtyRead {
        bytes: output.bytes,
        next: output.next,
        gap: output.gap,
        replay_prelude: output.replay_prelude,
        status: match output.status {
            PtyStatus::Starting => Status::Starting,
            PtyStatus::Running => Status::Running,
            PtyStatus::Exited { code } => Status::Exited { code },
            PtyStatus::Failed { detail } => Status::Failed { detail },
        },
        program_status: output.program_status.map(|report| {
            use octarium_wire::pty::{WireProgramBlock as Block, WireProgramState as State};
            let state = match report.state {
                State::Idle => ProgramState::Idle,
                State::Working => ProgramState::Working,
                State::Blocked => match report.kind {
                    Some(Block::Permission) => ProgramState::WaitingForPermission,
                    Some(Block::Auth) => ProgramState::WaitingForAuth,
                    Some(Block::Question) | None => ProgramState::WaitingForInput,
                },
                State::Done => ProgramState::Done,
                State::Error => ProgramState::Error,
            };
            ProgramStatus {
                state,
                app: report.app,
                progress: report.progress,
            }
        }),
        agent,
    })
}

fn wire_size(size: TerminalSize) -> PtySize {
    PtySize {
        rows: size.rows,
        columns: size.columns,
        pixel_width: size.columns.saturating_mul(size.cell_width),
        pixel_height: size.rows.saturating_mul(size.cell_height),
    }
}
