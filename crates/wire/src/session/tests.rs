use octarium_api::{
    BackendId, MAX_ENTRY_ID_UTF16, RequestId, ServiceId, SessionKey, SessionReadState,
    WorkspaceKey,
    commands::{
        PromptMode, QueuePayload, SessionSettingsFence, SettingsChange, SettingsIntent,
        ThinkingChoice,
    },
    identity::RuntimeLease,
};
use octarium_domain::{SessionId, session::PromptImage, workspace::WorkspaceId};

use super::*;

fn image() -> PromptImage {
    PromptImage {
        mime_type: "image/png".into(),
        data: "AAAA".into(),
        display_name: Some("shot.png".into()),
    }
}

#[test]
fn queue_control_recovery_owner_is_explicit_and_required() {
    use octarium_api::commands::{
        QueueControlKind, QueueControlReceipt, QueueControlRecovery, QueuedText,
    };
    let lease = test_lease();
    let operation = RequestId {
        service: lease.service.clone(),
        sequence: 11,
    };
    let request = RequestId {
        sequence: 12,
        ..operation.clone()
    };
    for recovery in [
        QueueControlRecovery::ControlClear,
        QueueControlRecovery::QueueItem,
    ] {
        let receipt = QueueControlReceipt {
            kind: QueueControlKind::StopWork,
            recovery,
            lease: lease.clone(),
            request: request.clone(),
            operation: operation.clone(),
            clear: Ok(QueuedText {
                follow_up: vec![" exact 文 \n".into()],
                ..Default::default()
            }),
            abort: Some(Ok(())),
        };
        let wire = WireQueueControlReceipt::try_from(&receipt).unwrap();
        let json = serde_json::to_value(&wire).unwrap();
        let decoded: WireQueueControlReceipt = serde_json::from_value(json.clone()).unwrap();
        let restored: QueueControlReceipt = decoded.try_into().unwrap();
        assert_eq!(restored, receipt);
        assert_ne!(
            restored.request, restored.operation,
            "ID inequality is not custody evidence"
        );
        let mut missing = json.clone();
        missing.as_object_mut().unwrap().remove("recovery");
        assert!(serde_json::from_value::<WireQueueControlReceipt>(missing).is_err());
        let mut unknown = json;
        unknown["recovery"] = serde_json::json!("unrecognized_owner");
        assert!(serde_json::from_value::<WireQueueControlReceipt>(unknown).is_err());
    }
}

#[test]
fn queue_payload_keeps_owned_image_bytes() {
    let payload = QueuePayload {
        text: "hello".into(),
        images: vec![image()],
        mode: PromptMode::Steer,
    };
    let wire = WireQueuePayload::from(&payload);
    let restored: QueuePayload = wire.into();
    assert_eq!(restored.images[0].data.as_ref(), "AAAA");
    assert_eq!(restored.mode, PromptMode::Steer);
}

#[test]
fn settings_fenced_roundtrips_lease_and_change() {
    let intent = SettingsIntent::Fenced {
        fence: SessionSettingsFence::new(test_lease(), 7),
        change: SettingsChange::Thinking(ThinkingChoice("high".into())),
    };
    let wire = WireSettingsIntent::try_from(&intent).unwrap();
    let json = serde_json::to_value(&wire).unwrap();
    assert_eq!(json["Fenced"]["fence"]["revision"], 7);
    let restored: SettingsIntent = wire.try_into().unwrap();
    assert_eq!(restored, intent);
}

#[test]
fn settings_draft_agent_preserves_owner_fence() {
    let intent = SettingsIntent::SwitchDraftAgent {
        incarnation: 3,
        membership_epoch: 9,
        agent: "codex".into(),
    };
    let wire = WireSettingsIntent::try_from(&intent).unwrap();
    let bytes = serde_json::to_vec(&wire).unwrap();
    let decoded = serde_json::from_slice::<WireSettingsIntent>(&bytes).unwrap();
    assert_eq!(SettingsIntent::try_from(decoded).unwrap(), intent);
}

fn test_lease() -> RuntimeLease {
    RuntimeLease {
        service: ServiceId {
            backend: BackendId::parse("local").unwrap(),
            epoch: 1,
        },
        session: SessionKey {
            workspace: WorkspaceKey {
                backend: BackendId::parse("local").unwrap(),
                workspace: WorkspaceId::parse("workspace").unwrap(),
            },
            session: SessionId::new("session-1"),
        },
        generation: 3,
    }
}

fn read_key() -> WireMessageKey {
    let session = SessionKey {
        workspace: WorkspaceKey {
            backend: BackendId::parse("local").unwrap(),
            workspace: WorkspaceId::new(),
        },
        session: SessionId::new("read-session"),
    };
    WireMessageKey {
        session: WireSessionKey::from(&session),
        source_epoch: 4,
        native_session: "native-read".into(),
        entry_id: "entry-read".into(),
    }
}

#[test]
fn typed_read_state_roundtrips_and_rejects_empty_identity() {
    let key = read_key();
    let decoded: WireMessageKey =
        serde_json::from_slice(&serde_json::to_vec(&key).unwrap()).unwrap();
    assert_eq!(decoded, key);
    let api_key = decoded.to_api().unwrap();
    assert_eq!(api_key.source_epoch, 4);
    assert_eq!(api_key.native_session.0, "native-read");
    assert_eq!(api_key.entry_id, "entry-read");

    let mut empty = key.clone();
    empty.native_session.clear();
    assert!(empty.to_api().is_err());
    let mut empty = key.clone();
    empty.entry_id.clear();
    assert!(empty.to_api().is_err());
    let mut zero_epoch = key.clone();
    zero_epoch.source_epoch = 0;
    assert!(zero_epoch.to_api().is_err());
    let mut overlong = key;
    overlong.entry_id = "é".repeat(MAX_ENTRY_ID_UTF16 + 1);
    assert!(overlong.to_api().is_err());
    let mut boundary = read_key();
    boundary.entry_id = "é".repeat(MAX_ENTRY_ID_UTF16);
    assert_eq!(
        boundary.to_api().unwrap().entry_id.encode_utf16().count(),
        MAX_ENTRY_ID_UTF16
    );
    let mut composite = read_key();
    composite.entry_id = format!(
        "[\"01a2191f-6b10-7e53-8b3b-da5d5a208936\",\"turn_{}\",\"item_{}\",0]",
        "a".repeat(120),
        "b".repeat(180)
    );
    assert!(composite.to_api().is_ok());

    for state in [
        WireSessionReadState::default(),
        WireSessionReadState {
            read_through: Some(read_key()),
            unread: WireUnreadCount::Count(2),
            latest: Some(read_key()),
        },
        WireSessionReadState {
            read_through: None,
            unread: WireUnreadCount::AtLeast(u32::MAX),
            latest: Some(read_key()),
        },
    ] {
        let decoded: WireSessionReadState =
            serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
        assert_eq!(decoded, state);
        let api_state: SessionReadState = decoded.try_into().unwrap();
        assert_eq!(WireSessionReadState::from(&api_state), state);
    }
}
