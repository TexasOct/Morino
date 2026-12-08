use std::{
    path::Path,
    thread,
    time::{Duration, Instant},
};

use octarium_api::ErrorCode;
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    catalog::WireWorkspaceDefinition,
    ids::WirePath,
    local_tls::{OPERATION_LOCAL_TLS_SETTINGS, WireLocalTlsSettings, WireLocalTlsStatus},
};

use octarium_client::{ClientControl, RemoteError};
use octarium_service_tests::process::SpawnedDaemon;

fn start(socket: &Path, data: &Path) -> SpawnedDaemon {
    let program = std::env::var_os("OCTARIUM_TEST_DAEMON")
        .expect("run through scripts/test_client_daemon.py -- <test command>");
    SpawnedDaemon::start(program, socket, data, None, "secure-listener", "test").unwrap()
}

fn tls(socket: &Path) -> Result<ClientControl, RemoteError> {
    ClientControl::connect_local_tls(socket, "secure-listener", "test")
}

#[test]
fn secure_listener_is_opt_in_live_and_persists_only_the_choice() {
    let dir = tempfile::Builder::new()
        .prefix("tls-")
        .tempdir_in("/tmp")
        .unwrap();
    let socket = dir.path().join("d.sock");
    let data = dir.path().join("data");
    let daemon = start(&socket, &data);
    let unix = daemon.control();
    let service = unix.daemon_service_id().unwrap();
    assert!(!unix.local_tls_settings(&service, None).unwrap());
    assert!(
        matches!(tls(&socket), Err(RemoteError::Operation(error)) if error.code == ErrorCode::Rejected)
    );

    // Send the stale epoch through the wire to exercise the daemon's fence.
    let mut old_service = service.clone();
    old_service.epoch ^= 1;
    let stale_lane =
        ClientControl::connect_socket(&socket, "secure-listener-stale", "test").unwrap();
    let stale = stale_lane.client().call::<WireLocalTlsStatus>(
        OPERATION_LOCAL_TLS_SETTINGS,
        serde_json::to_value(WireLocalTlsSettings {
            schema: WIRE_SCHEMA_VERSION,
            service: (&old_service).into(),
            enabled: Some(true),
        })
        .unwrap(),
    );
    assert!(matches!(stale, Err(RemoteError::Closed(_))));
    assert_eq!(
        stale_lane.client().invalidation().unwrap().error_code,
        Some(ErrorCode::StaleService),
    );
    assert!(!unix.local_tls_settings(&service, None).unwrap());

    let project = dir.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let project = project.canonicalize().unwrap();
    unix.register_project(&project, "TLS project", None)
        .unwrap();
    let key = unix
        .register_workspace(WireWorkspaceDefinition {
            id: "tls-workspace".into(),
            project: WirePath::from_path(&project).unwrap(),
            checkout: None,
            name: "TLS workspace".into(),
            sessions: vec![],
        })
        .unwrap()
        .workspace
        .to_api()
        .unwrap();

    assert!(unix.local_tls_settings(&service, Some(true)).unwrap());
    let encrypted = tls(&socket).unwrap();
    assert_eq!(encrypted.daemon_service_id().unwrap(), service);
    let workspace = encrypted.open_workspace_key(key.clone()).unwrap();
    assert_eq!(workspace.key(), &key);
    let registry = encrypted.registry_snapshot_at(&service).unwrap();
    assert_eq!(registry.workspaces.len(), 1);
    // Changing host settings or issuing credentials still needs Unix authority.
    assert!(
        matches!(encrypted.local_tls_settings(&service, Some(false)), Err(RemoteError::Operation(error)) if error.code == ErrorCode::Rejected)
    );
    assert!(unix.local_tls_settings(&service, Some(true)).unwrap());
    assert!(
        encrypted.registry_snapshot_at(&service).is_ok(),
        "enabling again does not replace an active listener"
    );
    assert!(!unix.local_tls_settings(&service, Some(false)).unwrap());
    let deadline = Instant::now() + Duration::from_secs(5);
    while encrypted.client().closed_reason().is_none() {
        assert!(Instant::now() < deadline, "disabled TLS lane did not close");
        thread::sleep(Duration::from_millis(10));
    }
    assert!(tls(&socket).is_err());
    assert_eq!(
        unix.registry_snapshot_at(&service)
            .unwrap()
            .workspaces
            .len(),
        1
    );
    drop(workspace);

    assert!(unix.local_tls_settings(&service, Some(true)).unwrap());
    drop(daemon);
    let restored = start(&socket, &data);
    let unix = restored.control();
    let new_service = unix.daemon_service_id().unwrap();
    assert_eq!(new_service.backend, service.backend);
    assert_ne!(new_service.epoch, service.epoch);
    assert!(unix.local_tls_settings(&new_service, None).unwrap());
    assert_eq!(
        tls(&socket).unwrap().daemon_service_id().unwrap(),
        new_service
    );
    assert!(!unix.local_tls_settings(&new_service, Some(false)).unwrap());
    drop(restored);
    let disabled = start(&socket, &data);
    let unix = disabled.control();
    assert!(
        !unix
            .local_tls_settings(&unix.daemon_service_id().unwrap(), None)
            .unwrap()
    );
}
