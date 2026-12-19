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
    other.workspace = octarium_domain::workspace::WorkspaceId::parse("other-workspace").unwrap();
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

#[test]
fn open_agent_with_saved_locator_probes_lookup_before_open() {
    use std::sync::{Arc, Mutex, mpsc};

    use octarium_domain::workspace::{
        TerminalAgentKind, TerminalAgentRestore, WorkspaceTerminalId,
    };
    use octarium_protocol::{
        Epoch, FrameHeader, FrameKind, Limits, OperationRequest, OperationResult, Outcome,
        ServerIdentity, decode, encode,
    };
    use octarium_transport::{Transport, TransportError};
    use octarium_ui_core::ipc::{control_lane::ControlLane, outbound::Outbound, request::Requests};
    use octarium_wire::pty::{OPERATION_PTY_LOOKUP, OPERATION_PTY_OPEN};

    struct WriterTransport {
        ops: Arc<Mutex<Vec<String>>>,
        replies: mpsc::Sender<Vec<u8>>,
        workspace: WorkspaceKey,
    }

    impl Transport for WriterTransport {
        fn send(&mut self, frame: &[u8]) -> Result<(), TransportError> {
            let limits = Limits::default();
            let header = FrameHeader::decode(frame).expect("frame header");
            if header.kind != FrameKind::Request {
                return Ok(());
            }
            let (header, req): (FrameHeader, OperationRequest) =
                decode(frame, &limits).expect("operation request");
            self.ops.lock().unwrap().push(req.name.as_str().to_owned());
            let result = if req.name.as_str() == OPERATION_PTY_LOOKUP {
                let mapping = WirePtyMapping {
                    schema: WIRE_SCHEMA_VERSION,
                    workspace: WireWorkspaceKey::from(&self.workspace),
                    terminal: 42,
                    first: 0,
                    next: 0,
                };
                OperationResult {
                    id: req.id,
                    outcome: Outcome::completed(serde_json::to_value(mapping).unwrap()),
                }
            } else if req.name.as_str() == OPERATION_PTY_OPEN {
                panic!("open_agent must attach via lookup hit without calling pty.open");
            } else {
                panic!("unexpected operation {}", req.name.as_str());
            };
            let reply = encode(FrameKind::Result, header.channel, &result, &limits).unwrap();
            let _ = self.replies.send(reply);
            Ok(())
        }

        fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
            Err(TransportError::Closed)
        }
    }

    struct ReaderTransport {
        replies: mpsc::Receiver<Vec<u8>>,
    }

    impl Transport for ReaderTransport {
        fn send(&mut self, _frame: &[u8]) -> Result<(), TransportError> {
            Ok(())
        }

        fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
            self.replies.recv().map_err(|_| TransportError::Closed)
        }
    }

    let workspace = workspace();
    let service = ServiceId {
        backend: workspace.backend.clone(),
        epoch: 7,
    };
    let ops = Arc::new(Mutex::new(Vec::new()));
    let (reply_tx, reply_rx) = mpsc::channel();
    let lane = Arc::new(ControlLane::new(
        Box::new(ReaderTransport { replies: reply_rx }),
        |_| Vec::new(),
    ));
    let outbound = Arc::new(Outbound::new(
        Box::new(WriterTransport {
            ops: ops.clone(),
            replies: reply_tx,
            workspace: workspace.clone(),
        }),
        Limits::default(),
        lane,
    ));
    let requests = Arc::new(Requests::new(
        outbound,
        ServerIdentity {
            backend_id: workspace.backend.as_str().to_owned(),
            epoch: Epoch(service.epoch),
            hostname: None,
        },
    ));
    let opener = PtyOpener::new(
        PtyLane::new(requests, None),
        workspace,
        service,
        Arc::new(OutputScope::default()),
    );
    let terminal_id = WorkspaceTerminalId::new();
    let restore = TerminalAgentRestore::new(TerminalAgentKind::Pi)
        .with_locator(Some("saved-session-1".into()));
    let _pty = opener
        .open_agent(
            PtySize {
                rows: 24,
                columns: 80,
                pixel_width: 0,
                pixel_height: 0,
            },
            &terminal_id,
            TerminalAgentKind::Pi,
            Some(&restore),
        )
        .expect("lookup hit attaches directly");
    assert_eq!(*ops.lock().unwrap(), vec![OPERATION_PTY_LOOKUP.to_owned()]);
}
