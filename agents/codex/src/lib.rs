//! Native Codex App Server implementation of the neutral agent ports.
use std::{
    fmt::{Debug, Formatter},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use morino_agent_protocol::{AgentCapabilities, Capability, process_host::ProcessHost};
use morino_domain::session::settings::{SessionOption, SessionOptionChoice};

mod catalog;
mod content;
mod protocol;
mod runtime;
mod storage;
mod subagents;
mod tools;

pub use catalog::CodexCatalog;
pub use runtime::CodexHost;

pub const KEY: &str = "codex";

/// Maximum messages returned per bounded Codex subagent inspection request.
pub const MAX_INSPECTION_MESSAGES: usize = subagents::MAX_MESSAGES;

/// Construct a validated bounded Codex subagent inspection request.
pub fn new_subagent_inspection(
    target: morino_domain::session::subagents::observation::ObservationTarget,
    limit: usize,
) -> Result<morino_domain::session::subagents::observation::ObservationInspectRequest, String> {
    subagents::new_inspection_request(target, limit)
}

/// Exact raw UTF-8 prompt ceiling, shared by native dispatch and product preflight.
pub const MAX_PROMPT_BYTES: usize = 64 * 1024;

pub(crate) const MODE_OPTION: &str = "permissionMode";

/// Offline permission-mode control for a new Codex session.
pub(crate) fn permission_option(workspace_write: bool) -> SessionOption {
    let mut choices = vec![SessionOptionChoice::new("readOnly", "Read Only")];
    if workspace_write {
        choices.push(SessionOptionChoice::new(
            "workspaceWrite",
            "Workspace Write",
        ));
        choices.push(
            SessionOptionChoice::new("dangerFullAccess", "Full Access").with_details(
                Some("Run commands without sandbox restrictions or approval prompts".into()),
                None,
            ),
        );
    }
    SessionOption::new(
        MODE_OPTION,
        "Permission Mode",
        if workspace_write {
            "workspaceWrite"
        } else {
            "readOnly"
        },
        choices,
    )
    .with_details(None, Some("mode".into()))
}

/// Captured launch policy. Construction never probes or starts the executable.
#[derive(Clone)]
pub struct CodexConfig {
    pub(crate) executable: PathBuf,
    pub(crate) startup_timeout: Duration,
    pub(crate) catalog_only: bool,
    pub(crate) native_home: Option<PathBuf>,
    pub(crate) workspace_write: bool,
    pub(crate) process_host: Option<Arc<dyn ProcessHost>>,
}

impl Debug for CodexConfig {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CodexConfig")
            .field("executable", &self.executable)
            .field("startup_timeout", &self.startup_timeout)
            .field("catalog_only", &self.catalog_only)
            .field("native_home", &self.native_home)
            .field("workspace_write", &self.workspace_write)
            .field("has_process_host", &self.process_host.is_some())
            .finish()
    }
}

impl Default for CodexConfig {
    fn default() -> Self {
        Self {
            executable: std::env::var_os("MORINO_CODEX_PATH")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("codex")),
            startup_timeout: Duration::from_secs(15),
            catalog_only: false,
            native_home: None,
            workspace_write: true,
            process_host: None,
        }
    }
}
impl CodexConfig {
    pub fn new(executable: impl Into<PathBuf>) -> Self {
        Self {
            executable: executable.into(),
            ..Self::default()
        }
    }
    /// Use the user's normal Codex configuration and defaults (without overriding
    /// sandbox, approvalPolicy, approvalsReviewer, or sandbox_workspace_write
    /// settings). Approval and permission requests are surfaced through the
    /// explicit extension UI channel and are never auto-approved.
    pub fn with_workspace_write(mut self) -> Self {
        self.workspace_write = true;
        self
    }
    /// Restrict this host to native read-only (`sandbox: "read-only"`,
    /// `approvalPolicy: "never"`, `approvalsReviewer: "user"`), including when
    /// resuming.
    pub fn with_read_only(mut self) -> Self {
        self.workspace_write = false;
        self
    }
    pub fn with_startup_timeout(mut self, timeout: Duration) -> Self {
        self.startup_timeout = timeout;
        self
    }
    pub fn with_native_home(mut self, home: impl Into<PathBuf>) -> Self {
        self.native_home = Some(home.into());
        self
    }
    pub fn with_process_host(mut self, host: Arc<dyn ProcessHost>) -> Self {
        self.process_host = Some(host);
        self
    }
}

pub(crate) fn capabilities() -> AgentCapabilities {
    AgentCapabilities::none()
        .with(Capability::StreamingDeltas)
        .with(Capability::UsageReporting)
        .with(Capability::SavedHistory)
        .with(Capability::ToolEvents)
        .with(Capability::ModelSwitch)
        .with(Capability::ThinkingLevels)
        .with(Capability::SessionRename)
        .with(Capability::OfflineModelCatalog)
        .with(Capability::Approvals)
        .with(Capability::SessionOptions)
        .with(Capability::ExtensionUi)
        .with(Capability::QueueSteering)
        .with(Capability::SubagentEvents)
        .with(Capability::SubagentControl)
}
