//! Display metadata follows admitted controls, never workspace mutation authority.
use super::*;
use crate::ipc::fixtures::ScriptedControl;

#[test]
fn superseded_workspace_acquisition_releases_without_indexing_or_publishing() {
    use octarium_ui_workspace::Acquisition;
    use std::sync::atomic::AtomicUsize;

    let mut worker = crate::runtime::tests::session_closing::worker();
    let releases = Arc::new(AtomicUsize::new(0));
    let peer = crate::runtime::tests::files_create::peer(releases.clone(), |_| None);
    let key = crate::runtime::tests::files_create::capture()
        .scope
        .workspace;
    let daemon = peer.control.daemon_service_id().unwrap();
    let Acquisition::Fresh(open) = worker
        .workspace_lanes
        .select(key.clone())
        .from_daemon(daemon, false)
        .unwrap()
    else {
        panic!("first selection requires a fresh lease");
    };
    let directory = tempfile::tempdir().unwrap();
    let binding = crate::async_runtime::block_on(open.acquire(|key| {
        std::future::ready(RemoteWorkspace::acquire_for_test(
            &peer.control,
            key,
            directory.path().to_path_buf(),
        ))
    }))
    .unwrap();
    worker.model.selected = Some(key.clone());
    worker.model.request = 2;
    worker.request.store(2, Ordering::Release);
    worker.model.status = Status::OpeningWorkspace;
    worker
        .task_outcomes
        .lock_or_recover()
        .push_back(TaskOutcome::WorkspaceAcquired {
            selection: SelectionRequest {
                request: 1,
                key: key.clone(),
                hints: Vec::new(),
            },
            started: Instant::now(),
            result: Ok(binding),
        });

    assert!(!worker.drain_task_outcomes());
    assert!(worker.workspace_lanes.try_live(&key).is_none());
    assert!(worker.observation.is_none());
    assert_eq!(worker.model.request, 2);
    assert_eq!(releases.load(Ordering::SeqCst), 1);
}

#[test]
fn supersession_at_commit_retains_the_observation_for_withdrawal_without_revealing_it() {
    let mut worker = crate::runtime::tests::session_closing::worker();
    let releases = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let peer = crate::runtime::tests::files_create::peer(releases.clone(), |_| None);
    let key = crate::runtime::tests::files_create::capture()
        .scope
        .workspace;
    let directory = tempfile::tempdir().unwrap();
    let remote = RemoteWorkspace::acquire_for_test(
        &peer.control,
        key.clone(),
        directory.path().to_path_buf(),
    )
    .unwrap();
    let observation = Observation::subscribe(remote).ok().unwrap();
    let selection = SelectionRequest {
        request: 1,
        key: key.clone(),
        hints: Vec::new(),
    };
    let lease = ObservedLease::validate(
        &observation.workspace,
        &selection,
        &observation.daemon_service,
        &observation.service,
        observation.snapshot(),
    )
    .unwrap_or_else(|_| panic!("fixture observation should validate"));
    let original = Arc::downgrade(&observation.workspace);
    worker.model.selected = Some(key.clone());
    worker.model.request = 1;
    worker.model.status = Status::OpeningWorkspace;
    worker.request.store(2, Ordering::Release);

    worker.commit_workspace_observation(lease, observation, false, selection.hints);

    assert!(worker.workspace_lanes.try_live(&key).is_none());
    let mut retained = worker.observation.take().expect("attached observation");
    assert!(original.ptr_eq(&Arc::downgrade(&retained.workspace)));
    assert!(
        retained.initial_hints.is_none(),
        "cold reveal must not be armed"
    );
    assert_eq!(releases.load(Ordering::SeqCst), 0);
    // The deferred-snapshot path may also race with a newer admission.
    worker.reveal_workspace(&mut retained, Vec::new());
    assert_eq!(worker.model.status, Status::OpeningWorkspace);
}

#[test]
fn hostname_refresh_tracks_replaced_control_and_unknown_without_mutating_authority() {
    let mut worker = crate::runtime::tests::session_closing::worker();
    let backend = octarium_api::BackendId::parse("settings-import").unwrap();
    let artifact = octarium_wire::registry::WireClientImport {
        schema: octarium_wire::WIRE_SCHEMA_VERSION,
        backend: octarium_wire::ids::WireBackendId::from_api(&backend),
        format: octarium_wire::registry::CLIENT_IMPORT_FORMAT.into(),
        bytes: vec![],
    };
    let original = ScriptedControl::with_hostname(artifact.clone(), Some("original-host".into()));
    let replacement =
        ScriptedControl::with_hostname(artifact.clone(), Some("replacement-host".into()));
    let unknown = ScriptedControl::with_hostname(artifact, None);
    worker
        .backend
        .install_test_control(original.control.clone());
    let service = original.control.daemon_service_id().unwrap();
    worker.model.registry_service = Some(service.clone());
    worker.model.status = Status::SelectWorkspace;
    assert!(worker.refresh_server_hostname());
    assert_eq!(
        worker.model.server_hostname.as_deref(),
        Some("original-host")
    );
    assert!(!worker.refresh_server_hostname());
    worker
        .backend
        .install_test_control(replacement.control.clone());
    assert!(worker.refresh_server_hostname());
    assert_eq!(
        worker.model.server_hostname.as_deref(),
        Some("replacement-host")
    );
    worker.backend.install_test_control(unknown.control.clone());
    assert!(worker.refresh_server_hostname());
    assert_eq!(worker.model.server_hostname, None);
    assert!(!worker.refresh_server_hostname());
    assert_eq!(worker.model.registry_service.as_ref(), Some(&service));
    assert_eq!(worker.model.status, Status::SelectWorkspace);
    worker.model.server_hostname = Some("retired-host".into());
    worker.backend.disconnect();
    assert!(worker.refresh_server_hostname());
    assert_eq!(worker.model.server_hostname, None);
}
