//! The Terminal feature's PTY seam over an acquired daemon lane: Wire size,
//! status and agent-snapshot conversion. Stream and agent validation stay in
//! `RemotePty::read`; every call blocks and runs on the terminal observer or
//! launch executor.
use std::sync::Arc;

use morino_api::{BackendError, ErrorCode};
use morino_domain::workspace::{TerminalAgentKind, TerminalAgentRestore, WorkspaceTerminalId};
use morino_sync::PoisonExt;
use morino_ui_core::ipc::{async_runtime, request::Requests};
use morino_wire::pty::WirePtyTarget;

use super::{PtyOpener, RemotePty, WirePtyOutput, WirePtySize, WirePtyStatus, exchange::Control};
use crate::{
    pty::{ControlResult, ProgramState, ProgramStatus, Pty, PtyOpen, PtyRead, PtyStatus},
    runtime::{TerminalSize, TerminalStartError},
};

/// Immutable launch intent: repeated admission for this logical terminal must
/// never silently change a shell into an agent or restore another native run.
struct Managed {
    opener: PtyOpener,
    kind: TerminalAgentKind,
    restore: Option<TerminalAgentRestore>,
}

/// Read-only attachment capability used for restored or reconnected tabs.
/// Missing processes yield `no_process` instead of spawning a replacement PTY.
struct AttachExisting {
    opener: PtyOpener,
    agent: Option<TerminalAgentKind>,
}

impl PtyOpener {
    pub fn managed(
        self,
        kind: TerminalAgentKind,
        restore: Option<TerminalAgentRestore>,
    ) -> Arc<dyn PtyOpen> {
        Arc::new(Managed {
            opener: self,
            kind,
            restore,
        })
    }

    pub fn attach_existing(self, agent: Option<TerminalAgentKind>) -> Arc<dyn PtyOpen> {
        Arc::new(AttachExisting {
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
                if error.code == ErrorCode::NotFound {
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
    fn stage_image(&self, mime_type: &str, bytes: &[u8]) -> Result<String, BackendError> {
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
                    && error.code == ErrorCode::NotFound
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
    fn stage_image(&self, mime_type: &str, bytes: &[u8]) -> Result<String, BackendError> {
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

    fn stage_image(&self, mime_type: &str, bytes: &[u8]) -> Result<String, BackendError> {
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

    fn initial_focus_owned(&self) -> bool {
        RemotePty::initial_focus_owned(self)
    }

    fn initial_size(&self) -> Option<TerminalSize> {
        RemotePty::initial_size(self).and_then(terminal_size)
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
    fn set_wake(&self, wake: Arc<dyn Fn() + Send + Sync>) {
        *self.wake.lock_or_recover() = Some(wake.clone());
        if let Some(output) = self.output.lock_or_recover().as_ref() {
            output.set_wake(wake);
        }
    }
    fn reattach_output(&self, cursor: u64) -> Result<bool, String> {
        RemotePty::reattach_output(self, cursor)
    }
    fn parsed(&self, next: u64) -> Result<(), String> {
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

    fn focus(&self, size: Option<TerminalSize>) -> Result<(), String> {
        RemotePty::focus(self, size.map(wire_size)).map_err(|error| error.to_string())
    }

    fn close(&self) -> Result<(), String> {
        RemotePty::close(self).map_err(|error| error.to_string())
    }
    fn write_async<'a>(&'a mut self, bytes: &'a [u8]) -> ControlResult<'a> {
        Box::pin(async move {
            self.scope.check()?;
            let writer = self.input.lock_or_recover().clone();
            writer.write_async(bytes).await.map_err(|e| e.to_string())
        })
    }
    fn resize_async(&mut self, size: TerminalSize) -> ControlResult<'_> {
        Box::pin(async move {
            self.scope.check()?;
            pty_command(
                self.lane.requests.clone(),
                self.target.clone(),
                Control::Resize(wire_size(size)),
            )
            .await
            .map_err(|error| error.to_string())
        })
    }
    fn focus_async(&mut self, size: Option<TerminalSize>) -> ControlResult<'_> {
        Box::pin(async move {
            self.scope.check()?;
            let wire = size.map(wire_size);
            match pty_command(
                self.lane.requests.clone(),
                self.target.clone(),
                Control::Focus(wire),
            )
            .await
            {
                Err(error) if error.code == ErrorCode::Unsupported => match wire {
                    Some(wire) => pty_command(
                        self.lane.requests.clone(),
                        self.target.clone(),
                        Control::Resize(wire),
                    )
                    .await
                    .map_err(|error| error.to_string()),
                    None => Ok(()),
                },
                result => result.map_err(|error| error.to_string()),
            }
        })
    }
    fn close_async(&mut self) -> ControlResult<'_> {
        Box::pin(async move {
            self.scope.check()?;
            pty_command(
                self.lane.requests.clone(),
                self.target.clone(),
                Control::Close,
            )
            .await
            .map_err(|error| error.to_string())
        })
    }
}

// Only the bounded send runs in the blocking pool, never the wait for a reply.
async fn pty_command(
    requests: Arc<Requests>,
    target: WirePtyTarget,
    control: Control,
) -> Result<(), BackendError> {
    let sender = requests.clone();
    let receipt = async_runtime::spawn_blocking(move || control.start(&sender, target))
        .await
        .map_err(|error| BackendError::new(ErrorCode::UnknownOutcome, error.to_string()))?
        .map_err(super::request_failed)?;
    std::future::poll_fn(move |cx| receipt.poll_result(&requests, cx))
        .await
        .map_err(super::request_failed)
}
fn convert(output: WirePtyOutput) -> Result<PtyRead, String> {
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
            WirePtyStatus::Starting => PtyStatus::Starting,
            WirePtyStatus::Running => PtyStatus::Running,
            WirePtyStatus::Exited { code } => PtyStatus::Exited { code },
            WirePtyStatus::Failed { detail } => PtyStatus::Failed { detail },
        },
        program_status: output.program_status.map(|report| {
            use morino_wire::pty::{WireProgramBlock, WireProgramState};
            let state = match report.state {
                WireProgramState::Idle => ProgramState::Idle,
                WireProgramState::Working => ProgramState::Working,
                WireProgramState::Blocked => match report.kind {
                    Some(WireProgramBlock::Permission) => ProgramState::WaitingForPermission,
                    Some(WireProgramBlock::Auth) => ProgramState::WaitingForAuth,
                    Some(WireProgramBlock::Question) | None => ProgramState::WaitingForInput,
                },
                WireProgramState::Done => ProgramState::Done,
                WireProgramState::Error => ProgramState::Error,
            };
            ProgramStatus {
                state,
                app: report.app,
                progress: report.progress,
            }
        }),
        agent,
        focus_owned: output.focus_owned,
        size: output.size.and_then(terminal_size),
    })
}

fn terminal_size(size: WirePtySize) -> Option<TerminalSize> {
    if size.rows < 2 || size.columns < 2 {
        return None;
    }
    let cell_width = if size.pixel_width == 0 {
        8
    } else {
        (size.pixel_width / size.columns).clamp(1, 512)
    };
    let cell_height = if size.pixel_height == 0 {
        18
    } else {
        (size.pixel_height / size.rows).clamp(1, 512)
    };
    Some(TerminalSize {
        rows: size.rows,
        columns: size.columns,
        cell_width,
        cell_height,
    })
}

fn wire_size(size: TerminalSize) -> WirePtySize {
    WirePtySize {
        rows: size.rows,
        columns: size.columns,
        pixel_width: size.columns.saturating_mul(size.cell_width),
        pixel_height: size.rows.saturating_mul(size.cell_height),
    }
}
