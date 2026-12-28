use std::path::{Path, PathBuf};

use morino_domain::workspace::{WorkspaceId, WorkspaceNaming};

use super::*;
use crate::registry::rename::Outcome;

#[derive(Clone)]
struct DummyObs;

impl OriginalObservation for DummyObs {
    async fn inspect(&self) -> Outcome {
        Outcome::Pending
    }
}

struct DummyPrepared;

impl PreparedRename for DummyPrepared {
    type Observation = DummyObs;

    fn observation(&self) -> Self::Observation {
        DummyObs
    }

    async fn execute(self) -> Outcome {
        Outcome::Pending
    }
}

fn test_env() -> RuntimeEnv {
    RuntimeEnv {
        request: Arc::new(AtomicU64::new(1)),
        stop: Arc::new(AtomicBool::new(false)),
        worker_notify: Arc::new(Notify::new()),
        ui_wake: Arc::new(Notify::new()),
        client_directory: PathBuf::new(),
    }
}

#[test]
fn enqueue_and_refuse_all_settles_pending_draft_and_rename() {
    let env = test_env();
    let (handle, mut runtime) =
        WorkspaceRuntime::<DummyObs>::install(&env, WorkspaceWorkers::default());
    let service = ServiceId {
        backend: BackendId::parse("ws-runtime-test").unwrap(),
        epoch: 1,
    };
    let project = ProjectId::from_persisted_path(Path::new("/tmp/ws-proj")).unwrap();
    let workspace = WorkspaceKey {
        backend: service.backend.clone(),
        workspace: WorkspaceId::parse("one").unwrap(),
    };

    let create = handle
        .create_workspace(1, service.clone(), project.clone(), "Title".into(), None)
        .unwrap();
    let draft = handle
        .discover_draft_settings(
            service.backend.clone(),
            service.clone(),
            1,
            project.as_path().to_path_buf(),
            None,
        )
        .unwrap();
    let ticket = handle
        .rename_workspace(
            WorkspaceCapture {
                request: 1,
                service,
                workspace,
                naming: WorkspaceNaming::user(),
            },
            "Renamed".into(),
        )
        .unwrap();

    runtime.refuse_all();

    assert!(create.lock_or_recover().as_ref().unwrap().is_err());
    assert!(draft.lock_or_recover().as_ref().unwrap().result.is_err());
    assert!(matches!(ticket.phase(), Phase::Failed(_)));

    let _ = std::mem::size_of::<DummyPrepared>();
}

#[test]
fn registry_capture_command_supports_connected_secondary_daemon() {
    use crate::snapshot::{
        DaemonEndpointSummary, DaemonRow, MemberFeedState, ProjectRow, WorkspaceRow,
    };
    use morino_api::snapshots::RegistryVersion;

    let primary_backend = BackendId::parse("primary").unwrap();
    let remote_backend = BackendId::parse("remote").unwrap();
    let primary_service = ServiceId {
        backend: primary_backend.clone(),
        epoch: 1,
    };
    let remote_service = ServiceId {
        backend: remote_backend.clone(),
        epoch: 2,
    };
    let project = ProjectId::from_persisted_path(Path::new("/home/u/repo")).unwrap();
    let ws_key = WorkspaceKey {
        backend: remote_backend.clone(),
        workspace: WorkspaceId::parse("ws-remote").unwrap(),
    };
    let version = RegistryVersion {
        generation: "g2".into(),
        revision: 3,
    };
    let naming = WorkspaceNaming::user();

    let mut snap = Snapshot::connecting(5);
    snap.connected = true;
    snap.registry_request = Some(5);
    snap.registry_service = Some(primary_service);
    snap.daemons = vec![DaemonRow {
        key: "remote-1".to_owned(),
        id: None,
        label: "fedora-texas".to_owned(),
        primary: false,
        endpoint: DaemonEndpointSummary::Remote {
            host: "10.0.0.2".to_owned(),
            port: 7777,
        },
        service: Some(remote_service.clone()),
        hostname: Some("fedora-texas".to_owned()),
        verified_backend: Some(remote_backend),
        connecting: false,
        connected: true,
        connect_supported: true,
        can_manage_host: true,
        can_manage_pairing: true,
        member_feed: MemberFeedState::Live,
        link_health: None,
        reconnect: Default::default(),
        error: None,
        color: None,
        app_version: None,
        install_mode: None,
        can_upgrade: false,
        update_channel: None,
        upstream_auth_endpoint_id: None,
        upstream_auth_label: None,
        upstream_auth_url: None,
        registry_version: Some(version.clone()),
        projects: vec![ProjectRow {
            id: project.clone(),
            title: "RemoteApp".to_owned(),
            archived: false,
            version: Some(version.clone()),
        }],
        workspaces: vec![WorkspaceRow {
            key: ws_key.clone(),
            title: "Old".to_owned(),
            project: "RemoteApp".to_owned(),
            project_id: project.clone(),
            checkout: None,
            naming: Some(naming.clone()),
        }],
    }];

    let ws_cmd = RegistryCapture::Workspace(WorkspaceCapture {
        request: 5,
        service: remote_service.clone(),
        workspace: ws_key,
        naming,
    })
    .command(&snap, "New");
    assert!(
        ws_cmd.is_ok(),
        "secondary workspace rename must succeed: {ws_cmd:?}"
    );

    let proj_cmd = RegistryCapture::Project(ProjectCapture {
        request: 5,
        service: remote_service,
        project,
        title: "RemoteApp".to_owned(),
        version,
    })
    .command(&snap, "RenamedApp");
    assert!(
        proj_cmd.is_ok(),
        "secondary project rename must succeed: {proj_cmd:?}"
    );
}
