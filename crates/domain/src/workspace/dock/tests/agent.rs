use super::super::{
    AGENT_PANEL_NAME, DecodedPanelPayload, WorkspacePanelPayload, decode_panel_payload,
    encode_panel_payload,
};
use crate::session::{identity::SessionId, subagents::observation::ObservationIdentity};

fn agent(run: &str) -> WorkspacePanelPayload {
    WorkspacePanelPayload::Agent {
        session_id: SessionId::new("owner"),
        identity: ObservationIdentity {
            owner_session_uuid: "owner".into(),
            provider_id: "pi-subagents".into(),
            run_id: run.into(),
            node_id: "child:0".into(),
        }
        .into(),
    }
}

#[test]
fn agent_panel_roundtrip_preserves_exact_execution_without_runtime_or_draft_authority() {
    let panel = agent("opaque run / 空格");
    let wire = encode_panel_payload(&panel);
    assert_eq!(
        decode_panel_payload(&wire).unwrap(),
        DecodedPanelPayload::Known(panel.clone())
    );
    assert_eq!(panel.panel_name(), AGENT_PANEL_NAME);
    assert_ne!(panel.key(), agent("other execution").key());
    assert!(wire["identity"].get("epoch").is_none());
    assert!(wire.get("draft").is_none());
    assert!(wire.get("controls").is_none());
}

#[test]
fn observed_agent_panel_separates_logical_parent_from_native_owner() {
    let mut panel = agent("child-session");
    let WorkspacePanelPayload::Agent {
        session_id,
        identity,
    } = &mut panel
    else {
        unreachable!();
    };
    *session_id = SessionId::new("logical-parent");
    *identity = ObservationIdentity {
        owner_session_uuid: "native-parent-uuid".into(),
        provider_id: "pi-session-observer".into(),
        run_id: "child-session-uuid".into(),
        node_id: "capture-uuid".into(),
    }
    .into();
    let wire = encode_panel_payload(&panel);
    assert_eq!(
        decode_panel_payload(&wire).unwrap(),
        DecodedPanelPayload::Known(panel)
    );
    assert_eq!(wire["sessionId"], "logical-parent");
    assert_eq!(wire["identity"]["ownerSessionUuid"], "native-parent-uuid");
}

#[test]
fn restored_agent_identity_refuses_malformed_owner_or_runtime_fields() {
    for field in ["ownerSessionUuid", "epoch", "nodeId"] {
        let mut wire = encode_panel_payload(&agent("one"));
        wire["identity"][field] = serde_json::json!(if field == "epoch" { "foreign" } else { "" });
        assert!(decode_panel_payload(&wire).is_err(), "field {field}");
    }
}
