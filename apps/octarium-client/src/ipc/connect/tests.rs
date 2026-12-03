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

struct MemoryConnector {
    registry: WireRegistrySnapshot,
    connections: AtomicUsize,
    registry_busy: Arc<AtomicUsize>,
    acquisitions: Arc<AtomicUsize>,
    releases: Arc<AtomicUsize>,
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
        let (client, server) = duplex(32);
        let registry = self.registry.clone();
        let registry_busy = self.registry_busy.clone();
        let acquisitions = self.acquisitions.clone();
        let releases = self.releases.clone();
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
                |hello| hello.check(),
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
                    "backend.bootstrap" => serde_json::to_value(WireBootstrap {
                        schema: WIRE_SCHEMA_VERSION,
                        service: service(7),
                        capabilities: WireCapabilities::catalog(),
                    })
                    .unwrap(),
                    "registry.snapshot" => serde_json::to_value(&registry).unwrap(),
                    "workspace.acquire" => {
                        acquisitions.fetch_add(1, Ordering::SeqCst);
                        serde_json::json!({"state": "ready", "ticket": 1, "service": service(23), "workspace": workspace()})
                    }
                    "workspace.release" => {
                        releases.fetch_add(1, Ordering::SeqCst);
                        serde_json::json!({"workspace": workspace()})
                    }
                    "backend.subscribe" => {
                        let request: WireSubscribeRequest =
                            serde_json::from_value(request.arguments).unwrap();
                        assert_eq!(
                            request.mode,
                            octarium_wire::lifecycle::WireSubscriptionMode::WorkspaceControl
                        );
                        serde_json::to_value(WireSubscribeReply {
                            subscription: request.subscription,
                            result: WireSubscribeResult::Snapshot {
                                snapshot: Box::new(WireSubscriptionSnapshot {
                                    subscription: request.subscription,
                                    workspace: workspace(),
                                    service: service(23),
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
        self.connections.fetch_add(1, Ordering::SeqCst);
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

#[test]
fn injected_connector_drives_control_workspace_and_replacement_without_unix() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let connector = Arc::new(MemoryConnector {
        registry: WireRegistrySnapshot {
            version: None,
            archived_projects: vec![],
            host_name: None,
            projects: vec![],
            workspaces: vec![WireWorkspaceDefinition {
                id: "memory-workspace".into(),
                project: WirePath::from_path(&root).unwrap(),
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
        connections: AtomicUsize::new(0),
        registry_busy: Arc::default(),
        acquisitions: Arc::default(),
        releases: Arc::default(),
        clients: Mutex::default(),
        servers: Mutex::default(),
    });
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
    use octarium_client_workspace::{Acquisition, WorkspaceOwner};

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
        open.acquire(|key| control.open_workspace_key_async(key, tokio::time::sleep)),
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
