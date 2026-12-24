//! Terminal runtime types. Cleanup must observe actual runtime completion.
use std::{path::Path, sync::Arc, time::Instant};

use alacritty_terminal::{Term, event::EventListener, vte::ansi::Rgb};
use octarium_api::terminal_agents::TerminalAgentSnapshot;
use octarium_domain::workspace::{TerminalAgentKind, TerminalAgentRestore};
use octarium_logging::{LogContext, Logger};
mod absent;
pub use absent::{NoTerminalEvents, NoTerminalRuntime};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalSize {
    pub rows: u16,
    pub columns: u16,
    pub cell_width: u16,
    pub cell_height: u16,
}

impl Default for TerminalSize {
    fn default() -> Self {
        Self {
            rows: 24,
            columns: 80,
            cell_width: 8,
            cell_height: 18,
        }
    }
}

impl alacritty_terminal::grid::Dimensions for TerminalSize {
    fn total_lines(&self) -> usize {
        self.rows as usize
    }
    fn screen_lines(&self) -> usize {
        self.rows as usize
    }
    fn columns(&self) -> usize {
        self.columns as usize
    }
}

#[derive(Debug)]
pub struct TerminalStartError {
    stage: &'static str,
    reason: &'static str,
    detail: String,
    no_process: bool,
}
impl TerminalStartError {
    pub fn new(stage: &'static str, reason: &'static str, detail: String) -> Self {
        Self {
            stage,
            reason,
            detail,
            no_process: false,
        }
    }
    /// Only for an authoritative absence receipt, not a transport error.
    pub fn no_process(detail: String) -> Self {
        Self {
            no_process: true,
            ..Self::new("admission", "missing", detail)
        }
    }
    pub(crate) fn proves_no_process(&self) -> bool {
        self.no_process
    }
    pub fn stage(&self) -> &'static str {
        self.stage
    }
    pub fn reason(&self) -> &'static str {
        self.reason
    }
    pub fn into_detail(self) -> String {
        self.detail
    }
}
pub trait TerminalFactory: Send + 'static {
    type Runtime: TerminalRuntime;
    fn with_agent(self, _kind: TerminalAgentKind) -> Result<Self, String>
    where
        Self: Sized,
    {
        Err("terminal agent launch is unavailable".into())
    }
    /// Exact cold restart; the implementation must not substitute Last or a fresh session.
    fn with_restore(self, _restore: TerminalAgentRestore) -> Result<Self, String>
    where
        Self: Sized,
    {
        Err("terminal agent resume is unavailable".into())
    }
    fn logging_context(&self) -> Option<(Logger, LogContext)> {
        None
    }
    fn spawn(self, root: &Path) -> Result<Arc<Self::Runtime>, String>;
    fn spawn_classified(self, root: &Path) -> Result<Arc<Self::Runtime>, TerminalStartError>
    where
        Self: Sized,
    {
        self.spawn(root)
            .map_err(|detail| TerminalStartError::new("unknown", "unknown", detail))
    }
}
pub trait TerminalRuntime: Send + Sync + 'static {
    type Events: EventListener;
    fn agent_snapshot(&self) -> Option<Arc<TerminalAgentSnapshot>> {
        None
    }
    fn with_term<T>(&self, read: impl FnOnce(&mut Term<Self::Events>) -> T) -> T;
    fn take_changed(&self) -> bool;
    fn title(&self) -> String;
    fn set_default_colors(&self, foreground: Rgb, background: Rgb);
    fn default_color(index: usize, defaults: [Rgb; 2]) -> Rgb;
    fn error(&self) -> Option<String>;
    fn exited(&self) -> bool;
    fn cleanup_finished(&self) -> bool;
    fn write(&self, bytes: Vec<u8>) -> Result<(), String>;
    fn resize(&self, size: TerminalSize) -> Result<(), String>;
    fn request_shutdown(&self);
    fn shutdown_until(&self, deadline: Instant) -> Result<(), String>;
}

#[cfg(test)]
mod tests;
