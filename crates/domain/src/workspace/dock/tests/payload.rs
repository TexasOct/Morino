use serde_json::{Value, json};

use super::super::{
    DecodedPanelPayload, MAX_PANEL_PAYLOAD_BYTES, PanelPayloadError, WorkspacePanelPayload,
    decode_panel_payload, encode_panel_payload, payload_wire::PanelPayloadWire,
};
use crate::{
    session::identity::SessionId,
    workspace::{
        identity::{WorkspaceFileId, WorkspaceTerminalId},
        layout::PanelSnapshotInfo,
    },
};

#[test]
fn panel_payload_wire_preserves_known_encoding_and_path_normalization() {
    for (payload, expected) in [
        (
            WorkspacePanelPayload::Session(SessionId::new("s-1")),
            json!({"kind": "session", "sessionId": "s-1"}),
        ),
        (
            WorkspacePanelPayload::Subagents(SessionId::new("s-1")),
            json!({"kind": "subagents", "sessionId": "s-1"}),
        ),
        (
            WorkspacePanelPayload::File(WorkspaceFileId::new("./src/main.rs").unwrap()),
            json!({"kind": "file", "path": "src/main.rs"}),
        ),
        (
            WorkspacePanelPayload::File(
                WorkspaceFileId::from_absolute_path(std::env::temp_dir().join("outside.log"))
                    .unwrap(),
            ),
            json!({"kind": "file", "path": std::env::temp_dir().join("outside.log")}),
        ),
        (
            WorkspacePanelPayload::Terminal(WorkspaceTerminalId::parse("terminal-one").unwrap()),
            json!({"kind": "terminal", "id": "terminal-one"}),
        ),
    ] {
        assert_eq!(encode_panel_payload(&payload), expected);
        assert_eq!(
            decode_panel_payload(&expected),
            Ok(DecodedPanelPayload::Known(payload))
        );
        let wire: PanelPayloadWire = serde_json::from_value(expected.clone()).unwrap();
        assert!(matches!(wire, PanelPayloadWire::Known(_)));
        assert_eq!(serde_json::to_value(wire).unwrap(), expected);
    }
}

#[test]
fn browser_panel_restores_only_safe_addresses_without_changing_tab_identity() {
    let saved = json!({"kind": "browser", "id": "reader-1", "url": "https://example.com/docs"});
    let DecodedPanelPayload::Known(panel) = decode_panel_payload(&saved).unwrap() else {
        panic!("browser must be a known panel");
    };
    assert_eq!(encode_panel_payload(&panel), saved);
    let DecodedPanelPayload::Known(blank) =
        decode_panel_payload(&json!({"kind": "browser", "id": "reader-1"})).unwrap()
    else {
        panic!("a blank browser must also restore");
    };
    assert_eq!(panel.key(), blank.key());
    let DecodedPanelPayload::Known(local) =
        decode_panel_payload(&json!({"kind": "browser", "id": "reader-1", "url": "file:///tmp/page.html"}))
            .unwrap()
    else {
        panic!("a local file browser must restore");
    };
    assert_eq!(local.key(), blank.key());
    for url in [
        "https://user:pass@example.com/",
        "https://",
        "javascript:alert(1)",
    ] {
        assert_eq!(
            decode_panel_payload(&json!({"kind": "browser", "id": "reader-1", "url": url})),
            Err(PanelPayloadError::InvalidBrowser)
        );
    }
}

#[test]
fn panel_payload_errors_keep_wrong_types_extras_and_precedence() {
    for invalid in [Value::Null, json!(42), json!([])] {
        assert_eq!(
            decode_panel_payload(&invalid),
            Err(PanelPayloadError::NotAnObject)
        );
    }
    for kind in [
        Value::Null,
        json!(42),
        json!(""),
        json!("\n"),
        json!("x".repeat(65)),
    ] {
        assert_eq!(
            decode_panel_payload(&json!({"kind": kind, "extra": 1})),
            Err(PanelPayloadError::MissingKind)
        );
    }
    for invalid in [
        Value::Null,
        json!(false),
        json!(1),
        json!([]),
        json!({}),
        json!(""),
        json!("\n"),
        json!("x".repeat(513)),
    ] {
        assert_eq!(
            decode_panel_payload(&json!({"kind": "session", "sessionId": invalid})),
            Err(PanelPayloadError::InvalidSessionId)
        );
        assert_eq!(
            decode_panel_payload(&json!({"kind": "future", "id": invalid})),
            Err(PanelPayloadError::InvalidSessionId)
        );
    }
    for kind in ["session", "file"] {
        assert_eq!(
            decode_panel_payload(&json!({"kind": kind, "extra": null})),
            Err(PanelPayloadError::UnexpectedField("extra".into()))
        );
    }
    // A kind this host does not model owns its fields; they are retained
    // verbatim rather than rejected.
    assert!(matches!(
        decode_panel_payload(&json!({"kind": "future", "extra": null})),
        Ok(DecodedPanelPayload::Unknown { .. })
    ));
    for kind in ["file", "future"] {
        assert_eq!(
            decode_panel_payload(&json!({"kind": kind, "path": null})),
            Err(PanelPayloadError::InvalidFilePath(
                "path is not a string".into()
            ))
        );
        let error = WorkspaceFileId::new("../escape").unwrap_err().to_string();
        assert_eq!(
            decode_panel_payload(&json!({"kind": kind, "path": "../escape"})),
            Err(PanelPayloadError::InvalidFilePath(error))
        );
    }
    assert_eq!(
        decode_panel_payload(&json!({"kind": "future", "id": null, "path": null})),
        Err(PanelPayloadError::InvalidSessionId)
    );
    assert_eq!(
        decode_panel_payload(&json!({"kind": "session"})),
        Err(PanelPayloadError::InvalidSessionId)
    );
    assert_eq!(
        decode_panel_payload(&json!({"kind": "file"})),
        Err(PanelPayloadError::InvalidFilePath(
            "path is not a string".into()
        ))
    );
}

#[test]
fn panel_payload_future_leaf_retains_original_value_and_absence() {
    for raw in [
        json!({"kind": "future"}),
        json!({"kind": "future", "id": "42", "path": "./src//main.rs"}),
    ] {
        assert_eq!(
            decode_panel_payload(&raw),
            Ok(DecodedPanelPayload::Unknown {
                kind: "future".into(),
                raw: raw.clone()
            })
        );
        let wire: PanelPayloadWire = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(wire, PanelPayloadWire::Unknown(raw.clone()));
        assert_eq!(serde_json::to_value(wire).unwrap(), raw);
    }
    for raw in [
        json!({}),
        json!({"kind": null}),
        json!({"kind": 42}),
        json!([]),
    ] {
        let wire: PanelPayloadWire = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(wire, PanelPayloadWire::Unknown(raw));
    }
}

#[test]
fn panel_payload_size_limit_precedes_kind_and_object_checks() {
    let raw = json!("x".repeat(MAX_PANEL_PAYLOAD_BYTES - 2));
    assert_eq!(
        serde_json::to_vec(&raw).unwrap().len(),
        MAX_PANEL_PAYLOAD_BYTES
    );
    assert_eq!(
        decode_panel_payload(&raw),
        Err(PanelPayloadError::NotAnObject)
    );
    let oversized = json!("x".repeat(MAX_PANEL_PAYLOAD_BYTES - 1));
    assert_eq!(
        decode_panel_payload(&oversized),
        Err(PanelPayloadError::TooLarge)
    );
}

#[test]
fn managed_terminal_round_trips_intent_and_opaque_locator_without_changing_its_key() {
    use crate::workspace::terminal::{TerminalAgentKind, TerminalAgentRestore};
    let id = WorkspaceTerminalId::parse("managed-one").unwrap();
    for kind in [
        TerminalAgentKind::ClaudeCode,
        TerminalAgentKind::Codex,
        TerminalAgentKind::OpenCode,
        TerminalAgentKind::Pi,
    ] {
        for locator in [None, Some("opaque-native-target".to_string())] {
            let payload = WorkspacePanelPayload::ManagedTerminal {
                id: id.clone(),
                restore: TerminalAgentRestore::new(kind).with_locator(locator),
            };
            let wire = encode_panel_payload(&payload);
            assert_eq!(wire["kind"], "terminal");
            assert_eq!(wire["id"], "managed-one");
            assert_eq!(
                payload.key(),
                WorkspacePanelPayload::Terminal(id.clone()).key()
            );
            assert_eq!(
                decode_panel_payload(&wire),
                Ok(DecodedPanelPayload::Known(payload))
            );
        }
    }
    let future = json!({"kind":"terminal","id":"managed-one","managed":{"version":99,"agent":"future-agent","locator":"opaque"}});
    let DecodedPanelPayload::Known(WorkspacePanelPayload::ManagedTerminal { restore, .. }) =
        decode_panel_payload(&future).unwrap()
    else {
        panic!("future managed intent cannot become a shell")
    };
    assert_eq!(restore.kind(), None);
    assert_eq!(
        encode_panel_payload(&WorkspacePanelPayload::ManagedTerminal { id, restore }),
        future
    );
}

#[test]
fn invalid_managed_terminal_metadata_never_downgrades_to_a_shell() {
    for managed in [
        Value::Null,
        json!(false),
        json!({}),
        json!({"version":1,"agent":"pi","locator":""}),
        json!({"version":1,"agent":"pi","locator":"x".repeat(8193)}),
        json!({"version":1,"agent":"pi","extra":true}),
    ] {
        assert_eq!(
            decode_panel_payload(&json!({"kind":"terminal","id":"managed-one","managed":managed})),
            Err(PanelPayloadError::InvalidTerminalRestore)
        );
    }
}

#[test]
fn terminal_payload_rejects_missing_invalid_identity_and_unexpected_fields() {
    for id in [
        Value::Null,
        json!(42),
        json!(""),
        json!("with space"),
        json!("\n"),
        json!("x".repeat(129)),
    ] {
        assert_eq!(
            decode_panel_payload(&json!({"kind": "terminal", "id": id})),
            Err(PanelPayloadError::InvalidTerminalId)
        );
    }
    assert_eq!(
        decode_panel_payload(&json!({"kind": "terminal"})),
        Err(PanelPayloadError::InvalidTerminalId)
    );
    assert_eq!(
        decode_panel_payload(&json!({"kind": "terminal", "id": "one", "shell": "/bin/zsh"})),
        Err(PanelPayloadError::UnexpectedField("shell".into()))
    );
}

#[test]
fn a_raw_encoded_panel_round_trips_as_an_envelope_this_host_does_not_model() {
    use crate::workspace::layout::encode_panel_snapshot_raw;

    let raw = json!({"kind": "demo", "key": "demo-1", "body": {"title": "one"}});
    let snapshot = encode_panel_snapshot_raw("demo", raw.clone());
    assert_eq!(snapshot.panel_name, "demo");
    let PanelSnapshotInfo::Panel(value) = &snapshot.info else {
        panic!("a raw panel keeps its JSON payload");
    };
    assert_eq!(*value, raw);
    assert_eq!(
        decode_panel_payload(value),
        Ok(DecodedPanelPayload::Unknown {
            kind: "demo".into(),
            raw,
        })
    );
}
