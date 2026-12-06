//! Typed control adapters exercised over the authenticated production connector.

use crate::ipc::fixtures::ScriptedControl;

fn artifact() -> (
    octarium_api::BackendId,
    octarium_wire::registry::WireClientImport,
) {
    let backend = octarium_api::BackendId::parse("settings-import").unwrap();
    let artifact = octarium_wire::registry::WireClientImport {
        schema: octarium_wire::WIRE_SCHEMA_VERSION,
        backend: octarium_wire::ids::WireBackendId::from_api(&backend),
        format: octarium_wire::registry::CLIENT_IMPORT_FORMAT.into(),
        bytes: vec![],
    };
    (backend, artifact)
}

#[test]
fn contended_registry_reads_back_off_only_for_their_fixed_lane() {
    use std::time::Duration;

    use crate::ipc::RemoteError;

    let attempts = std::cell::Cell::new(0);
    let value = super::retry_registry_busy(
        || {
            attempts.set(attempts.get() + 1);
            if attempts.get() < 3 {
                Err(RemoteError::Operation(octarium_api::BackendError::new(
                    octarium_api::ErrorCode::Busy,
                    "registry contended",
                )))
            } else {
                Ok(7)
            }
        },
        Duration::from_millis(100),
        Duration::from_millis(1),
    )
    .unwrap();
    assert_eq!(value, 7);
    assert_eq!(attempts.get(), 3);

    let attempts = std::cell::Cell::new(0);
    let refused = super::retry_registry_busy::<()>(
        || {
            attempts.set(attempts.get() + 1);
            Err(RemoteError::Closed("lane replaced".into()))
        },
        Duration::from_millis(100),
        Duration::from_millis(1),
    );
    assert!(matches!(refused, Err(RemoteError::Closed(_))));
    assert_eq!(attempts.get(), 1, "other failures are not retried");

    let attempts = std::cell::Cell::new(0);
    let contended = super::retry_registry_busy::<()>(
        || {
            attempts.set(attempts.get() + 1);
            Err(RemoteError::Operation(octarium_api::BackendError::new(
                octarium_api::ErrorCode::Busy,
                "registry contended",
            )))
        },
        Duration::ZERO,
        Duration::from_millis(1),
    );
    assert!(matches!(
        contended,
        Err(RemoteError::Operation(error)) if error.code == octarium_api::ErrorCode::Busy
    ));
    assert_eq!(attempts.get(), 1, "the budget bounds the retry");
}

#[test]
fn typed_control_decodes_registry_identity_and_registration() {
    let (backend, artifact) = artifact();
    let peer = ScriptedControl::empty(artifact);
    let service = peer.control.daemon_service_id().unwrap();
    assert_eq!(service.backend, backend);
    assert_eq!(service.epoch, 7);
    let registry = peer.control.registry_snapshot().unwrap();
    assert!(registry.projects.is_empty());
    assert!(registry.workspaces.is_empty());
    let root = tempfile::tempdir().unwrap();
    let project = peer
        .control
        .register_project_metadata(root.path(), "Registered", Some("Description".into()))
        .unwrap();
    assert_eq!(project.display_name, "Registered");
    assert_eq!(project.description.as_deref(), Some("Description"));
    assert_eq!(project.id.as_path(), root.path());
    let definition = octarium_domain::workspace::WorkspaceDefinition {
        id: octarium_domain::workspace::WorkspaceId::new(),
        project_id: project.id,
        checkout: None,
        name: "First workspace".into(),
        session_ids: vec![],
    };
    let stale = octarium_api::ServiceId {
        epoch: service.epoch + 1,
        ..service
    };
    let error = peer
        .control
        .register_workspace_at(&stale, &definition, None)
        .unwrap_err();
    assert!(matches!(
        error,
        super::RemoteError::Operation(error) if error.code == octarium_api::ErrorCode::StaleService
    ));
    assert!(
        peer.control
            .registry_snapshot()
            .unwrap()
            .workspaces
            .is_empty()
    );
    let key = peer
        .control
        .register_workspace_definition(&definition)
        .unwrap();
    assert_eq!(key.backend, backend);
    assert_eq!(key.workspace, definition.id);
}

#[test]
fn typed_project_settings_decode_at_the_ipc_seam_and_preserve_domain_errors() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use octarium_protocol::Outcome;
    use octarium_wire::lifecycle::{
        OPERATION_PROJECT_SETTINGS, WireProjectAgentSettings, WireSettingsSnapshot,
    };

    let root = tempfile::tempdir().unwrap();
    for invalid in [false, true] {
        let (_, artifact) = artifact();
        let project = if invalid {
            std::path::Path::new("relative-project")
        } else {
            root.path()
        };
        let response = WireProjectAgentSettings {
            agents: vec![],
            selected_agent: "pi".into(),
            settings: WireSettingsSnapshot {
                agent: Some("pi".into()),
                project: Some(octarium_wire::ids::WirePath::from_path(project).unwrap()),
                ..WireSettingsSnapshot::default()
            },
        };
        let body = serde_json::to_value(&response).unwrap();
        let reads = Arc::new(AtomicUsize::new(0));
        let observed = reads.clone();
        let peer = ScriptedControl::with_registry(artifact, move |request| {
            if request.name.as_str() != OPERATION_PROJECT_SETTINGS {
                return None;
            }
            match observed.fetch_add(1, Ordering::SeqCst) {
                0 => assert!(request.arguments.get("agent").is_none()),
                1 => assert_eq!(request.arguments["agent"], "pi"),
                _ => panic!("unexpected project settings request"),
            }
            Some(Outcome::Completed { body: body.clone() })
        });
        let raw = peer.control.project_settings(root.path(), None).unwrap();
        let typed = peer
            .control
            .project_settings_snapshot(root.path(), Some("pi".into()));
        if invalid {
            assert_eq!(
                typed.unwrap_err().to_string(),
                raw.to_api().unwrap_err().to_string()
            );
        } else {
            let typed = typed.unwrap();
            assert_eq!(typed.selected_agent, "pi");
            assert_eq!(typed.settings.agent.as_deref(), Some("pi"));
            assert_eq!(typed.settings.project.unwrap().as_path(), root.path());
        }
        assert_eq!(reads.load(Ordering::SeqCst), 2);
    }
}

#[test]
fn typed_control_retains_optional_server_hostname_not_backend_identity() {
    let (backend, artifact) = artifact();
    let peer = ScriptedControl::with_hostname(artifact.clone(), Some("fixture-daemon-host".into()));
    assert_eq!(peer.control.server_hostname(), Some("fixture-daemon-host"));
    assert_eq!(peer.control.daemon_service_id().unwrap().backend, backend);
    let legacy = ScriptedControl::with_hostname(artifact, None);
    assert_eq!(legacy.control.server_hostname(), None);
    assert_eq!(legacy.control.daemon_service_id().unwrap().backend, backend);
}

#[test]
fn hostname_snapshot_tracks_admitted_lane_without_rebinding_original_custody() {
    let (_, artifact) = artifact();
    let original = ScriptedControl::with_hostname(artifact.clone(), Some("original-host".into()));
    let replacement =
        ScriptedControl::with_hostname(artifact.clone(), Some("replacement-host".into()));
    let unknown = ScriptedControl::with_hostname(artifact, None);
    let control = &original.control;
    assert_eq!(
        control.server_hostname_snapshot(),
        Some(Some("original-host".into()))
    );
    {
        let mut lane = control.control_lane.lock().unwrap();
        assert_eq!(
            control.server_hostname_snapshot(),
            None,
            "must never wait for a dial"
        );
        *lane = replacement.control.client().clone();
    }
    assert_eq!(
        control.server_hostname_snapshot(),
        Some(Some("replacement-host".into()))
    );
    assert_eq!(control.server_hostname(), Some("original-host"));
    assert!(std::sync::Arc::ptr_eq(
        control.client(),
        original.control.client()
    ));
    *control.control_lane.lock().unwrap() = unknown.control.client().clone();
    assert_eq!(control.server_hostname_snapshot(), Some(None));
    assert_eq!(control.server_hostname(), Some("original-host"));
}

#[test]
fn typed_control_fetches_opaque_client_import() {
    let (backend, mut artifact) = artifact();
    artifact.bytes = b"not a JSON document".to_vec();
    let peer = ScriptedControl::empty(artifact);
    assert_eq!(
        peer.control.client_import(&backend).unwrap(),
        b"not a JSON document"
    );
    let foreign = octarium_api::BackendId::parse("foreign").unwrap();
    assert!(peer.control.client_import(&foreign).is_err());
}

#[test]
fn typed_control_refuses_invalid_domain_registry_values() {
    let (_, artifact) = artifact();
    let peer = ScriptedControl::new(
        artifact,
        serde_json::json!({
            "projects": [{"id": "relative-forged-project", "display_name": "Invalid"}],
            "workspaces": [],
            "workspace_naming": {},
        }),
    );
    let registry_error = peer
        .control
        .registry()
        .unwrap()
        .to_api()
        .unwrap_err()
        .to_string();
    assert_eq!(
        peer.control.registry_snapshot().unwrap_err().to_string(),
        registry_error
    );
    let project_error = peer
        .control
        .register_project("relative-project", "Invalid", None)
        .unwrap()
        .project
        .to_api()
        .unwrap_err()
        .to_string();
    assert_eq!(
        peer.control
            .register_project_metadata("relative-project", "Invalid", None)
            .unwrap_err()
            .to_string(),
        project_error,
    );
}
