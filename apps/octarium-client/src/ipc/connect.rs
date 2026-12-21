//! Carrier-independent connection admission for business adapters.
use std::sync::Arc;

use octarium_wire::catalog::WireBootstrap;

use super::{RemoteClient, RemoteError};

/// An authenticated, schema-checked application connection.
pub struct BusinessConnection {
    pub client: Arc<RemoteClient>,
    pub bootstrap: WireBootstrap,
}

/// Captured connection authority, including identity and native dialing policy.
///
/// Called only on a background executor. Implementations establish a NEW lane;
/// they never replay operations, move existing grants or migrate subscriptions.
/// Local process startup, if allowed, belongs to the implementation, not to a
/// Workspace or Backend. A native adapter also supplies any PTY connector.
pub trait BusinessConnector: Send + Sync {
    fn connect(&self) -> Result<BusinessConnection, RemoteError>;
}

#[cfg(test)]
mod tests {
    //! The business adapters and protocol driver run without a socket or cloneable I/O.
    use std::{
        collections::HashMap,
        sync::{
            Arc, Mutex, Weak,
            atomic::{AtomicUsize, Ordering},
        },
        thread,
        time::Duration,
    };

    use octarium_protocol::{
        ChannelId, Epoch, FrameKind, Limits, OperationRequest, OperationResult, Outcome,
        ServerIdentity, WireSchemaRange, decode_payload, deserialize, encode,
    };
    use octarium_transport::{
        DuplexTransport, FrameLane, Transport, TransportError, accept_with, duplex,
    };
    use octarium_wire::{
        MIN_WIRE_SCHEMA_VERSION, WIRE_SCHEMA_VERSION,
        catalog::{WireBootstrap, WireCapabilities, WireRegistrySnapshot, WireWorkspaceDefinition},
        ids::{WireBackendId, WirePath, WireServiceId, WireWorkspaceKey},
        lifecycle::{
            WireSubscribeReply, WireSubscribeRequest, WireSubscribeResult, WireSubscriptionSnapshot,
        },
        workspace::naming::{WireWorkspaceNameProvenance, WireWorkspaceNaming},
    };

    use super::*;
    use crate::ClientControl;

    // No try_clone implementation: the native adapter has already split ownership.
    struct NativeHandle(Box<dyn Transport>);
    impl Transport for NativeHandle {
        fn send(&mut self, frame: &[u8]) -> Result<(), TransportError> {
            self.0.send(frame)
        }
        fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
            self.0.receive()
        }
        fn receive_timeout(&mut self, timeout: Duration) -> Result<Vec<u8>, TransportError> {
            self.0.receive_timeout(timeout)
        }
        fn shutdown(&mut self) -> Result<(), TransportError> {
            self.0.shutdown()
        }
    }

    type RegistryGate = Arc<
        Mutex<
            Option<(
                std::sync::mpsc::SyncSender<()>,
                std::sync::mpsc::Receiver<()>,
            )>,
        >,
    >;

    struct MemoryConnector {
        registry: WireRegistrySnapshot,
        shared_observation: bool,
        connections: AtomicUsize,
        hellos: Arc<AtomicUsize>,
        bootstraps: Arc<AtomicUsize>,
        releases: Arc<AtomicUsize>,
        registry_busy: Arc<AtomicUsize>,
        registry_gate: RegistryGate,
        acquisitions: Arc<AtomicUsize>,
        acquire_gate: Arc<Mutex<Option<std::sync::mpsc::Receiver<()>>>>,
        clients: Mutex<Vec<Weak<RemoteClient>>>,
        servers: Mutex<Vec<thread::JoinHandle<()>>>,
    }

    fn service(epoch: u128) -> WireServiceId {
        WireServiceId {
            backend: WireBackendId {
                value: "memory-backend".into(),
            },
            epoch,
        }
    }
    fn workspace() -> WireWorkspaceKey {
        WireWorkspaceKey {
            backend: "memory-backend".into(),
            workspace: "memory-workspace".into(),
        }
    }
    impl BusinessConnector for MemoryConnector {
        fn connect(&self) -> Result<BusinessConnection, RemoteError> {
            let attempts = self.connections.fetch_add(1, Ordering::SeqCst);
            if self.shared_observation && attempts != 0 {
                return Err(RemoteError::Closed(
                    "the fixture forbids a second dial".into(),
                ));
            }
            let (client, server) = duplex(32);
            let registry = self.registry.clone();
            let shared_observation = self.shared_observation;
            let hellos = self.hellos.clone();
            let bootstraps = self.bootstraps.clone();
            let releases = self.releases.clone();
            let registry_busy = self.registry_busy.clone();
            let registry_gate = self.registry_gate.clone();
            let acquisitions = self.acquisitions.clone();
            let acquire_gate = self.acquire_gate.clone();
            let server = thread::spawn(move || {
                let (session, mut lane) = accept_with(
                    server,
                    ServerIdentity {
                        backend_id: "memory-backend".into(),
                        epoch: Epoch(7),
                        hostname: None,
                    },
                    Limits::default(),
                    WireSchemaRange::new(MIN_WIRE_SCHEMA_VERSION, WIRE_SCHEMA_VERSION),
                    |hello| {
                        hellos.fetch_add(1, Ordering::SeqCst);
                        hello.check()
                    },
                )
                .unwrap();
                while let Ok(frame) = lane.receive_timeout(Duration::from_secs(5)) {
                    let (header, payload) = decode_payload(&frame, &session.limits).unwrap();
                    assert_eq!(header.kind, FrameKind::Request);
                    let request: OperationRequest = deserialize(payload).unwrap();
                    let refused_snapshot = request.name.as_str() == "registry.snapshot"
                        && registry_busy
                            .try_update(Ordering::SeqCst, Ordering::SeqCst, |remaining| {
                                remaining.checked_sub(1)
                            })
                            .is_ok();
                    let body = match request.name.as_str() {
                        "backend.bootstrap" => {
                            bootstraps.fetch_add(1, Ordering::SeqCst);
                            let mut capabilities = WireCapabilities::catalog();
                            if shared_observation {
                                capabilities.features.push(
                                    octarium_wire::catalog::FEATURE_SHARED_WORKSPACE_OBSERVATION
                                        .to_owned(),
                                );
                            }
                            serde_json::to_value(WireBootstrap {
                                schema: WIRE_SCHEMA_VERSION,
                                service: service(7),
                                capabilities,
                                can_manage_host: true,
                                can_manage_pairing: true,
                            })
                            .unwrap()
                        }
                        "registry.snapshot" => {
                            if let Some((entered, wait)) = registry_gate.lock().unwrap().take() {
                                let _ = entered.send(());
                                let _ = wait.recv_timeout(Duration::from_secs(5));
                            }
                            serde_json::to_value(&registry).unwrap()
                        }
                        "client.import" if shared_observation => {
                            use octarium_wire::registry::{CLIENT_IMPORT_FORMAT, WireClientImport};
                            serde_json::to_value(WireClientImport {
                                schema: WIRE_SCHEMA_VERSION,
                                backend: service(7).backend,
                                format: CLIENT_IMPORT_FORMAT.into(),
                                bytes: br#"{"version":4,"generation":"remote-client-v1","appearance":"system","themePreset":"teal","backends":[]}"#.to_vec(),
                            }).unwrap()
                        }
                        "registry.authority" if shared_observation => {
                            serde_json::json!({"backend_id": service(7).backend, "generation": "fixture-registry", "revision": 0, "session_epochs": {}, "projects": {}, "workspaces": {}})
                        }
                        "permission.acquire" | "recovery.acquire" if shared_observation => {
                            serde_json::json!({"grant": request.id.sequence, "workspace": request.arguments["workspace"]})
                        }
                        "permission.release" | "recovery.release" if shared_observation => {
                            serde_json::json!({"grant": request.arguments["grant"]})
                        }
                        "workspace.acquire" => {
                            acquisitions.fetch_add(1, Ordering::SeqCst);
                            if let Some(gate) = acquire_gate.lock().unwrap().take() {
                                gate.recv_timeout(Duration::from_secs(5)).unwrap();
                            }
                            let key = &request.arguments["workspace"];
                            let epoch = if key["workspace"] == "memory-neighbor" {
                                24
                            } else {
                                23
                            };
                            serde_json::json!({"state": "ready", "ticket": 1, "service": service(epoch), "workspace": key})
                        }
                        "workspace.release" => {
                            releases.fetch_add(1, Ordering::SeqCst);
                            serde_json::json!({"workspace": request.arguments["workspace"]})
                        }
                        "backend.subscribe" => {
                            let request: WireSubscribeRequest =
                                serde_json::from_value(request.arguments).unwrap();
                            assert_eq!(
                                request.mode,
                                octarium_wire::lifecycle::WireSubscriptionMode::WorkspaceControl
                            );
                            let epoch = if request.workspace.workspace == "memory-neighbor" {
                                24
                            } else {
                                23
                            };
                            serde_json::to_value(WireSubscribeReply {
                                subscription: request.subscription,
                                result: WireSubscribeResult::Snapshot {
                                    snapshot: Box::new(WireSubscriptionSnapshot {
                                        subscription: request.subscription,
                                        workspace: request.workspace,
                                        service: service(epoch),
                                        revision: 1,
                                        registry: registry.clone(),
                                        terminal_agents: vec![],
                                        queue_recoveries: vec![],
                                        sessions: vec![],
                                    }),
                                },
                            })
                            .unwrap()
                        }
                        "backend.unsubscribe" => {
                            serde_json::json!({"subscription": request.arguments["subscription"]})
                        }
                        octarium_wire::observe::OPERATION_OBSERVE_MEMBERS if shared_observation => {
                            // Membership is optional for selection and has its own stream contract.
                            serde_json::Value::Null
                        }
                        other => panic!("unexpected memory operation {other}"),
                    };
                    let result = OperationResult {
                        id: request.id,
                        outcome: if refused_snapshot {
                            Outcome::Failed {
                                error: octarium_protocol::ErrorBody::new(
                                    "busy",
                                    "the workspace registry is contended; retry",
                                ),
                            }
                        } else {
                            Outcome::Completed { body }
                        },
                    };
                    // A client may revoke the connection while an unsubscribe is queued.
                    if lane
                        .send(
                            &encode(
                                FrameKind::Result,
                                ChannelId::CONTROL,
                                &result,
                                &session.limits,
                            )
                            .unwrap(),
                        )
                        .is_err()
                    {
                        break;
                    }
                }
            });
            self.servers.lock().unwrap().push(server);
            let FrameLane {
                reader,
                writer,
                cancel,
            } = client.into_lane(Duration::from_secs(1))?;
            let (client, bootstrap) = RemoteClient::connect_lane(
                FrameLane {
                    reader: Box::new(NativeHandle(reader)),
                    writer: Box::new(NativeHandle(writer)),
                    cancel: Box::new(NativeHandle(cancel)),
                },
                &crate::ipc::hello("memory-adapter", "test"),
                None,
            )?;
            self.clients.lock().unwrap().push(Arc::downgrade(&client));
            Ok(BusinessConnection { client, bootstrap })
        }
    }
    impl Drop for MemoryConnector {
        fn drop(&mut self) {
            for client in self
                .clients
                .get_mut()
                .unwrap()
                .iter()
                .filter_map(Weak::upgrade)
            {
                client.disconnect("memory connector fixture ended");
            }
            for server in self.servers.get_mut().unwrap().drain(..) {
                server.join().unwrap();
            }
        }
    }

    fn fixture_connector(root: &std::path::Path, shared_observation: bool) -> MemoryConnector {
        MemoryConnector {
            registry: WireRegistrySnapshot {
                version: None,
                archived_projects: vec![],
                host_name: None,
                projects: vec![],
                workspaces: vec![WireWorkspaceDefinition {
                    id: "memory-workspace".into(),
                    project: WirePath::from_path(root).unwrap(),
                    checkout: None,
                    name: "Memory".into(),
                    sessions: vec![],
                }],
                workspace_naming: HashMap::from([(
                    "memory-workspace".into(),
                    WireWorkspaceNaming {
                        provenance: WireWorkspaceNameProvenance::LegacyPreserved,
                        revision: 0,
                        auto_name_settled: true,
                    },
                )]),
            },
            shared_observation,
            connections: AtomicUsize::new(0),
            hellos: Arc::default(),
            bootstraps: Arc::default(),
            releases: Arc::default(),
            registry_busy: Arc::default(),
            registry_gate: Arc::default(),
            acquisitions: Arc::default(),
            acquire_gate: Arc::default(),
            clients: Mutex::default(),
            servers: Mutex::default(),
        }
    }

    #[test]
    fn injected_connector_drives_control_workspace_and_replacement_without_unix() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let connector = Arc::new(fixture_connector(&root, false));
        let control = ClientControl::connect_with_connector(connector.clone()).unwrap();
        let registry = control.registry_snapshot().unwrap();
        assert_eq!(registry.workspaces.len(), 1);
        assert_eq!(registry.workspace_naming.len(), 1);
        assert_eq!(
            registry.workspace_naming[&workspace().to_api().unwrap().workspace].revision,
            0
        );
        // This read-only refusal precedes workspace acquisition. No operation is
        // replayed: recovery is a new, explicit key-open call from the caller.
        connector.registry_busy.store(1, Ordering::SeqCst);
        let error = match control.open_workspace_key(workspace().to_api().unwrap()) {
            Ok(_) => panic!("a refused registry snapshot must not acquire a workspace"),
            Err(error) => error,
        };
        let RemoteError::Operation(error) = error else {
            panic!("the exact structured snapshot refusal must reach the caller");
        };
        assert_eq!(error.code, octarium_api::ErrorCode::Busy);
        assert_eq!(error.detail, "the workspace registry is contended; retry");
        assert_eq!(connector.acquisitions.load(Ordering::SeqCst), 0);
        assert_eq!(connector.registry_busy.load(Ordering::SeqCst), 0);
        use octarium_ui_workspace::{Acquisition, WorkspaceOwner};

        let owner = WorkspaceOwner::default();
        let key = workspace().to_api().unwrap();
        let daemon = control.daemon_service_id().unwrap();
        let Acquisition::Fresh(open) = owner
            .select(key.clone())
            .from_daemon(daemon.clone(), false)
            .unwrap()
        else {
            panic!("first selection requires acquisition");
        };
        let binding = crate::async_runtime::block_on(
            open.acquire(|key| control.open_workspace_key_async(key, None, tokio::time::sleep)),
        )
        .unwrap();
        let Ok((acquired, _)) = binding.validate() else {
            panic!("the acquired workspace should match the selected source");
        };
        owner.remember(&acquired);
        let Acquisition::Retained(binding) = owner
            .select(key.clone())
            .from_daemon(daemon, false)
            .unwrap()
        else {
            panic!("the same source should reuse its lease");
        };
        let Ok((retained, _)) = binding.validate() else {
            panic!("the retained workspace should match the selected source");
        };
        assert!(Arc::ptr_eq(&acquired, &retained));
        assert_eq!(connector.acquisitions.load(Ordering::SeqCst), 1);
        assert_eq!(acquired.workspace_root(), root);
        assert_eq!(acquired.backend().identity().epoch, 23);
        acquired.resnapshot().unwrap();
        let replacement = acquired.replacement().unwrap();
        assert_eq!(replacement.key(), acquired.key());
        drop(acquired);
        assert_eq!(connector.releases.load(Ordering::SeqCst), 0);
        assert!(owner.try_live(&key).is_some());
        drop(retained);
        assert_eq!(connector.releases.load(Ordering::SeqCst), 1);
        assert!(owner.try_live(&key).is_none());
        replacement.resnapshot().unwrap();
        replacement.shutdown().unwrap();
        control
            .client()
            .disconnect("explicit old control disconnect");
        assert_eq!(control.registry_snapshot().unwrap().workspaces.len(), 1);
        assert_eq!(connector.connections.load(Ordering::SeqCst), 5);
        assert!(
            control.client().closed_reason().is_some(),
            "original custody is not replaced"
        );
    }

    fn shared_neighbor_connector(
        root: &std::path::Path,
    ) -> (
        Arc<MemoryConnector>,
        octarium_api::WorkspaceKey,
        octarium_api::WorkspaceKey,
    ) {
        let mut connector = fixture_connector(root, true);
        let mut neighbor = connector.registry.workspaces[0].clone();
        neighbor.id = "memory-neighbor".into();
        connector.registry.workspace_naming.insert(
            neighbor.id.clone(),
            connector.registry.workspace_naming["memory-workspace"].clone(),
        );
        connector.registry.workspaces.push(neighbor);
        let a = workspace().to_api().unwrap();
        let b = WireWorkspaceKey {
            workspace: "memory-neighbor".into(),
            ..workspace()
        }
        .to_api()
        .unwrap();
        (Arc::new(connector), a, b)
    }

    #[test]
    fn worker_switches_to_a_cold_neighbor_without_another_handshake() {
        use crate::runtime::Connection;
        use octarium_ui_workspace::snapshot::Status;

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let (connector, a, b) = shared_neighbor_connector(&root);
        let connection =
            Connection::start_with_connector(connector.clone(), root.join("client")).unwrap();
        let wait = |wanted: &dyn Fn(&octarium_ui_workspace::snapshot::Snapshot) -> bool| {
            let deadline = std::time::Instant::now() + Duration::from_secs(4);
            loop {
                if let Some(model) = connection.take() {
                    assert!(model.error.is_none(), "worker error: {:?}", model.error);
                    if wanted(&model) {
                        return model;
                    }
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "worker did not publish the selection"
                );
                thread::sleep(Duration::from_millis(5));
            }
        };
        wait(&|model| model.connected);
        for (key, epoch) in [(a.clone(), 23), (b, 24), (a, 23)] {
            let request = connection.select(key.clone()).unwrap();
            let model =
                wait(&|model| model.request == request && model.status == Status::Observing);
            assert_eq!(model.selected.as_ref(), Some(&key));
            assert_eq!(model.service, Some(service(epoch).to_api().unwrap()));
        }
        assert_eq!(connector.connections.load(Ordering::SeqCst), 1);
        assert_eq!(connector.hellos.load(Ordering::SeqCst), 1);
        assert_eq!(connector.bootstraps.load(Ordering::SeqCst), 1);
        connection.stop();
    }

    #[test]
    fn cold_neighbor_selection_uses_the_admitted_connection() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let (connector, a, b) = shared_neighbor_connector(&root);
        let control = ClientControl::connect_with_connector(connector.clone()).unwrap();
        crate::async_runtime::block_on(async {
            let first = control
                .select_workspace_async(a.clone(), None, 1, tokio::time::sleep)
                .await
                .unwrap();
            let neighbor = control
                .select_workspace_async(b.clone(), None, 2, tokio::time::sleep)
                .await
                .unwrap();
            let same = control
                .select_workspace_async(a.clone(), None, 3, tokio::time::sleep)
                .await
                .unwrap();
            assert_eq!(first.key(), &a);
            assert_eq!(first.backend().identity().epoch, 23);
            assert_eq!(neighbor.key(), &b);
            assert_eq!(neighbor.backend().identity().epoch, 24);
            assert!(Arc::ptr_eq(&first, &same));
            drop(same);
            drop(first);

            // Reopening A waits for the prior release acknowledgment. B remains live.
            let reopened = control
                .select_workspace_async(a, None, 4, tokio::time::sleep)
                .await
                .unwrap();
            assert_eq!(connector.releases.load(Ordering::SeqCst), 1);
            assert_eq!(reopened.backend().identity().epoch, 23);
            assert!(neighbor.invalidation().is_none());
            assert!(control.client().closed_reason().is_none());
        });
        assert_eq!(connector.acquisitions.load(Ordering::SeqCst), 3);
        assert_eq!(connector.connections.load(Ordering::SeqCst), 1);
        assert_eq!(connector.hellos.load(Ordering::SeqCst), 1);
        assert_eq!(connector.bootstraps.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn cancelled_selection_settles_an_acquire_before_reopening_the_same_key() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let connector = Arc::new(fixture_connector(&root, true));
        let (reply, wait) = std::sync::mpsc::channel();
        *connector.acquire_gate.lock().unwrap() = Some(wait);
        let control = ClientControl::connect_with_connector(connector.clone()).unwrap();
        let key = workspace().to_api().unwrap();
        crate::async_runtime::block_on(async {
            let selecting = tokio::spawn({
                let control = control.clone();
                let key = key.clone();
                async move {
                    control
                        .select_workspace_async(key, None, 1, tokio::time::sleep)
                        .await
                }
            });
            tokio::time::timeout(Duration::from_secs(3), async {
                while connector.acquisitions.load(Ordering::SeqCst) == 0 {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            })
            .await
            .expect("workspace acquire reached the daemon");
            selecting.abort();
            assert!(matches!(selecting.await, Err(error) if error.is_cancelled()));
            reply.send(()).unwrap();

            let reopened = control
                .select_workspace_async(key.clone(), None, 2, tokio::time::sleep)
                .await
                .unwrap();
            assert_eq!(reopened.key(), &key);
            assert_eq!(connector.releases.load(Ordering::SeqCst), 1);
            assert_eq!(connector.acquisitions.load(Ordering::SeqCst), 2);
            assert_eq!(connector.connections.load(Ordering::SeqCst), 1);
        });
    }

    #[test]
    fn bootstrap_succeeds_before_initial_registry_is_accepted() {
        use crate::runtime::Connection;
        use octarium_ui_workspace::snapshot::Status;

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let connector = Arc::new(fixture_connector(&root, true));
        let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
        *connector.registry_gate.lock().unwrap() = Some((entered_tx, release_rx));
        let connection =
            Connection::start_with_connector(connector.clone(), root.join("client")).unwrap();
        entered_rx
            .recv_timeout(Duration::from_secs(3))
            .expect("registry read starts after handshake and bootstrap");
        assert_eq!(connector.bootstraps.load(Ordering::SeqCst), 1);
        // Allow a brief worker poll before asserting nothing about the directory is published yet.
        thread::sleep(Duration::from_millis(25));
        if let Some(model) = connection.take() {
            assert!(!model.connected);
            assert_eq!(model.status, Status::Connecting);
            assert!(model.registry_service.is_none());
            assert!(model.registry_request.is_none());
            assert!(model.workspaces.is_empty());
            assert!(model.error.is_none());
        }
        release_tx.send(()).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(4);
        loop {
            if let Some(model) = connection.take()
                && model.connected
            {
                assert_eq!(model.registry_request, Some(1));
                assert!(model.registry_service.is_some());
                assert_eq!(model.status, Status::SelectWorkspace);
                assert_eq!(model.workspaces.len(), 1);
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "worker did not accept initial registry after release"
            );
            thread::sleep(Duration::from_millis(5));
        }
        connection.stop();
    }
}
