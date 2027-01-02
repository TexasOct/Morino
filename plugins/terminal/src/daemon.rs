//! Blocking daemon PTY adapter. A UI keeps its VT parser and drives these calls
//! off its foreground thread. Dropping an observer never closes the process.
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};

use morino_api::{BackendError, ErrorCode, ServiceId, WorkspaceKey};
use morino_domain::workspace::{TerminalAgentKind, TerminalAgentRestore, WorkspaceTerminalId};
use morino_sync::PoisonExt;
use morino_ui_core::ipc::{
    outbound::WriteError,
    output::OutputStreamConnector,
    request::{RequestError, Requests},
};
pub(crate) use morino_wire::pty::{WirePtyOutput, WirePtySize, WirePtyStatus};
use morino_wire::{
    ids::{WireServiceId, WireTerminalAgentSnapshot},
    pty::{
        OPERATION_PTY_OPEN, OPERATION_PTY_RESUME, PTY_REPLAY_PRELUDE_BYTES, WirePtyAgent,
        WirePtyAgentKind, WirePtyMapping, WirePtyOutputAttach, WirePtySummary, WirePtyTarget,
    },
    schema_is_supported,
};

mod adapter;
mod exchange;
use exchange::output::attach::Attachments;
mod output;
#[cfg(feature = "test-support")]
#[path = "../tests/support/daemon_test_support.rs"]
pub mod test_support;
#[cfg(test)]
pub(crate) use output::LeaseScope;

/// The request and output capabilities of one authenticated control lane.
/// Each opener retains these handles and the workspace grant it was given.
#[derive(Clone)]
pub struct PtyLane {
    requests: Arc<Requests>,
    attachments: Arc<Attachments>,
    connector: Option<Arc<dyn OutputStreamConnector>>,
}

impl PtyLane {
    pub fn new(requests: Arc<Requests>, connector: Option<Arc<dyn OutputStreamConnector>>) -> Self {
        Self {
            attachments: Arc::new(Attachments::new(requests.clone())),
            requests,
            connector,
        }
    }
}

/// Memory-only spawn capability captured from an acquired workspace. The
/// daemon rechecks that lane's lease at actual admission; no root is supplied.
#[derive(Clone)]
pub struct PtyOpener {
    lane: PtyLane,
    workspace: WorkspaceKey,
    service: ServiceId,
    scope: Arc<output::LeaseScope>,
}
impl PtyOpener {
    pub fn new(
        lane: PtyLane,
        workspace: WorkspaceKey,
        service: ServiceId,
        scope: Arc<output::LeaseScope>,
    ) -> Self {
        Self {
            lane,
            workspace,
            service,
            scope,
        }
    }
    pub fn open(&self, size: WirePtySize) -> Result<RemotePty, BackendError> {
        RemotePty::open(
            self.lane.clone(),
            self.workspace.clone(),
            self.service.clone(),
            self.scope.clone(),
            size,
        )
    }
    /// Ensure a named shell terminal exists. Repeated admission attaches to the
    /// same daemon process, including after the previous observer disconnected.
    pub fn open_terminal(
        &self,
        size: WirePtySize,
        terminal: &WorkspaceTerminalId,
    ) -> Result<RemotePty, BackendError> {
        RemotePty::open_with(
            self.lane.clone(),
            self.workspace.clone(),
            self.service.clone(),
            self.scope.clone(),
            size,
            Some(terminal.as_str().to_owned()),
            (OPERATION_PTY_OPEN, None),
        )
    }
    /// Stage an encoded clipboard image in the daemon's temp directory and
    /// return the remote path string.
    pub fn stage_image(&self, mime_type: &str, bytes: &[u8]) -> Result<String, BackendError> {
        self.scope
            .check()
            .map_err(|e| BackendError::new(ErrorCode::Closed, e))?;
        let staged = exchange::stage_image(&self.lane.requests, &self.workspace, mime_type, bytes)
            .map_err(request_failed)?;
        if !schema_is_supported(staged.schema) {
            return Err(BackendError::new(
                ErrorCode::Unsupported,
                "PTY staged image schema mismatch",
            ));
        }
        Ok(staged.path.to_path_buf().to_string_lossy().into_owned())
    }

    /// Refresh the daemon mapping for an existing terminal id without spawning.
    pub fn attach(&self, terminal: u64) -> Result<RemotePty, BackendError> {
        RemotePty::attach(
            self.lane.clone(),
            self.workspace.clone(),
            self.service.clone(),
            self.scope.clone(),
            terminal,
        )
    }
    pub fn open_agent(
        &self,
        size: WirePtySize,
        terminal: &WorkspaceTerminalId,
        kind: TerminalAgentKind,
        restore: Option<&TerminalAgentRestore>,
    ) -> Result<RemotePty, BackendError> {
        if restore.is_some_and(|saved| saved.kind() != Some(kind)) {
            return Err(BackendError::new(
                ErrorCode::InvalidInput,
                "terminal restore requires an exact supported native locator",
            ));
        }
        let mut operation = OPERATION_PTY_OPEN;
        let mut lookup_error = None;
        if let Some(saved) = restore {
            match self.lookup_terminal(terminal, Some(kind.into())) {
                // Any profiled terminal may hold a protocol resume record; the
                // daemon rejects kinds without one. Always probe live state
                // before attempting open/resume so a saved locator never
                // bypasses an already-running terminal (e.g. after exit to shell).
                Err(error) if error.code == ErrorCode::NotFound => {
                    lookup_error = Some(error);
                    if saved.locator().is_none() {
                        operation = OPERATION_PTY_RESUME;
                    }
                }
                result => return result,
            }
        }
        RemotePty::open_with(
            self.lane.clone(),
            self.workspace.clone(),
            self.service.clone(),
            self.scope.clone(),
            size,
            Some(terminal.as_str().to_owned()),
            (
                operation,
                Some(WirePtyAgent {
                    terminal: terminal.as_str().to_owned(),
                    kind: kind.into(),
                    restore: restore.and_then(|s| s.locator().map(str::to_owned)),
                }),
            ),
        )
        .map_err(|error| {
            if error.code == ErrorCode::Unsupported {
                lookup_error.unwrap_or(error)
            } else {
                error
            }
        })
    }
    /// List daemon-known active PTY summaries for this workspace without
    /// spawning or mutating process state.
    pub fn list_terminals(&self) -> Result<Vec<WirePtySummary>, BackendError> {
        self.scope
            .check()
            .map_err(|e| BackendError::new(ErrorCode::Closed, e))?;
        let reply = exchange::list(&self.lane.requests, &self.workspace).map_err(request_failed)?;
        if !schema_is_supported(reply.schema) {
            return Err(BackendError::new(
                ErrorCode::Unsupported,
                "PTY list schema mismatch",
            ));
        }
        Ok(reply.terminals)
    }
    /// Attach to an existing daemon terminal strictly via lookup; never falls
    /// through to `pty.open` or `pty.resume`.
    pub fn lookup_existing(
        &self,
        terminal: &WorkspaceTerminalId,
        agent: Option<TerminalAgentKind>,
    ) -> Result<RemotePty, BackendError> {
        self.lookup_terminal(terminal, agent.map(Into::into))
    }
    fn lookup_terminal(
        &self,
        terminal: &WorkspaceTerminalId,
        agent: Option<WirePtyAgentKind>,
    ) -> Result<RemotePty, BackendError> {
        let mapping = self.lookup_mapping(terminal, agent)?;
        self.attach_mapping(mapping)
    }

    fn lookup_mapping(
        &self,
        terminal: &WorkspaceTerminalId,
        agent: Option<WirePtyAgentKind>,
    ) -> Result<WirePtyMapping, BackendError> {
        self.scope
            .check()
            .map_err(|e| BackendError::new(ErrorCode::Closed, e))?;
        exchange::lookup(
            &self.lane.requests,
            &self.workspace,
            terminal.as_str(),
            agent,
        )
        .map_err(request_failed)
    }

    fn attach_mapping(&self, mapping: WirePtyMapping) -> Result<RemotePty, BackendError> {
        RemotePty::from_mapping(
            self.lane.clone(),
            self.workspace.clone(),
            self.service.clone(),
            self.scope.clone(),
            mapping,
        )
    }
}

pub struct RemotePty {
    lane: PtyLane,
    service: ServiceId,
    target: WirePtyTarget,
    mapped_cursor: u64,
    initial_focus_owned: bool,
    initial_size: Option<WirePtySize>,
    output: Mutex<Option<output::OutputStream>>,
    input: Arc<Mutex<output::InputWriter>>,
    wake: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    attach_seq: AtomicU64,
    scope: Arc<output::LeaseScope>,
}
impl RemotePty {
    pub(crate) fn open(
        lane: PtyLane,
        workspace: WorkspaceKey,
        service: ServiceId,
        scope: Arc<output::LeaseScope>,
        size: WirePtySize,
    ) -> Result<Self, BackendError> {
        Self::open_with(
            lane,
            workspace,
            service,
            scope,
            size,
            None,
            (OPERATION_PTY_OPEN, None),
        )
    }
    fn open_with(
        lane: PtyLane,
        workspace: WorkspaceKey,
        service: ServiceId,
        scope: Arc<output::LeaseScope>,
        size: WirePtySize,
        terminal: Option<String>,
        (operation, agent): (&str, Option<WirePtyAgent>),
    ) -> Result<Self, BackendError> {
        scope
            .check()
            .map_err(|e| BackendError::new(ErrorCode::Closed, e))?;
        let mapping = exchange::open(&lane.requests, &workspace, operation, size, terminal, agent)
            .map_err(request_failed)?;
        Self::from_mapping(lane, workspace, service, scope, mapping)
    }
    pub(crate) fn attach(
        lane: PtyLane,
        workspace: WorkspaceKey,
        service: ServiceId,
        scope: Arc<output::LeaseScope>,
        terminal: u64,
    ) -> Result<Self, BackendError> {
        scope
            .check()
            .map_err(|e| BackendError::new(ErrorCode::Closed, e))?;
        let mapping =
            exchange::mapping(&lane.requests, &workspace, terminal).map_err(request_failed)?;
        Self::from_mapping(lane, workspace, service, scope, mapping)
    }
    fn from_mapping(
        lane: PtyLane,
        workspace: WorkspaceKey,
        service: ServiceId,
        scope: Arc<output::LeaseScope>,
        mapping: WirePtyMapping,
    ) -> Result<Self, BackendError> {
        let initial_focus_owned = mapping.focus_owned;
        let initial_size = mapping.size;
        let (target, mapped_cursor) = mapped_target(mapping, &workspace)?;
        let output = output::OutputStream::open(
            &lane,
            &scope,
            WirePtyOutputAttach {
                target: target.clone(),
                service: WireServiceId::from(&service),
                cursor: mapped_cursor,
                attach_seq: 0,
            },
            initial_focus_owned,
            initial_size,
        )?;
        Ok(Self {
            lane,
            service,
            target,
            mapped_cursor,
            initial_focus_owned,
            initial_size,
            input: Arc::new(Mutex::new(output.input_writer())),
            output: Mutex::new(Some(output)),
            wake: Mutex::new(None),
            attach_seq: AtomicU64::new(0),
            scope,
        })
    }
    fn control_handle(&self) -> Self {
        Self {
            lane: self.lane.clone(),
            service: self.service.clone(),
            target: self.target.clone(),
            mapped_cursor: self.mapped_cursor,
            initial_focus_owned: self.initial_focus_owned,
            initial_size: self.initial_size,
            output: Mutex::new(None),
            input: self.input.clone(),
            wake: Mutex::new(None),
            attach_seq: AtomicU64::new(self.attach_seq.load(Ordering::Acquire)),
            scope: self.scope.clone(),
        }
    }
    pub fn reattach_output(&self, cursor: u64) -> Result<bool, String> {
        if self.scope.check().is_err() {
            return Ok(false);
        }
        let seq = self
            .attach_seq
            .fetch_add(1, Ordering::AcqRel)
            .saturating_add(1);
        let output = output::OutputStream::open(
            &self.lane,
            &self.scope,
            WirePtyOutputAttach {
                target: self.target.clone(),
                service: WireServiceId::from(&self.service),
                cursor,
                attach_seq: seq,
            },
            self.initial_focus_owned,
            self.initial_size,
        )
        .map_err(|error| error.to_string())?;
        if let Some(wake) = self.wake.lock_or_recover().clone() {
            output.set_wake(wake);
        }
        let writer = output.input_writer();
        *self.input.lock_or_recover() = writer;
        *self.output.lock_or_recover() = Some(output);
        Ok(true)
    }
    pub fn try_pull(&self) -> Result<Option<WirePtyOutput>, BackendError> {
        let value = {
            let guard = self.output.lock_or_recover();
            let output = guard.as_ref().ok_or_else(|| {
                BackendError::new(ErrorCode::Unsupported, "control-only PTY handle")
            })?;
            output.try_pull()?
        };
        if let Some(agent) = value.as_ref().and_then(|o| o.agent.as_ref()) {
            validate_agent(
                agent,
                &self.target.workspace.to_api().map_err(|e| e.to_api())?,
                &self.service,
            )?;
        }
        Ok(value)
    }
    /// Terminal identities are scoped to this daemon epoch and workspace.
    pub fn id(&self) -> u64 {
        self.target.terminal
    }
    /// Start cursor assigned by the daemon when this attachment was mapped.
    pub fn mapped_cursor(&self) -> u64 {
        self.mapped_cursor
    }
    /// Whether this connection initially owned explicit focus when mapped.
    pub fn initial_focus_owned(&self) -> bool {
        self.initial_focus_owned
    }
    /// Authoritative current daemon PTY size reported when this lane was mapped.
    pub fn initial_size(&self) -> Option<WirePtySize> {
        self.initial_size
    }
    /// `gap` is explicit: reset/recover the client parser before consuming bytes.
    /// Never silently feed the returned tail into a parser expecting `cursor`.
    pub fn read(&self, cursor: u64) -> Result<WirePtyOutput, BackendError> {
        self.scope
            .check()
            .map_err(|e| BackendError::new(ErrorCode::Closed, e))?;
        let output =
            exchange::read(&self.lane.requests, &self.target, cursor).map_err(request_failed)?;
        validate_output(&output, cursor)?;
        if let Some(agent) = &output.agent {
            validate_agent(
                agent,
                &self.target.workspace.to_api().map_err(|e| e.to_api())?,
                &self.service,
            )?;
        }
        Ok(output)
    }
    /// Wait for the original OS PTY write, not child consumption. This uses the
    /// workspace-grant-bound binary lane and never replays an uncertain write.
    pub fn write(&self, bytes: &[u8]) -> Result<(), BackendError> {
        self.scope
            .check()
            .map_err(|e| BackendError::new(ErrorCode::Closed, e))?;
        if bytes.is_empty() || bytes.len() > 16 << 10 {
            return Err(BackendError::new(
                ErrorCode::InvalidInput,
                "PTY writes require 1..=16384 bytes",
            ));
        }
        let writer = self.input.lock_or_recover().clone();
        writer.write(bytes)
    }
    pub fn resize(&self, size: WirePtySize) -> Result<(), BackendError> {
        self.scope
            .check()
            .map_err(|e| BackendError::new(ErrorCode::Closed, e))?;
        exchange::Control::Resize(size)
            .call(&self.lane.requests, self.target.clone())
            .map_err(request_failed)
    }
    pub fn focus(&self, size: Option<WirePtySize>) -> Result<(), BackendError> {
        self.scope
            .check()
            .map_err(|e| BackendError::new(ErrorCode::Closed, e))?;
        match exchange::Control::Focus(size)
            .call(&self.lane.requests, self.target.clone())
            .map_err(request_failed)
        {
            Err(error) if error.code == ErrorCode::Unsupported => match size {
                Some(size) => self.resize(size),
                None => Ok(()),
            },
            result => result,
        }
    }
    /// Explicit process shutdown. A cloned handle or another observer does not
    /// veto close; use observation drop, not close, when a window detaches.
    pub fn close(&self) -> Result<(), BackendError> {
        self.scope
            .check()
            .map_err(|e| BackendError::new(ErrorCode::Closed, e))?;
        exchange::Control::Close
            .call(&self.lane.requests, self.target.clone())
            .map_err(request_failed)
    }
}
fn mapped_target(
    mapping: WirePtyMapping,
    workspace: &WorkspaceKey,
) -> Result<(WirePtyTarget, u64), BackendError> {
    mapping.validate().map_err(|e| e.to_api())?;
    if !schema_is_supported(mapping.schema)
        || mapping.workspace.to_api().map_err(|e| e.to_api())? != *workspace
    {
        return Err(BackendError::new(
            ErrorCode::StaleService,
            "PTY mapping returned a different workspace or schema",
        ));
    }
    Ok((mapping.target(), mapping.first))
}

fn validate_agent(
    agent: &WireTerminalAgentSnapshot,
    workspace: &WorkspaceKey,
    service: &ServiceId,
) -> Result<(), BackendError> {
    let snapshot = agent.to_api().map_err(|e| e.to_api())?;
    if &snapshot.workspace != workspace || &snapshot.run.service != service {
        return Err(BackendError::new(
            ErrorCode::StaleService,
            "terminal agent evidence belongs to another workspace or service",
        ));
    }
    Ok(())
}

fn validate_output(output: &WirePtyOutput, cursor: u64) -> Result<(), BackendError> {
    if !schema_is_supported(output.schema)
        || output.bytes.len() > 64 << 10
        || output.replay_prelude.len() > PTY_REPLAY_PRELUDE_BYTES
        || (!output.replay_prelude.is_empty() && cursor > output.first)
        || output.gap != (cursor < output.first)
        || output.next.checked_sub(output.bytes.len() as u64) != Some(cursor.max(output.first))
    {
        return Err(BackendError::new(
            ErrorCode::InvalidInput,
            "invalid PTY stream response",
        ));
    }
    Ok(())
}

fn request_failed(error: RequestError) -> BackendError {
    let (code, detail) = match error {
        RequestError::Operation(error) => return error,
        RequestError::Closed(reason) | RequestError::Write(WriteError::Closed(reason)) => {
            (ErrorCode::Closed, reason)
        }
        RequestError::PendingFull { limit } => (
            ErrorCode::Backpressure,
            format!("the client already holds {limit} pending requests"),
        ),
        RequestError::Write(WriteError::Oversized { limit }) => (
            ErrorCode::Oversized,
            format!("the request exceeds the {limit}-byte daemon transport limit"),
        ),
        RequestError::Unsupported(detail)
        | RequestError::Write(WriteError::Unsupported(detail)) => (ErrorCode::Unsupported, detail),
        RequestError::Write(WriteError::Protocol(error)) => (
            ErrorCode::SynchronizationFailed,
            format!("the daemon frame could not be decoded: {error}"),
        ),
        RequestError::Write(WriteError::Transport(error)) => {
            (ErrorCode::UnknownOutcome, error.to_string())
        }
        RequestError::Timeout => (
            ErrorCode::UnknownOutcome,
            "the daemon did not answer before the request deadline".into(),
        ),
        RequestError::Decode(error) => (
            ErrorCode::UnknownOutcome,
            format!("the daemon result could not be decoded: {error}"),
        ),
    };
    BackendError::new(code, detail)
}

#[cfg(test)]
mod tests;
