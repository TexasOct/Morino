//! The one PTY I/O seam between the terminal runtime and its transport.
//!
//! The daemon owns the process. A [`Pty`] is one attached lane to it; the
//! runtime isolates legacy blocking methods from the shared executor. Production
//! output is nonblocking and control operations await original receipts.
//! The client adapts its acquired workspace lane (Wire size, status and agent
//! encoding, stream validation) to these types; nothing here names a transport.
//! Dropping a lane detaches; only [`Pty::close`] ends the daemon process.
use std::{future::Future, pin::Pin, sync::Arc};

use morino_api::{BackendError, ErrorCode, terminal_agents::TerminalAgentSnapshot};
use morino_domain::workspace::WorkspaceTerminalId;

use crate::runtime::{TerminalSize, TerminalStartError};

/// The daemon's process status reported with a read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PtyStatus {
    Starting,
    Running,
    Exited { code: u32 },
    Failed { detail: String },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProgramStatus {
    pub state: ProgramState,
    pub app: Option<String>,
    pub progress: Option<u8>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProgramState {
    Idle,
    Working,
    WaitingForInput,
    WaitingForPermission,
    WaitingForAuth,
    Done,
    Error,
}

/// One validated read from `cursor`.
#[derive(Clone, Debug)]
pub struct PtyRead {
    /// Stream bytes after `cursor` (or after the retained start on a gap).
    pub bytes: Vec<u8>,
    /// The cursor the next read continues from.
    pub next: u64,
    /// The stream is discontinuous: reset the parser before consuming bytes.
    pub gap: bool,
    /// Mode state that primes a fresh parser; never counted as stream bytes.
    pub replay_prelude: Vec<u8>,
    pub status: PtyStatus,
    pub program_status: Option<ProgramStatus>,
    /// The foreground agent on this terminal, already fenced to the acquired
    /// workspace and service; `None` clears it.
    pub agent: Option<TerminalAgentSnapshot>,
    /// Whether this observing connection owns explicit terminal focus and resize custody.
    pub focus_owned: bool,
    /// Authoritative current daemon PTY size, if reported.
    pub size: Option<TerminalSize>,
}

pub type ControlResult<'a> = Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;

/// One attached daemon PTY lane.
pub trait Pty: Send + 'static {
    /// The daemon terminal id, scoped to its epoch and workspace.
    fn id(&self) -> u64;
    /// The start cursor the daemon assigned when this lane was mapped.
    fn mapped_cursor(&self) -> u64;
    /// Whether this lane initially owned explicit terminal focus when mapped.
    fn initial_focus_owned(&self) -> bool {
        true
    }
    /// Authoritative daemon PTY size reported at mapping time, if known.
    fn initial_size(&self) -> Option<TerminalSize> {
        None
    }
    fn read(&self, cursor: u64) -> Result<PtyRead, String>;
    /// Event-driven adapters return `None` without waiting for I/O. Legacy
    /// adapters retain their blocking read implementation.
    fn try_pull(&self, cursor: u64) -> Result<Option<PtyRead>, String> {
        self.read(cursor).map(Some)
    }
    fn set_wake(&self, _wake: Arc<dyn Fn() + Send + Sync>) {}
    fn event_driven(&self) -> bool {
        false
    }
    /// Reopen the binary output stream at `cursor` without replaying input.
    /// Returns `Ok(false)` when the lease/scope is gone or reattach is unsupported.
    fn reattach_output(&self, _cursor: u64) -> Result<bool, String> {
        Ok(false)
    }
    /// Publish progress only after VT consumption, excluding synchronized bytes.
    fn parsed(&self, _next: u64) -> Result<(), String> {
        Ok(())
    }
    /// A control-only handle, never another consumer of the output inbox.
    fn split_control(&self) -> Option<Box<dyn Pty>> {
        None
    }
    /// Queued once; never a guarantee the child consumed it. Never replayed.
    fn write(&self, bytes: &[u8]) -> Result<(), String>;
    fn resize(&self, size: TerminalSize) -> Result<(), String>;
    /// Explicitly claim focus/resize custody for this connection.
    fn focus(&self, size: Option<TerminalSize>) -> Result<(), String> {
        if let Some(size) = size {
            self.resize(size)
        } else {
            Ok(())
        }
    }
    /// Explicit process shutdown, attempted once by its caller.
    fn close(&self) -> Result<(), String>;

    // Legacy adapters may block for a single operation; production overrides
    // these methods so waiting for the remote receipt yields the executor.
    fn write_async<'a>(&'a mut self, bytes: &'a [u8]) -> ControlResult<'a> {
        Box::pin(async move { tokio::task::block_in_place(|| self.write(bytes)) })
    }
    fn resize_async(&mut self, size: TerminalSize) -> ControlResult<'_> {
        Box::pin(async move { tokio::task::block_in_place(|| self.resize(size)) })
    }
    fn focus_async(&mut self, size: Option<TerminalSize>) -> ControlResult<'_> {
        Box::pin(async move { tokio::task::block_in_place(|| self.focus(size)) })
    }
    fn close_async(&mut self) -> ControlResult<'_> {
        Box::pin(async move { tokio::task::block_in_place(|| self.close()) })
    }
}

/// The memory-only opening capability captured from an acquired workspace.
/// Opening blocks and runs on the launch executor; the daemon rechecks the
/// lane's lease at actual admission.
pub trait PtyOpen: Send + Sync + 'static {
    /// Ensure the named shell terminal exists; repeated admission attaches to
    /// the same daemon process.
    fn open_terminal(
        &self,
        size: TerminalSize,
        terminal: &WorkspaceTerminalId,
    ) -> Result<Box<dyn Pty>, String>;
    fn open_classified(
        &self,
        size: TerminalSize,
        terminal: &WorkspaceTerminalId,
    ) -> Result<Box<dyn Pty>, TerminalStartError> {
        self.open_terminal(size, terminal)
            .map_err(|error| TerminalStartError::new("openpty", "unavailable", error))
    }
    /// Refresh the mapping of an existing terminal id without spawning.
    fn attach(&self, terminal: u64) -> Result<Box<dyn Pty>, String>;
    /// Stage an encoded clipboard image on the daemon host and return its path.
    fn stage_image(&self, _mime_type: &str, _bytes: &[u8]) -> Result<String, BackendError> {
        Err(BackendError::new(
            ErrorCode::Unsupported,
            "daemon does not support image staging",
        ))
    }
}

/// A cloneable opening capability.
pub type PtyOpener = Arc<dyn PtyOpen>;
