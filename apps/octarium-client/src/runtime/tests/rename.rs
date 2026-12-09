//! Captured rename receipts, not optimistic labels or current selection.
use std::collections::HashMap;

use octarium_api::{BackendError, ErrorCode, snapshots::RegistrySnapshot};
use octarium_domain::workspace::{
    ProjectId, WorkspaceDefinition, WorkspaceId, WorkspaceNameProvenance, WorkspaceNaming,
};
use octarium_protocol::{OperationRequest, Outcome};
use octarium_ui_sessions::{
    controller::naming::SessionCapture, reading::row::SessionRow, runtime::SessionsHandle,
    window::tab::SessionTabSnapshot,
};
use octarium_wire::{
    catalog::{
        OPERATION_WORKSPACE_ACQUIRE, OPERATION_WORKSPACE_RELEASE, WireCommandResult,
        WireRegistryCommandRequest, WireRegistrySnapshot, WireRetired, WireWorkspacePoll,
    },
    lifecycle::{
        OPERATION_PERMISSION_ACQUIRE, OPERATION_PERMISSION_RELEASE, OPERATION_RECOVERY_ACQUIRE,
        OPERATION_RECOVERY_RELEASE, OPERATION_SUBSCRIBE, OPERATION_UNSUBSCRIBE,
        WirePermissionGrant, WirePermissionReleased, WireRecoveryGrant, WireRecoveryReleased,
        WireSubscribeReply, WireSubscribeResult, WireSubscriptionSnapshot, WireUnsubscribed,
    },
    registry::WireClientImport,
};

use octarium_ui_window::window::rename::RenamePhase as Phase;
use octarium_ui_workspace::{
    registry::rename::{self as registry_rename, Capture as _},
    runtime::rename::{
        NameError, ProjectCapture, RegistryCapture, RenameTicket, WorkspaceCapture as Capture,
        queue_rename, validate_name,
    },
    snapshot::WorkspaceRow,
};

use super::super::*;
use crate::{
    ipc::{RegistryCommandObservation, fixtures::ScriptedControl},
    runtime::{Connection, Snapshot, Worker, WorkspaceHandle, WorkspaceRuntime},
};
use octarium_ui_workspace::registry::rename::Outcome as RegistryCommandOutcome;
use std::{
    sync::{Arc, Mutex, atomic::Ordering, mpsc},
    thread,
    time::{Duration, Instant},
};

#[derive(Clone)]
struct Ticket(RenameTicket<RegistryCommandObservation>);

impl Ticket {
    fn phase(&self) -> Phase {
        match self.0.phase() {
            registry_rename::Phase::Pending => Phase::Pending,
            registry_rename::Phase::Completed => Phase::Completed,
            registry_rename::Phase::Failed(reason) => Phase::Failed(reason),
            registry_rename::Phase::Unknown(reason) => Phase::Unknown(reason),
        }
    }

    fn check(&self) -> Result<(), String> {
        crate::async_runtime::spawn(self.0.check_future()?);
        Ok(())
    }
}

fn begin_workspace_rename(worker: &mut Worker, capture: Capture, name: String) -> Ticket {
    let (queued, ticket) = queue_rename(RegistryCapture::Workspace(capture), name);
    let mut rt = worker.workspace_runtime.take().unwrap();
    rt.begin_rename(queued, worker);
    worker.workspace_runtime = Some(rt);
    Ticket(ticket)
}

fn poll_workspace_rename(worker: &mut Worker) -> bool {
    let mut rt = worker.workspace_runtime.take().unwrap();
    let changed = rt.poll_renames(worker);
    worker.workspace_runtime = Some(rt);
    changed
}

mod backends;

pub(crate) fn model() -> (Snapshot, Capture) {
    let service = ServiceId {
        backend: octarium_api::BackendId::parse("settings-import").unwrap(),
        epoch: 7,
    };
    let workspace = WorkspaceKey {
        backend: service.backend.clone(),
        workspace: WorkspaceId::parse("captured").unwrap(),
    };
    let naming = WorkspaceNaming {
        revision: 3,
        ..WorkspaceNaming::legacy_preserved()
    };
    let capture = Capture {
        request: 1,
        service: service.clone(),
        workspace: workspace.clone(),
        naming: naming.clone(),
    };
    let mut model = Snapshot::connecting(1);
    model.connected = true;
    model.registry_service = Some(service);
    model.registry_request = Some(1);
    model.workspaces = vec![WorkspaceRow {
        key: workspace,
        title: "Old name".into(),
        project: "Project".into(),
        checkout: None,
        project_id: ProjectId::from_persisted_path(std::path::Path::new("/rename-fixture"))
            .unwrap(),
        naming: Some(naming),
    }];
    (model, capture)
}

pub(crate) fn peer(
    operations: impl Fn(&OperationRequest) -> Option<Outcome> + Send + 'static,
) -> ScriptedControl {
    ScriptedControl::with_registry(
        WireClientImport {
            schema: octarium_wire::WIRE_SCHEMA_VERSION,
            backend: octarium_wire::ids::WireBackendId {
                value: "settings-import".into(),
            },
            format: octarium_wire::registry::CLIENT_IMPORT_FORMAT.into(),
            bytes: vec![],
        },
        operations,
    )
}

fn registry(workspace: &WorkspaceKey) -> WireRegistrySnapshot {
    let definition = WorkspaceDefinition {
        id: workspace.workspace.clone(),
        project_id: ProjectId::from_persisted_path(std::path::Path::new("/captured-project"))
            .unwrap(),
        checkout: None,
        name: "Captured".into(),
        session_ids: vec![],
    };
    WireRegistrySnapshot::from(&RegistrySnapshot {
        workspaces: vec![definition.clone()],
        workspace_naming: [(definition.id, WorkspaceNaming::legacy_preserved())].into(),
        ..Default::default()
    })
}

fn completed(value: impl serde::Serialize) -> Outcome {
    Outcome::Completed {
        body: serde_json::to_value(value).unwrap(),
    }
}

/// Acquire/subscribe a session-visible workspace at the captured daemon epoch.
/// Registry-only rename tests use `peer`; session lanes need this real lease.
pub(crate) fn session_peer(
    operations: impl Fn(&OperationRequest) -> Option<Outcome> + Send + 'static,
) -> ScriptedControl {
    let workspace = model().1.workspace;
    let wire_workspace = octarium_wire::ids::WireWorkspaceKey::from(&workspace);
    let wire_service = octarium_wire::ids::WireServiceId::from(&ServiceId {
        backend: workspace.backend.clone(),
        epoch: 7,
    });
    ScriptedControl::with_registry(
        WireClientImport {
            schema: octarium_wire::WIRE_SCHEMA_VERSION,
            backend: octarium_wire::ids::WireBackendId {
                value: workspace.backend.as_str().into(),
            },
            format: octarium_wire::registry::CLIENT_IMPORT_FORMAT.into(),
            bytes: vec![],
        },
        move |request| {
            if let Some(outcome) = operations(request) {
                return Some(outcome);
            }
            match request.name.as_str() {
                OPERATION_WORKSPACE_ACQUIRE => Some(completed(WireWorkspacePoll::Ready {
                    ticket: 1,
                    service: wire_service.clone(),
                    workspace: wire_workspace.clone(),
                })),
                OPERATION_SUBSCRIBE => {
                    let subscription = request.arguments["subscription"].as_u64()?;
                    Some(completed(WireSubscribeReply {
                        subscription,
                        result: WireSubscribeResult::Snapshot {
                            snapshot: Box::new(WireSubscriptionSnapshot {
                                subscription,
                                workspace: wire_workspace.clone(),
                                service: wire_service.clone(),
                                revision: 1,
                                registry: registry(&workspace),
                                terminal_agents: vec![],
                                queue_recoveries: vec![],
                                sessions: vec![],
                            }),
                        },
                    }))
                }
                OPERATION_UNSUBSCRIBE => Some(completed(WireUnsubscribed {
                    subscription: request.arguments["subscription"].as_u64()?,
                    removed: true,
                })),
                OPERATION_PERMISSION_ACQUIRE => Some(completed(WirePermissionGrant {
                    grant: 9,
                    workspace: wire_workspace.clone(),
                })),
                OPERATION_PERMISSION_RELEASE => Some(completed(WirePermissionReleased {
                    grant: request.arguments["grant"].as_u64()?,
                })),
                OPERATION_RECOVERY_ACQUIRE => Some(completed(WireRecoveryGrant {
                    grant: 10,
                    workspace: wire_workspace.clone(),
                })),
                OPERATION_RECOVERY_RELEASE => Some(completed(WireRecoveryReleased {
                    grant: request.arguments["grant"].as_u64()?,
                })),
                OPERATION_WORKSPACE_RELEASE => Some(completed(WireRetired {
                    workspace: wire_workspace.clone(),
                })),
                _ => None,
            }
        },
    )
}

/// Match the registry authority a real successful control bootstrap installs.
fn install_registry_control(worker: &mut Worker, control: ClientControl) {
    let service = control.daemon_service_id().unwrap();
    worker.daemons.set_primary_connected(
        service,
        &RegistrySnapshot {
            version: worker.model.registry_version.clone(),
            ..Default::default()
        },
        None,
    );
    worker.backend.install_test_control(control);
}

pub(crate) struct Harness {
    worker: Worker,
    connection: Option<Connection>,
    sessions: SessionsHandle,
    _directory: Option<tempfile::TempDir>,
}
impl Harness {
    pub(crate) fn new(control: ClientControl) -> Self {
        let mut worker = crate::runtime::tests::session_closing::worker();
        worker.model = model().0;
        install_registry_control(&mut worker, control);
        let (panes, inbox) = mpsc::sync_channel(16);
        worker.pane_intents = inbox;
        let worker_notify = Arc::new(tokio::sync::Notify::new());
        let ui_wake = worker.latest.lock().unwrap().model_wake.clone();
        worker.ui_wake = ui_wake.clone();
        let env = octarium_ui_runtime::feature::RuntimeEnv {
            request: worker.request.clone(),
            stop: worker.stop.clone(),
            worker_notify: worker_notify.clone(),
            ui_wake,
            client_directory: std::path::PathBuf::new(),
        };
        let mut handles = octarium_ui_runtime::feature::FeatureHandles::default();
        let mut features = octarium_ui_runtime::feature::FeatureRegistry::default();
        octarium_ui_sessions::runtime::install::<RemoteWorkspace>(
            &env,
            &mut handles,
            &mut features,
            crate::async_runtime::runtime().clone(),
            None,
        );
        let (ws_handle, ws_runtime) = WorkspaceRuntime::install(&env, features);
        handles.insert(ws_handle);
        worker.workspace_runtime = Some(ws_runtime);
        let sessions = handles
            .get::<SessionsHandle>()
            .expect("sessions feature installed")
            .clone();
        let connection = Connection {
            prewarm_window_ready: Arc::default(),
            worker_notify,
            actions: worker.actions.clone(),
            latest: worker.latest.clone(),
            request: worker.request.clone(),
            stop: worker.stop.clone(),
            presentation: worker.presentation.clone(),
            locale: worker.locale.clone(),
            panes,
            features: Arc::new(handles),
            registry_refreshes: Default::default(),
            projects: mpsc::sync_channel(1).0,
            workspace_lanes: worker.workspace_lanes.clone(),
        };
        Self {
            worker,
            connection: Some(connection),
            sessions,
            _directory: None,
        }
    }
    /// Attach the real acquired lane used by session commands. The scripted
    /// peer must answer acquire/subscribe and the command operation.
    pub(crate) fn install_session_observation(&mut self) {
        let directory = tempfile::tempdir().unwrap();
        let remote = RemoteWorkspace::acquire_for_test(
            self.worker.backend.control().unwrap(),
            model().1.workspace,
            directory.path().to_path_buf(),
        )
        .unwrap();
        let observation = match Observation::subscribe(remote) {
            Ok(observation) => observation,
            Err(error) => panic!("session observation subscription failed: {}", error.detail),
        };
        let fixture = session_model();
        let owner: Arc<dyn std::any::Any + Send + Sync> = observation.workspace.clone();
        let attachment = octarium_ui_runtime::scope::ScopeAttachment {
            request: fixture.snapshot.request,
            incarnation: 1,
            service: &observation.service,
            daemon_service: &observation.daemon_service,
            workspace: observation.workspace.key(),
            root: observation.workspace.workspace_root(),
            requests: observation.workspace.requests(),
            owner: &owner,
            store: None,
            reconnecting: false,
            hints: &(),
            map_request_error: crate::ipc::backend::map_request_error,
        };
        self.worker.with_workspace_runtime(|worker, ws| {
            let mut ctx = octarium_ui_runtime::feature::PollContext {
                now: Instant::now(),
                stopping: false,
                active_request: fixture.snapshot.request,
                current_request: &worker.request,
                scope_healthy: true,
                tasks: &mut worker.tasks,
                ui_wake: &worker.ui_wake,
            };
            ws.features_mut()
                .notify_scope_attached(&attachment, &mut ctx)
                .unwrap();
        });
        self.sessions.seed_sessions_for_test(
            octarium_ui_runtime::scope::ScopeStamp {
                request: fixture.snapshot.request,
                service: fixture.snapshot.service.clone(),
                workspace: fixture.snapshot.selected.clone(),
            },
            fixture.sessions,
        );
        self.worker.observation = Some(observation);
        self.worker.model = fixture.snapshot;
        self.worker.poll_features();
        self._directory = Some(directory);
    }
    pub(crate) fn detach(&mut self) -> Connection {
        self.connection.take().unwrap()
    }
    pub(crate) fn pump(&mut self) {
        self.worker.pane_commands();
        let mut rt = self.worker.workspace_runtime.take().unwrap();
        rt.drain(&mut self.worker);
        rt.poll_renames(&mut self.worker);
        self.worker.workspace_runtime = Some(rt);
        self.worker.poll_features();
    }
}

fn receipt(capture: &Capture) -> CommandResult {
    CommandResult::WorkspaceRenamed {
        workspace: capture.workspace.clone(),
        name: "New name".into(),
        naming: WorkspaceNaming {
            revision: 4,
            ..WorkspaceNaming::user()
        },
        revision: 29,
    }
}
#[test]
fn project_rename_readback_reuses_only_a_projection_covering_the_receipt() {
    for (projected_revision, projected_name, foreign_projection, expected_reads) in [
        (3, "Old project", false, 1),
        (4, "Old project", false, 1),
        (4, "New project", false, 0),
        (5, "Renamed again", false, 0),
        (4, "New project", true, 1),
    ] {
        use std::sync::atomic::AtomicUsize;

        let reads = Arc::new(AtomicUsize::new(0));
        let counter = reads.clone();
        let peer = peer(move |request| {
            if request.name.as_str() == octarium_wire::lifecycle::OPERATION_REGISTRY_SNAPSHOT {
                counter.fetch_add(1, Ordering::Relaxed);
            }
            None
        });
        let mut harness = Harness::new(peer.control.clone());
        let (_, scope) = model();
        if foreign_projection {
            harness.worker.model.registry_service = Some(ServiceId {
                epoch: scope.service.epoch + 1,
                ..scope.service.clone()
            });
            assert!(
                harness
                    .worker
                    .current_registry(scope.request, &scope.service)
            );
        }
        let project =
            ProjectId::from_persisted_path(std::path::Path::new("/rename-fixture")).unwrap();
        let version = octarium_api::snapshots::RegistryVersion {
            generation: "registry-1".into(),
            revision: 3,
        };
        let capture = ProjectCapture {
            request: scope.request,
            service: scope.service.clone(),
            project: project.clone(),
            title: "Old project".into(),
            version: version.clone(),
        };
        harness.worker.model.projects.push(snapshot::ProjectRow {
            id: project.clone(),
            title: projected_name.into(),
            archived: false,
            version: Some(octarium_api::snapshots::RegistryVersion {
                revision: projected_revision,
                ..version.clone()
            }),
        });
        let (ticket, delivery) = scripted_rename(
            &mut harness.worker,
            RegistryCapture::Project(capture),
            "New project",
        );
        complete(
            delivery,
            RegistryCommandOutcome::Completed(Box::new(CommandResult::ProjectRenamed {
                backend: scope.service.backend.clone(),
                project,
                generation: version.generation,
                revision: 4,
                name: "New project".into(),
            })),
        );
        harness.pump();
        assert_eq!(ticket.phase(), Phase::Completed);
        assert_eq!(
            reads.load(Ordering::Relaxed),
            expected_reads,
            "revision {projected_revision}, {projected_name}, foreign={foreign_projection}"
        );
    }
}

#[test]
fn duplicate_draft_registry_refreshes_share_one_read_and_can_retry_after_busy() {
    use std::sync::atomic::AtomicUsize;

    let reads = Arc::new(AtomicUsize::new(0));
    let counter = reads.clone();
    let peer = peer(move |request| {
        if request.name.as_str() == octarium_wire::lifecycle::OPERATION_REGISTRY_SNAPSHOT
            && counter.fetch_add(1, Ordering::Relaxed) == 0
        {
            return Some(Outcome::Failed {
                error: octarium_protocol::ErrorBody::new("busy", "workspace registry contended"),
            });
        }
        None
    });
    let mut harness = Harness::new(peer.control.clone());
    let connection = harness.detach();
    let (_, scope) = model();
    let operation = octarium_api::workspace::drafts::WorkspaceProvisioningId::generate().unwrap();
    for _ in 0..8 {
        connection.refresh_draft_registry(scope.request, scope.service.clone(), operation.clone());
    }
    harness.pump();
    assert_eq!(reads.load(Ordering::Relaxed), 1);
    assert_eq!(harness.worker.model.workspaces[0].title, "Old name");
    connection.refresh_draft_registry(scope.request, scope.service, operation);
    harness.pump();
    assert_eq!(reads.load(Ordering::Relaxed), 2);
}

#[test]
fn separate_provisioning_operations_do_not_share_an_older_refresh() {
    use std::sync::atomic::AtomicUsize;

    let reads = Arc::new(AtomicUsize::new(0));
    let counter = reads.clone();
    let peer = peer(move |request| {
        if request.name.as_str() == octarium_wire::lifecycle::OPERATION_REGISTRY_SNAPSHOT {
            counter.fetch_add(1, Ordering::Relaxed);
        }
        None
    });
    let mut harness = Harness::new(peer.control.clone());
    let connection = harness.detach();
    let (_, scope) = model();
    for _ in 0..2 {
        let operation =
            octarium_api::workspace::drafts::WorkspaceProvisioningId::generate().unwrap();
        connection.refresh_draft_registry(scope.request, scope.service.clone(), operation);
    }
    harness.pump();
    assert_eq!(reads.load(Ordering::Relaxed), 2);
}

#[test]
fn registry_refresh_does_not_publish_after_navigation_or_over_a_newer_revision() {
    for navigate in [false, true] {
        let navigation = Arc::new(AtomicU64::new(1));
        let requests = navigation.clone();
        let reads = Arc::new(AtomicU64::new(0));
        let observe_reads = reads.clone();
        let (_, scope) = model();
        let mut incoming = registry(&scope.workspace).to_api().unwrap();
        incoming.version = Some(octarium_api::snapshots::RegistryVersion {
            generation: "registry-1".into(),
            revision: if navigate { 6 } else { 4 },
        });
        let peer = peer(move |request| {
            if request.name.as_str() != octarium_wire::lifecycle::OPERATION_REGISTRY_SNAPSHOT {
                return None;
            }
            observe_reads.fetch_add(1, Ordering::Relaxed);
            if navigate {
                requests.store(2, Ordering::Release);
            }
            Some(completed(WireRegistrySnapshot::from(&incoming)))
        });
        let mut harness = Harness::new(peer.control.clone());
        harness.worker.request = navigation;
        harness.worker.model.registry_version = Some(octarium_api::snapshots::RegistryVersion {
            generation: "registry-1".into(),
            revision: 5,
        });
        install_registry_control(&mut harness.worker, peer.control.clone());
        harness
            .worker
            .refresh_registry(scope.request, &scope.service);
        assert_eq!(reads.load(Ordering::Relaxed), 1);
        assert_eq!(harness.worker.model.workspaces[0].title, "Old name");
        assert_eq!(
            harness
                .worker
                .model
                .registry_version
                .as_ref()
                .unwrap()
                .revision,
            5
        );
    }
}

struct ScriptedRename {
    observation: RegistryCommandObservation,
    result: tokio::sync::oneshot::Receiver<RegistryCommandOutcome>,
}

impl registry_rename::PreparedRename for ScriptedRename {
    type Observation = RegistryCommandObservation;

    fn observation(&self) -> Self::Observation {
        self.observation.clone()
    }

    async fn execute(self) -> RegistryCommandOutcome {
        self.result.await.expect("fixture delivers the receipt")
    }
}

struct Delivery {
    result: tokio::sync::oneshot::Sender<RegistryCommandOutcome>,
    task: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>,
    _peer: ScriptedControl,
}

fn scripted_rename(
    worker: &mut Worker,
    capture: RegistryCapture,
    name: &str,
) -> (Ticket, Delivery) {
    let original = peer(|_| None);
    let (_, fixture) = model();
    let observation = original
        .control
        .prepare_registry_command(
            &fixture.service,
            &Command::RenameWorkspace {
                workspace: fixture.workspace,
                expected_revision: fixture.naming.revision,
                name: "New name".into(),
            },
        )
        .unwrap()
        .observation();
    let request = capture.scope().0;
    let (queued, ticket) = queue_rename(capture, name.into());
    let (sender, result) = tokio::sync::oneshot::channel();
    let task = worker
        .workspace_runtime
        .as_mut()
        .unwrap()
        .begin_rename_with(
            queued,
            || false,
            || request,
            |_, _| {
                Ok(ScriptedRename {
                    observation,
                    result,
                })
            },
        )
        .unwrap();
    (
        Ticket(ticket),
        Delivery {
            result: sender,
            task,
            _peer: original,
        },
    )
}

fn pending() -> (Worker, Ticket, Capture, Delivery) {
    let (model, capture) = model();
    let mut worker = crate::runtime::tests::session_closing::worker();
    worker.model = model;
    let (ticket, delivery) = scripted_rename(
        &mut worker,
        RegistryCapture::Workspace(capture.clone()),
        "New name",
    );
    (worker, ticket, capture, delivery)
}

fn complete(delivery: Delivery, outcome: RegistryCommandOutcome) {
    delivery.result.send(outcome).unwrap();
    crate::async_runtime::block_on(delivery.task);
}
fn until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !ready() {
        assert!(Instant::now() < deadline, "rename fixture timed out");
        thread::sleep(Duration::from_millis(3));
    }
}

#[test]
fn exact_receipt_updates_only_the_captured_row_without_selection_or_older_rollback() {
    let (mut worker, ticket, capture, delivery) = pending();
    let other = WorkspaceKey {
        workspace: WorkspaceId::parse("selected-other").unwrap(),
        ..capture.workspace.clone()
    };
    worker.model.selected = Some(other.clone());
    complete(
        delivery,
        RegistryCommandOutcome::Completed(Box::new(receipt(&capture))),
    );
    assert!(poll_workspace_rename(&mut worker));
    assert_eq!(ticket.phase(), Phase::Completed);
    assert!(
        worker
            .workspace_runtime
            .as_ref()
            .unwrap()
            .unresolved()
            .next()
            .is_none()
    );
    assert_eq!(worker.model.workspaces[0].title, "New name");
    assert_eq!(worker.model.selected, Some(other));
    assert!(!poll_workspace_rename(&mut worker));
    for replaced_service in [false, true] {
        let (mut worker, ticket, capture, delivery) = pending();
        worker.model.workspaces[0].title = "Newer name".into();
        worker.model.workspaces[0].naming.as_mut().unwrap().revision = 5;
        if replaced_service {
            worker.model.registry_service.as_mut().unwrap().epoch += 1;
        }
        complete(
            delivery,
            RegistryCommandOutcome::Completed(Box::new(receipt(&capture))),
        );
        poll_workspace_rename(&mut worker);
        assert_eq!(worker.model.workspaces[0].title, "Newer name");
        assert_eq!(
            ticket.phase(),
            Phase::Completed,
            "original success remains known across navigation"
        );
    }
}

#[test]
fn mismatched_or_ambiguous_receipts_keep_custody_without_changing_the_name() {
    for kind in 0..8 {
        let (mut worker, ticket, capture, delivery) = pending();
        let mut result = receipt(&capture);
        let CommandResult::WorkspaceRenamed {
            workspace,
            name,
            naming,
            revision,
        } = &mut result
        else {
            unreachable!()
        };
        match kind {
            0 => workspace.workspace = WorkspaceId::parse("other").unwrap(),
            1 => *name = "Another name".into(),
            2 => naming.revision = 5,
            3 => naming.provenance = WorkspaceNameProvenance::LegacyPreserved,
            4 => naming.auto_name_settled = false,
            5 => *revision = 3,
            _ => {}
        }
        let outcome = match kind {
            6 => RegistryCommandOutcome::Pending,
            7 => RegistryCommandOutcome::Unknown("lost reply".into()),
            _ => RegistryCommandOutcome::Completed(Box::new(result)),
        };
        complete(delivery, outcome);
        poll_workspace_rename(&mut worker);
        assert!(matches!(ticket.phase(), Phase::Unknown(_)));
        assert!(
            worker
                .workspace_runtime
                .as_ref()
                .unwrap()
                .unresolved()
                .next()
                .is_some()
        );
        assert_eq!(worker.model.workspaces[0].title, "Old name");
        let second = begin_workspace_rename(&mut worker, capture, "Third name".into());
        assert!(matches!(second.phase(), Phase::Failed(_)));
        assert!(
            worker
                .workspace_runtime
                .as_ref()
                .unwrap()
                .unresolved()
                .next()
                .is_some()
        );
    }
    let (mut worker, ticket, _, delivery) = pending();
    complete(
        delivery,
        RegistryCommandOutcome::Failed(BackendError::new(ErrorCode::StaleRevision, "name changed")),
    );
    poll_workspace_rename(&mut worker);
    assert!(matches!(ticket.phase(), Phase::Failed(_)));
    assert!(
        worker
            .workspace_runtime
            .as_ref()
            .unwrap()
            .unresolved()
            .next()
            .is_none()
    );
    assert_eq!(worker.model.workspaces[0].title, "Old name");
}

#[test]
fn stale_capture_and_ambiguous_identity_are_refused_before_any_rpc() {
    for kind in 0..5 {
        let calls = Arc::new(Mutex::new(0));
        let captured = calls.clone();
        let peer = peer(move |request| {
            if request.name.as_str() == octarium_wire::catalog::OPERATION_REGISTRY_COMMAND {
                *captured.lock().unwrap() += 1;
            }
            None
        });
        let mut h = Harness::new(peer.control.clone());
        let mut capture = model().1;
        match kind {
            0 => capture.request += 1,
            1 => capture.service.epoch += 1,
            2 => capture.naming.revision += 1,
            3 => h
                .worker
                .model
                .workspaces
                .push(h.worker.model.workspaces[0].clone()),
            4 => h.worker.model.connected = false,
            _ => unreachable!(),
        }
        let ticket = begin_workspace_rename(&mut h.worker, capture, "New name".into());
        assert!(matches!(ticket.phase(), Phase::Failed(_)));
        assert!(
            h.worker
                .workspace_runtime
                .as_ref()
                .unwrap()
                .unresolved()
                .next()
                .is_none()
        );
        assert_eq!(*calls.lock().unwrap(), 0);
    }
}

#[test]
fn original_execution_is_nonblocking_and_selection_changes_never_retarget_it() {
    let (entered, arrived) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let released = Mutex::new(released);
    let calls = Arc::new(Mutex::new(Vec::new()));
    let captured = calls.clone();
    let expected = model().1;
    let result = WireCommandResult::try_from(&receipt(&expected)).unwrap();
    let peer = peer(move |request| {
        if request.name.as_str() != octarium_wire::catalog::OPERATION_REGISTRY_COMMAND {
            return None;
        }
        let request: WireRegistryCommandRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        captured
            .lock()
            .unwrap()
            .push(Command::try_from(request.command).unwrap());
        entered.send(()).unwrap();
        released.lock().unwrap().recv().unwrap();
        Some(Outcome::Completed {
            body: serde_json::to_value(&result).unwrap(),
        })
    });
    let mut h = Harness::new(peer.control.clone());
    let ticket = Ticket(
        h.connection
            .as_ref()
            .unwrap()
            .feature::<WorkspaceHandle>()
            .unwrap()
            .rename_workspace(expected.clone(), "New name".into())
            .unwrap(),
    );
    h.pump();
    arrived.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(ticket.phase(), Phase::Pending);
    assert_eq!(h.worker.model.workspaces[0].title, "Old name");
    h.worker.model.selected = None;
    h.worker.model.request = 2;
    h.worker.request.store(2, Ordering::Release);
    release.send(()).unwrap();
    until(|| {
        h.pump();
        ticket.phase() == Phase::Completed
    });
    assert_eq!(h.worker.model.selected, None);
    assert_eq!(h.worker.model.workspaces[0].title, "New name");
    let commands = calls.lock().unwrap();
    assert_eq!(commands.len(), 1);
    assert!(
        matches!(&commands[0], Command::RenameWorkspace { workspace, expected_revision: 3, name } if workspace == &expected.workspace && name == "New name")
    );
}

#[test]
fn validation_distinguishes_project_collision_from_invalid_text() {
    let (mut model, capture) = model();
    for invalid in [
        "",
        " ",
        " leading",
        "trailing ",
        "line\nbreak",
        &"界".repeat(86),
    ] {
        assert_eq!(
            validate_name(&model.workspaces, &capture.workspace, invalid),
            Err(NameError::Invalid)
        );
    }
    assert!(validate_name(&model.workspaces, &capture.workspace, &"界".repeat(85)).is_ok());
    let mut other = model.workspaces[0].clone();
    other.key.workspace = WorkspaceId::parse("other").unwrap();
    other.title = "Duplicate".into();
    model.workspaces.push(other);
    assert_eq!(
        validate_name(&model.workspaces, &capture.workspace, "duplicate"),
        Err(NameError::Duplicate)
    );
    assert!(validate_name(&model.workspaces, &capture.workspace, "Old name").is_ok());
    model.workspaces[1].project_id =
        ProjectId::from_persisted_path(std::path::Path::new("/other-project")).unwrap();
    assert!(validate_name(&model.workspaces, &capture.workspace, "duplicate").is_ok());
}

pub(crate) struct SessionModelFixture {
    pub(crate) snapshot: Snapshot,
    pub(crate) sessions: Vec<SessionRow>,
    pub(crate) session_tabs: HashMap<SessionKey, SessionTabSnapshot>,
    pub(crate) capture: SessionCapture,
}

pub(crate) fn session_model() -> SessionModelFixture {
    let (mut snapshot, capture) = model();
    snapshot.service = Some(capture.service.clone());
    snapshot.selected = Some(capture.workspace.clone());
    let key = SessionKey {
        workspace: capture.workspace.clone(),
        session: octarium_domain::SessionId::new("session-a"),
    };
    let sessions = vec![SessionRow::from_record(
        octarium_ui_sessions::reading::row::RowRecord {
            reading_namespace: 0,
            key: key.clone(),
            title: "Session A".into(),
            state: octarium_domain::RuntimeState::Running,
            revision: 1,
            generation: Some(1),
            incarnation: Some(1),
            transcript: Default::default(),
            composer: Default::default(),
            completion: Default::default(),
            agent: Default::default(),
            session_settings: Default::default(),
            subagents: Default::default(),
            stop: Default::default(),
            queue: Default::default(),
            recovery_status: String::new(),
            permissions: Vec::new(),
            permission_timeout: None,
            history_error: None,
        },
    )];
    let mut session_tabs = HashMap::new();
    session_tabs.insert(
        key.clone(),
        SessionTabSnapshot {
            settings_agent: Some("pi".into()),
            ..SessionTabSnapshot::default()
        },
    );
    let capture = SessionCapture {
        request: capture.request,
        service: capture.service,
        session: key,
        opening_incarnation: 1,
    };
    SessionModelFixture {
        snapshot,
        sessions,
        session_tabs,
        capture,
    }
}

#[test]
fn session_capture_requires_original_observation_but_not_an_agent() {
    let mut fixture = session_model();
    let scope = fixture
        .snapshot
        .service
        .as_ref()
        .zip(fixture.snapshot.selected.as_ref())
        .filter(|_| fixture.snapshot.connected);
    let capture = fixture.capture.clone();
    assert!(capture.current(fixture.snapshot.request, scope, &fixture.sessions));
    fixture
        .session_tabs
        .get_mut(&capture.session)
        .unwrap()
        .settings_agent = Some("codex-acp".into());
    assert!(capture.current(fixture.snapshot.request, scope, &fixture.sessions));
    fixture.session_tabs.remove(&capture.session);
    assert!(capture.current(fixture.snapshot.request, scope, &fixture.sessions));

    let mut stale_request = capture.clone();
    stale_request.request += 1;
    assert!(!stale_request.current(fixture.snapshot.request, scope, &fixture.sessions));
    let mut stale_service = capture.clone();
    stale_service.service.epoch += 1;
    assert!(!stale_service.current(fixture.snapshot.request, scope, &fixture.sessions));
    let mut stale_incarnation = capture.clone();
    stale_incarnation.opening_incarnation += 1;
    assert!(!stale_incarnation.current(fixture.snapshot.request, scope, &fixture.sessions));
    let wrong_backend = {
        let mut capture = capture.clone();
        capture.session.workspace.backend = octarium_api::BackendId::parse("other").unwrap();
        capture
    };
    assert!(!wrong_backend.current(fixture.snapshot.request, scope, &fixture.sessions));
    fixture.snapshot.selected = Some(WorkspaceKey {
        backend: capture.service.backend.clone(),
        workspace: WorkspaceId::parse("other").unwrap(),
    });
    let other_scope = fixture
        .snapshot
        .service
        .as_ref()
        .zip(fixture.snapshot.selected.as_ref())
        .filter(|_| fixture.snapshot.connected);
    assert!(!capture.current(fixture.snapshot.request, other_scope, &fixture.sessions));
    fixture.snapshot.selected = Some(capture.session.workspace.clone());
    fixture.snapshot.connected = false;
    assert!(!capture.current(fixture.snapshot.request, None, &fixture.sessions));
    fixture.snapshot.connected = true;
    let live_scope = fixture
        .snapshot
        .service
        .as_ref()
        .zip(fixture.snapshot.selected.as_ref());
    let duplicate = fixture.sessions[0].clone();
    fixture.sessions.push(duplicate);
    assert!(!capture.current(fixture.snapshot.request, live_scope, &fixture.sessions));
}

#[test]
fn stale_session_rename_and_missing_acquired_workspace_are_refused() {
    let p = peer(|_| None);
    let mut harness = Harness::new(p.control.clone());
    let fixture = session_model();
    harness.sessions.seed_sessions_for_test(
        octarium_ui_runtime::scope::ScopeStamp {
            request: fixture.snapshot.request,
            service: fixture.snapshot.service.clone(),
            workspace: fixture.snapshot.selected.clone(),
        },
        fixture.sessions.clone(),
    );
    let capture = fixture.capture.clone();
    let ticket = harness
        .sessions
        .rename_session(capture.clone(), "New name".into())
        .unwrap();
    harness.pump();
    assert!(matches!(
        ticket.phase(),
        Phase::Failed(message) if message == "The captured acquired workspace is unavailable"
    ));

    for changed in [
        SessionCapture {
            request: capture.request + 1,
            ..capture.clone()
        },
        SessionCapture {
            service: ServiceId {
                epoch: capture.service.epoch + 1,
                ..capture.service.clone()
            },
            ..capture.clone()
        },
        SessionCapture {
            opening_incarnation: capture.opening_incarnation + 1,
            ..capture.clone()
        },
    ] {
        let mut harness = Harness::new(p.control.clone());
        let fixture = session_model();
        harness.sessions.seed_sessions_for_test(
            octarium_ui_runtime::scope::ScopeStamp {
                request: fixture.snapshot.request,
                service: fixture.snapshot.service.clone(),
                workspace: fixture.snapshot.selected.clone(),
            },
            fixture.sessions.clone(),
        );
        if changed.request != fixture.snapshot.request {
            assert_eq!(
                harness
                    .sessions
                    .rename_session(changed, "New name".into())
                    .err()
                    .as_deref(),
                Some("The captured session observation changed")
            );
            continue;
        }
        let ticket = harness
            .sessions
            .rename_session(changed, "New name".into())
            .unwrap();
        harness.pump();
        assert!(matches!(
            ticket.phase(),
            Phase::Failed(message) if message == "The captured session observation changed"
        ));
    }
}

#[test]
fn workspace_rename_rejects_ambiguous_rows_but_not_other_backends_names() {
    let (mut model, capture) = model();
    let mut other = model.workspaces[0].clone();
    other.key.backend = BackendId::parse("other").unwrap();
    other.title = "Elsewhere".into();
    model.workspaces.push(other);
    assert!(
        capture
            .command(true, &model.workspaces, "Elsewhere")
            .is_ok()
    );
    model.workspaces.push(model.workspaces[0].clone());
    assert!(!capture.current(true, &model.workspaces));
    assert!(
        capture
            .command(true, &model.workspaces, "Elsewhere")
            .is_err()
    );
}

#[test]
fn session_rename_uses_the_acquired_original_and_completes_on_applied_receipt() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let captured = calls.clone();
    let peer = session_peer(move |request| {
        if request.name.as_str() != octarium_wire::catalog::OPERATION_COMMAND {
            return None;
        }
        let request: octarium_wire::catalog::WireCommandRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        captured
            .lock()
            .unwrap()
            .push(Command::try_from(request.command).unwrap());
        Some(Outcome::Completed {
            body: serde_json::to_value(WireCommandResult::Applied { revision: 9 }).unwrap(),
        })
    });
    let mut harness = Harness::new(peer.control.clone());
    let fixture = session_model();
    let capture = fixture.capture.clone();
    harness.worker.model = fixture.snapshot;
    harness.install_session_observation();
    let ticket = harness
        .connection
        .as_ref()
        .unwrap()
        .feature::<SessionsHandle>()
        .expect("sessions feature installed")
        .rename_session(capture.clone(), "Renamed".into())
        .unwrap();
    harness.pump();
    until(|| {
        harness.pump();
        ticket.phase() == Phase::Completed
    });
    let commands = calls.lock().unwrap();
    assert_eq!(commands.len(), 1);
    match &commands[0] {
        Command::SetSessionTitle { session, name } => {
            assert_eq!(session, &capture.session);
            assert_eq!(name.as_deref(), Some("Renamed"));
        }
        other => panic!("unexpected command {other:?}"),
    }
}
