//! Blocking daemon PTY adapter. A UI keeps its VT parser and drives these calls
//! off its foreground thread. Dropping an observer never closes the process.
use std::sync::Arc;

use octarium_api::{BackendError, ErrorCode, ServiceId, WorkspaceKey};
use octarium_ui_core::ipc::{
    outbound::WriteError,
    output::OutputStreamConnector,
    request::{RequestError, Requests},
};
pub(crate) use octarium_wire::pty::{
    WirePtyOutput as PtyOutput, WirePtySize as PtySize, WirePtyStatus as PtyStatus,
};
use octarium_wire::{
    ids::{WireServiceId, WireTerminalAgentSnapshot},
    pty::{
        OPERATION_PTY_OPEN, OPERATION_PTY_RESUME, PTY_REPLAY_PRELUDE_BYTES, WirePtyAgent,
        WirePtyAgentKind, WirePtyMapping, WirePtyOutputAttach, WirePtyTarget,
    },
};

mod adapter;
mod exchange;
use exchange::{self as pty, output::attach::Attachments};
mod output;
#[cfg(feature = "test-support")]
#[path = "../tests/support/daemon_test_support.rs"]
pub mod test_support;
#[allow(unused_imports, reason = "output lease aliases used by terminal tests")]
pub(crate) use output::{OutputScope, OutputScopes};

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
    scope: Arc<output::OutputScope>,
}
impl PtyOpener {
    pub fn new(
        lane: PtyLane,
        workspace: WorkspaceKey,
        service: ServiceId,
        scope: Arc<output::OutputScope>,
    ) -> Self {
        Self {
            lane,
            workspace,
            service,
            scope,
        }
    }
    pub fn open(&self, size: PtySize) -> Result<RemotePty, BackendError> {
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
        size: PtySize,
        terminal: &octarium_domain::workspace::WorkspaceTerminalId,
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
        size: PtySize,
        terminal: &octarium_domain::workspace::WorkspaceTerminalId,
        kind: octarium_domain::workspace::TerminalAgentKind,
        restore: Option<&octarium_domain::workspace::TerminalAgentRestore>,
    ) -> Result<RemotePty, BackendError> {
        if restore.is_some_and(|saved| saved.kind() != Some(kind)) {
            return Err(BackendError::new(
                ErrorCode::InvalidInput,
                "terminal restore requires an exact supported native locator",
            ));
        }
        let mut operation = OPERATION_PTY_OPEN;
        let mut lookup_error = None;
        if restore.is_some_and(|saved| saved.locator().is_none()) {
            match self.lookup_terminal(terminal, Some(kind.into())) {
                // Any profiled terminal may hold a protocol resume record; the
                // daemon rejects kinds without one.
                Err(error) if error.code == ErrorCode::NotFound => {
                    lookup_error = Some(error);
                    operation = OPERATION_PTY_RESUME;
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
    fn lookup_terminal(
        &self,
        terminal: &octarium_domain::workspace::WorkspaceTerminalId,
        agent: Option<WirePtyAgentKind>,
    ) -> Result<RemotePty, BackendError> {
        let mapping = self.lookup_mapping(terminal, agent)?;
        self.attach_mapping(mapping)
    }

    fn lookup_mapping(
        &self,
        terminal: &octarium_domain::workspace::WorkspaceTerminalId,
        agent: Option<WirePtyAgentKind>,
    ) -> Result<WirePtyMapping, BackendError> {
        self.scope
            .check()
            .map_err(|e| BackendError::new(ErrorCode::Closed, e))?;
        pty::lookup(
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
    output: Option<output::OutputStream>,
    input: output::InputWriter,
    scope: Arc<output::OutputScope>,
}
impl RemotePty {
    pub(crate) fn open(
        lane: PtyLane,
        workspace: WorkspaceKey,
        service: ServiceId,
        scope: Arc<output::OutputScope>,
        size: PtySize,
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
        scope: Arc<output::OutputScope>,
        size: PtySize,
        terminal: Option<String>,
        (operation, agent): (&str, Option<WirePtyAgent>),
    ) -> Result<Self, BackendError> {
        scope
            .check()
            .map_err(|e| BackendError::new(ErrorCode::Closed, e))?;
        let mapping = pty::open(&lane.requests, &workspace, operation, size, terminal, agent)
            .map_err(request_failed)?;
        Self::from_mapping(lane, workspace, service, scope, mapping)
    }
    pub(crate) fn attach(
        lane: PtyLane,
        workspace: WorkspaceKey,
        service: ServiceId,
        scope: Arc<output::OutputScope>,
        terminal: u64,
    ) -> Result<Self, BackendError> {
        scope
            .check()
            .map_err(|e| BackendError::new(ErrorCode::Closed, e))?;
        let mapping = pty::mapping(&lane.requests, &workspace, terminal).map_err(request_failed)?;
        Self::from_mapping(lane, workspace, service, scope, mapping)
    }
    fn from_mapping(
        lane: PtyLane,
        workspace: WorkspaceKey,
        service: ServiceId,
        scope: Arc<output::OutputScope>,
        mapping: WirePtyMapping,
    ) -> Result<Self, BackendError> {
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
        )?;
        Ok(Self {
            lane,
            service,
            target,
            mapped_cursor,
            input: output.input_writer(),
            output: Some(output),
            scope,
        })
    }
    fn control_handle(&self) -> Self {
        Self {
            lane: self.lane.clone(),
            service: self.service.clone(),
            target: self.target.clone(),
            mapped_cursor: self.mapped_cursor,
            output: None,
            input: self.input.clone(),
            scope: self.scope.clone(),
        }
    }
    pub fn try_pull(&self) -> Result<Option<PtyOutput>, BackendError> {
        let output = self
            .output
            .as_ref()
            .ok_or_else(|| BackendError::new(ErrorCode::Unsupported, "control-only PTY handle"))?;
        let value = output.try_pull()?;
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
    /// `gap` is explicit: reset/recover the client parser before consuming bytes.
    /// Never silently feed the returned tail into a parser expecting `cursor`.
    pub fn read(&self, cursor: u64) -> Result<PtyOutput, BackendError> {
        self.scope
            .check()
            .map_err(|e| BackendError::new(ErrorCode::Closed, e))?;
        let output =
            pty::read(&self.lane.requests, &self.target, cursor).map_err(request_failed)?;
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
        self.input.write(bytes)
    }
    pub fn resize(&self, size: PtySize) -> Result<(), BackendError> {
        self.scope
            .check()
            .map_err(|e| BackendError::new(ErrorCode::Closed, e))?;
        pty::Control::Resize(size)
            .call(&self.lane.requests, self.target.clone())
            .map_err(request_failed)
    }
    /// Explicit process shutdown. A cloned handle or another observer does not
    /// veto close; use observation drop, not close, when a window detaches.
    pub fn close(&self) -> Result<(), BackendError> {
        self.scope
            .check()
            .map_err(|e| BackendError::new(ErrorCode::Closed, e))?;
        pty::Control::Close
            .call(&self.lane.requests, self.target.clone())
            .map_err(request_failed)
    }
}
fn mapped_target(
    mapping: WirePtyMapping,
    workspace: &WorkspaceKey,
) -> Result<(WirePtyTarget, u64), BackendError> {
    mapping.validate().map_err(|e| e.to_api())?;
    if !octarium_wire::schema_is_supported(mapping.schema)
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

fn validate_output(output: &PtyOutput, cursor: u64) -> Result<(), BackendError> {
    if !octarium_wire::schema_is_supported(output.schema)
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
mod tests {
    use octarium_wire::{WIRE_SCHEMA_VERSION, ids::WireWorkspaceKey};

    use super::*;

    #[test]
    fn replay_prelude_is_bounded_and_never_counts_as_stream_bytes() {
        let mut output: PtyOutput = serde_json::from_value(serde_json::json!({
            "schema": WIRE_SCHEMA_VERSION, "first": 32, "next": 35,
            "gap": false, "bytes": [97, 98, 99], "status": { "state": "running" }
        }))
        .unwrap();
        output.replay_prelude = b"\x1b[?1002h".to_vec();
        validate_output(&output, 32).unwrap();
        output.gap = true;
        validate_output(&output, 0).unwrap();
        output.replay_prelude = vec![0; PTY_REPLAY_PRELUDE_BYTES + 1];
        assert!(validate_output(&output, 0).is_err());
        output.replay_prelude = b"\x1b[?1002h".to_vec();
        output.gap = false;
        output.next = 36;
        assert!(
            validate_output(&output, 33).is_err(),
            "continuations must not carry a prelude"
        );
    }

    fn workspace() -> WorkspaceKey {
        WorkspaceKey {
            backend: octarium_api::BackendId::parse("mapping-backend").unwrap(),
            workspace: octarium_domain::workspace::WorkspaceId::parse("mapping-workspace").unwrap(),
        }
    }

    #[test]
    fn mapping_selects_the_retained_cursor_and_rejects_other_workspaces() {
        let workspace = workspace();
        let mapping = WirePtyMapping {
            schema: WIRE_SCHEMA_VERSION,
            workspace: WireWorkspaceKey::from(&workspace),
            terminal: 7,
            first: 32,
            next: 64,
        };
        let (target, cursor) = mapped_target(mapping, &workspace).unwrap();
        assert_eq!(target.terminal, 7);
        assert_eq!(cursor, 32);

        let mut other = workspace.clone();
        other.workspace =
            octarium_domain::workspace::WorkspaceId::parse("other-workspace").unwrap();
        let mapping = WirePtyMapping {
            schema: WIRE_SCHEMA_VERSION,
            workspace: WireWorkspaceKey::from(&other),
            terminal: 7,
            first: 32,
            next: 64,
        };
        assert_eq!(
            mapped_target(mapping, &workspace).unwrap_err().code,
            ErrorCode::StaleService
        );
    }

    #[test]
    fn agent_metadata_is_fenced_by_acquired_workspace_service_not_daemon_epoch() {
        use octarium_api::terminal_agents::TerminalAgentRunId;
        use octarium_api::terminal_agents::TerminalAgentSnapshot;
        use octarium_domain::workspace::TerminalAgentKind;
        let workspace = workspace();
        let service = ServiceId {
            backend: workspace.backend.clone(),
            epoch: 43,
        };
        let snapshot = TerminalAgentSnapshot::starting(
            TerminalAgentRunId::new(
                service.clone(),
                octarium_domain::workspace::WorkspaceTerminalId::new(),
                1,
            ),
            workspace.clone(),
            TerminalAgentKind::Codex,
        );
        let wire = WireTerminalAgentSnapshot::from_api(&snapshot).unwrap();
        validate_agent(&wire, &workspace, &service).unwrap();
        let daemon = ServiceId {
            epoch: 99,
            ..service.clone()
        };
        assert_eq!(
            validate_agent(&wire, &workspace, &daemon).unwrap_err().code,
            ErrorCode::StaleService
        );
        let mut other = workspace;
        other.workspace = octarium_domain::workspace::WorkspaceId::new();
        assert_eq!(
            validate_agent(&wire, &other, &service).unwrap_err().code,
            ErrorCode::StaleService
        );
    }

    #[test]
    fn mapping_rejects_a_reversed_retained_range() {
        let workspace = workspace();
        let mapping = WirePtyMapping {
            schema: WIRE_SCHEMA_VERSION,
            workspace: WireWorkspaceKey::from(&workspace),
            terminal: 7,
            first: 64,
            next: 32,
        };
        assert_eq!(
            mapped_target(mapping, &workspace).unwrap_err().code,
            ErrorCode::InvalidInput
        );
    }
}
