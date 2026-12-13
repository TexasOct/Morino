use super::*;
fn artifact() -> (BackendId, octarium_wire::registry::WireClientImport) {
    let backend = BackendId::parse("settings-import").unwrap();
    let state = ClientStateV4::new("migration-input".into(), backend.clone());
    let artifact = octarium_wire::registry::WireClientImport {
        schema: octarium_wire::WIRE_SCHEMA_VERSION,
        backend: octarium_wire::ids::WireBackendId::from_api(&backend),
        format: octarium_wire::registry::CLIENT_IMPORT_FORMAT.into(),
        bytes: serde_json::to_vec(&state).unwrap(),
    };
    (backend, artifact)
}
#[test]
fn local_bootstrap_projects_every_global_setting_without_backend_validation_or_writes() {
    use octarium_domain::{
        settings::{
            appearance::{AppearancePreference, ThemePreset},
            material::MaterialIntensity,
        },
        workspace::WorkspaceId,
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("client-state-v4.json");
    assert_eq!(
        load_local_preferences(dir.path()).unwrap(),
        Default::default()
    );
    assert!(!path.exists(), "offline defaults are never written");
    let (backend, artifact) = artifact();
    let mut document = decode_import(&artifact.bytes).unwrap();
    document.generation = "remote-client-v1".into();
    document.appearance = AppearancePreference::Dark;
    document.theme_preset = ThemePreset::Amber;
    document.locale_override = Some("zh-CN".into());
    document.fonts.unified = Some("Custom Unified".into());
    document.fonts.ui = Some("Custom UI".into());
    document.fonts.file = Some("Custom File".into());
    document.fonts.terminal = Some("Custom Terminal".into());
    document.materials.enabled = false;
    document.materials.intensity = MaterialIntensity::new(35).unwrap();
    document.syntax_themes.light = Some("local-light".into());
    document.syntax_themes.dark = Some("local-dark".into());
    // A retained reference cannot be checked without this backend. It must
    // neither block global settings nor become live workspace authority.
    document.active_workspace = Some(octarium_api::WorkspaceKey {
        backend,
        workspace: WorkspaceId::new(),
    });
    let bytes = serde_json::to_vec(&document).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    let loaded = load_local_preferences(dir.path()).unwrap();
    assert_eq!(loaded.appearance, document.appearance);
    assert_eq!(loaded.theme_preset, document.theme_preset);
    assert_eq!(loaded.locale_override, document.locale_override);
    assert_eq!(loaded.fonts, document.fonts);
    assert_eq!(loaded.materials, document.materials);
    assert_eq!(loaded.syntax, document.syntax_themes);
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
}

#[test]
fn app_decodes_documents_but_rejects_invalid_import_without_replacement() {
    let (_, good) = artifact();
    assert!(decode_import(&good.bytes).is_ok());
    assert!(decode_import(b"{}").is_err());
    assert!(decode_import(b"not json").is_err());
}
#[test]
fn detached_store_rejects_corrupt_generation_and_registry_without_partial_write() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("client-state-v4.json");
    let (backend, good) = artifact();
    let seed = decode_import(&good.bytes).unwrap();
    let registry = || {
        Ok(octarium_api::snapshots::RegistrySnapshot {
            version: None,
            archived_projects: Default::default(),
            host_name: None,
            projects: vec![],
            workspaces: vec![],
            workspace_naming: Default::default(),
        })
    };
    let store =
        ClientPreferenceStore::remote(&path, backend.clone(), Some(seed), registry).unwrap();
    let mut document = store.load_document().unwrap();
    document.generation = "wrong-generation".into();
    let wrong = serde_json::to_vec(&document).unwrap();
    std::fs::write(&path, &wrong).unwrap();
    assert!(ClientPreferenceStore::remote(&path, backend.clone(), None, registry).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), wrong);
    std::fs::write(&path, b"corrupt").unwrap();
    assert!(ClientPreferenceStore::remote(&path, backend, None, registry).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"corrupt");
}

use std::{os::unix::net::UnixListener, thread, time::Duration};

use octarium_protocol::{
    ChannelId, Epoch, FrameKind, Limits, OperationRequest, OperationResult, Outcome,
    ServerIdentity, WireSchemaRange, decode_payload, deserialize, encode,
};
use octarium_transport::{Transport, UnixTransport, accept_with};
use octarium_wire::{
    catalog::{WireBootstrap, WireCapabilities},
    ids::WireServiceId,
};

use crate::ipc::fixtures::ScriptedControl;
#[test]
fn public_bootstrap_imports_once_only_when_missing_and_preserves_existing_bytes() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("client-state-v4.json");
    let (backend, artifact) = artifact();
    let peer = ScriptedControl::empty(artifact);
    let store = open_remote_preferences(&peer.control, directory.path(), backend.clone()).unwrap();
    assert_eq!(peer.count(), 1);
    let before = std::fs::read(&path).unwrap();
    let reopened =
        open_remote_preferences(&peer.control, directory.path(), backend.clone()).unwrap();
    assert_eq!(
        reopened.load_document().unwrap(),
        store.load_document().unwrap()
    );
    assert_eq!(
        peer.count(),
        1,
        "valid existing file must not request import"
    );
    assert_eq!(std::fs::read(&path).unwrap(), before);
    std::fs::write(&path, b"corrupt existing bytes").unwrap();
    assert!(open_remote_preferences(&peer.control, directory.path(), backend).is_err());
    assert_eq!(peer.count(), 1, "corruption never authorizes import");
    assert_eq!(std::fs::read(&path).unwrap(), b"corrupt existing bytes");
}

#[test]
fn public_bootstrap_refuses_each_invalid_import_without_creating_a_document() {
    let (backend, good) = artifact();
    let mut invalid = Vec::new();
    let mut schema = good.clone();
    schema.schema += 1;
    invalid.push(schema);
    let mut identity = good.clone();
    identity.backend.value = "foreign".into();
    invalid.push(identity);
    let mut format = good.clone();
    format.format = "wrong".into();
    invalid.push(format);
    let mut size = good.clone();
    size.bytes = vec![0; octarium_wire::registry::MAX_CLIENT_IMPORT_BYTES + 1];
    invalid.push(size);
    let mut semantically_invalid = good.clone();
    let mut state: ClientStateV4 = serde_json::from_slice(&semantically_invalid.bytes).unwrap();
    state.version += 1;
    semantically_invalid.bytes = serde_json::to_vec(&state).unwrap();
    invalid.push(semantically_invalid);
    let mut document = good;
    document.bytes = b"{}".to_vec();
    invalid.push(document);
    for (ix, artifact) in invalid.into_iter().enumerate() {
        let directory = tempfile::tempdir().unwrap();
        let peer = ScriptedControl::empty(artifact);
        let error =
            open_remote_preferences(&peer.control, directory.path(), backend.clone()).unwrap_err();
        if ix < 4 {
            assert!(
                error.contains("incompatible client migration artifact"),
                "{error}"
            );
        } else if ix == 4 {
            assert!(error.contains("UnsupportedVersion"), "{error}");
        } else {
            assert!(
                error.contains("Invalid client migration artifact"),
                "{error}"
            );
        }
        assert_eq!(peer.count(), 1);
        assert!(!directory.path().join("client-state-v4.json").exists());
    }
}

#[test]
fn captured_registry_callback_refuses_foreign_replacement_backend_without_overwrite() {
    let directory = tempfile::tempdir().unwrap();
    let (backend, artifact) = artifact();
    let peer = ScriptedControl::empty(artifact);
    let store = open_remote_preferences(&peer.control, directory.path(), backend).unwrap();
    let path = directory.path().join("client-state-v4.json");
    let before = std::fs::read(&path).unwrap();
    // Replace only the fixture's endpoint: the store's cloned callback still
    // carries the original ClientControl and must reject a foreign handshake.
    peer.control
        .client()
        .disconnect("force captured callback reconnect");
    let socket = peer.socket.clone();
    std::fs::remove_file(&socket).unwrap();
    let listener = UnixListener::bind(&socket).unwrap();
    let replacement = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let (session, mut lane) = accept_with(
            UnixTransport::from_stream(stream),
            ServerIdentity {
                backend_id: "foreign".into(),
                epoch: Epoch(9),
                hostname: None,
            },
            Limits::default(),
            WireSchemaRange::new(
                octarium_wire::MIN_WIRE_SCHEMA_VERSION,
                octarium_wire::WIRE_SCHEMA_VERSION,
            ),
            |hello| hello.check(),
        )
        .unwrap();
        let frame = lane.receive().unwrap();
        let (_, bytes) = decode_payload(&frame, &session.limits).unwrap();
        let request: OperationRequest = deserialize(bytes).unwrap();
        assert_eq!(
            request.name.as_str(),
            octarium_wire::catalog::OPERATION_BOOTSTRAP
        );
        let result = OperationResult {
            id: request.id,
            outcome: Outcome::Completed {
                body: serde_json::to_value(WireBootstrap {
                    schema: octarium_wire::WIRE_SCHEMA_VERSION,
                    service: WireServiceId {
                        backend: octarium_wire::ids::WireBackendId {
                            value: "foreign".into(),
                        },
                        epoch: 9,
                    },
                    capabilities: WireCapabilities::catalog(),
                })
                .unwrap(),
            },
        };
        lane.send(
            &encode(
                FrameKind::Result,
                ChannelId::CONTROL,
                &result,
                &session.limits,
            )
            .unwrap(),
        )
        .unwrap();
        // No registry request is allowed onto the foreign backend.
        assert!(lane.receive_timeout(Duration::from_millis(100)).is_err());
    });
    assert!(
        store
            .apply(&octarium_store::persistence::ClientPreferences::new(
                octarium_domain::settings::appearance::AppearancePreference::Dark,
                octarium_domain::settings::appearance::ThemePreset::Amber,
                None
            ))
            .is_err()
    );
    assert_eq!(std::fs::read(&path).unwrap(), before);
    replacement.join().unwrap();
    assert_eq!(peer.count(), 1);
}

#[test]
fn public_bootstrap_invalid_captured_registry_preserves_valid_existing_document() {
    let directory = tempfile::tempdir().unwrap();
    let (backend, artifact) = artifact();
    let path = directory.path().join("client-state-v4.json");
    let mut document: ClientStateV4 = serde_json::from_slice(&artifact.bytes).unwrap();
    document.generation = "remote-client-v1".into();
    let before = serde_json::to_vec(&document).unwrap();
    std::fs::write(&path, &before).unwrap();
    let peer = ScriptedControl::new(
        artifact,
        serde_json::json!({"projects": [{"id": "relative-forged-project", "display_name": "Invalid", "description": null}], "workspaces": [], "workspace_naming": {}}),
    );
    assert!(open_remote_preferences(&peer.control, directory.path(), backend).is_err());
    assert_eq!(peer.count(), 0);
    assert_eq!(std::fs::read(&path).unwrap(), before);
}
