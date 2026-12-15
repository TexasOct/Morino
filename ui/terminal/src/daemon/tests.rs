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
