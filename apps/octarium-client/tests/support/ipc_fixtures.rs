//! Authenticated socket fixture shared by IPC and App bootstrap tests.

#[cfg(test)]
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::{
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    thread,
    time::Duration,
};

use octarium_protocol::{
    ChannelId, ChunkTarget, Epoch, FrameKind, Limits, OperationRequest, OperationResult, Outcome,
    ServerIdentity, WireSchemaRange, decode_payload, deserialize, encode, encode_chunk, serialize,
    split_borrowed,
};
use octarium_transport::{Transport, UnixTransport, accept_with};
use octarium_wire::{
    catalog::{WireBootstrap, WireCapabilities},
    ids::WireServiceId,
};

#[cfg(test)]
use crate::ClientControl;

// Real owner-only socket/token and production connect_socket; no daemon process.
#[cfg(test)]
pub(crate) struct ScriptedControl {
    pub(crate) control: ClientControl,
    pub(crate) socket: std::path::PathBuf,
    imports: Arc<AtomicUsize>,
    server: Option<thread::JoinHandle<()>>,
    _socket_directory: tempfile::TempDir,
}
#[cfg(test)]
impl ScriptedControl {
    pub(crate) fn new(
        artifact: octarium_wire::registry::WireClientImport,
        registry: serde_json::Value,
    ) -> Self {
        Self::with_files(artifact, registry, |_| panic!("unexpected files operation"))
    }

    pub(crate) fn with_hostname(
        artifact: octarium_wire::registry::WireClientImport,
        hostname: Option<String>,
    ) -> Self {
        Self::with_metadata(
            artifact,
            serde_json::json!({"projects": [], "workspaces": [], "workspace_naming": {}}),
            |_| panic!("unexpected files operation"),
            |_| None,
            WireServiceId {
                backend: octarium_wire::ids::WireBackendId {
                    value: "settings-import".into(),
                },
                epoch: 7,
            },
            hostname,
        )
    }

    pub(crate) fn with_files(
        artifact: octarium_wire::registry::WireClientImport,
        registry: serde_json::Value,
        files: impl Fn(octarium_wire::files::WireFileAccess) -> octarium_wire::files::WireFileReply
        + Send
        + 'static,
    ) -> Self {
        Self::with_operations(artifact, registry, files, |_| None)
    }

    pub(crate) fn with_registry(
        artifact: octarium_wire::registry::WireClientImport,
        operations: impl Fn(&OperationRequest) -> Option<Outcome> + Send + 'static,
    ) -> Self {
        Self::with_operations(
            artifact,
            serde_json::json!({"projects": [], "workspaces": [], "workspace_naming": {}}),
            |_| panic!("unexpected files operation"),
            operations,
        )
    }

    pub(crate) fn with_registry_at(
        artifact: octarium_wire::registry::WireClientImport,
        service: WireServiceId,
        operations: impl Fn(&OperationRequest) -> Option<Outcome> + Send + 'static,
    ) -> Self {
        Self::with_operations_at(
            artifact,
            serde_json::json!({"projects": [], "workspaces": [], "workspace_naming": {}}),
            |_| panic!("unexpected files operation"),
            operations,
            service,
        )
    }

    fn with_operations(
        artifact: octarium_wire::registry::WireClientImport,
        registry: serde_json::Value,
        files: impl Fn(octarium_wire::files::WireFileAccess) -> octarium_wire::files::WireFileReply
        + Send
        + 'static,
        operations: impl Fn(&OperationRequest) -> Option<Outcome> + Send + 'static,
    ) -> Self {
        Self::with_operations_at(
            artifact,
            registry,
            files,
            operations,
            WireServiceId {
                backend: octarium_wire::ids::WireBackendId {
                    value: "settings-import".into(),
                },
                epoch: 7,
            },
        )
    }

    fn with_operations_at(
        artifact: octarium_wire::registry::WireClientImport,
        registry: serde_json::Value,
        files: impl Fn(octarium_wire::files::WireFileAccess) -> octarium_wire::files::WireFileReply
        + Send
        + 'static,
        operations: impl Fn(&OperationRequest) -> Option<Outcome> + Send + 'static,
        service: WireServiceId,
    ) -> Self {
        Self::with_metadata(artifact, registry, files, operations, service, None)
    }

    fn with_metadata(
        artifact: octarium_wire::registry::WireClientImport,
        registry: serde_json::Value,
        files: impl Fn(octarium_wire::files::WireFileAccess) -> octarium_wire::files::WireFileReply
        + Send
        + 'static,
        operations: impl Fn(&OperationRequest) -> Option<Outcome> + Send + 'static,
        service: WireServiceId,
        hostname: Option<String>,
    ) -> Self {
        let imports = Arc::new(AtomicUsize::new(0));
        let count = imports.clone();
        let (dir, socket, server) = scripted_daemon(service.clone(), hostname, move |request| {
            if let Some(outcome) = operations(request) {
                return outcome;
            }
            let body = match request.name.as_str() {
                octarium_wire::catalog::OPERATION_BOOTSTRAP => {
                    let mut capabilities = WireCapabilities::catalog();
                    capabilities.features.push(
                        octarium_wire::workspace::provisioning::FEATURE_WORKSPACE_PROVISIONING_RESERVE.to_owned(),
                    );
                    serde_json::to_value(WireBootstrap {
                        schema: octarium_wire::WIRE_SCHEMA_VERSION,
                        service: service.clone(),
                        capabilities,
                        can_manage_host: true,
                        can_manage_pairing: true,
                    })
                    .unwrap()
                }
                octarium_wire::registry::OPERATION_CLIENT_IMPORT => {
                    count.fetch_add(1, Ordering::SeqCst);
                    serde_json::to_value(&artifact).unwrap()
                }
                octarium_wire::lifecycle::OPERATION_REGISTRY_SNAPSHOT => registry.clone(),
                octarium_wire::registry::OPERATION_REGISTRY_AUTHORITY => {
                    let definitions = |field: &str| {
                        registry[field]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|row| (row["id"].as_str().unwrap().to_owned(), row.clone()))
                            .collect::<serde_json::Map<_, _>>()
                    };
                    serde_json::json!({
                        "backend_id": service.backend,
                        "generation": "fixture-registry",
                        "revision": 0,
                        "session_epochs": {},
                        "projects": definitions("projects"),
                        "workspaces": definitions("workspaces"),
                    })
                }
                octarium_wire::catalog::OPERATION_REGISTRY_REGISTER_PROJECT => {
                    let request: octarium_wire::catalog::WireRegisterProjectRequest =
                        serde_json::from_value(request.arguments.clone()).unwrap();
                    serde_json::json!({"project": {
                        "id": request.root,
                        "display_name": request.display_name,
                        "description": request.description,
                    }})
                }
                octarium_wire::catalog::OPERATION_REGISTRY_REGISTER_WORKSPACE => {
                    let request: octarium_wire::catalog::WireRegisterWorkspaceRequest =
                        serde_json::from_value(request.arguments.clone()).unwrap();
                    serde_json::json!({"workspace": {
                        "backend": service.backend.value,
                        "workspace": request.definition.id,
                    }})
                }
                octarium_wire::files::OPERATION_FILE_ACCESS => {
                    let request = serde_json::from_value(request.arguments.clone()).unwrap();
                    serde_json::to_value(files(request)).unwrap()
                }
                other => panic!("unexpected operation {other}"),
            };
            Outcome::Completed { body }
        });
        let control = ClientControl::connect_socket(socket.clone(), "settings-tests", "0").unwrap();
        Self {
            control,
            socket,
            imports,
            server: Some(server),
            _socket_directory: dir,
        }
    }
    pub(crate) fn empty(artifact: octarium_wire::registry::WireClientImport) -> Self {
        Self::new(
            artifact,
            serde_json::json!({"projects": [], "workspaces": [], "workspace_naming": {}}),
        )
    }
    pub(crate) fn count(&self) -> usize {
        self.imports.load(Ordering::SeqCst)
    }
}

/// A single authenticated lane that runs a test action before replying to the registry read.
pub fn scripted_registry_daemon(
    service: WireServiceId,
    before_registry_reply: impl Fn() + Send + 'static,
) -> (
    tempfile::TempDir,
    std::path::PathBuf,
    thread::JoinHandle<()>,
) {
    scripted_daemon(service.clone(), None, move |request| {
        let body = match request.name.as_str() {
            octarium_wire::catalog::OPERATION_BOOTSTRAP => serde_json::to_value(WireBootstrap {
                schema: octarium_wire::WIRE_SCHEMA_VERSION,
                service: service.clone(),
                capabilities: WireCapabilities::catalog(),
                can_manage_host: true,
                can_manage_pairing: true,
            })
            .unwrap(),
            octarium_wire::lifecycle::OPERATION_REGISTRY_SNAPSHOT => {
                before_registry_reply();
                serde_json::json!({"projects": [], "workspaces": [], "workspace_naming": {}})
            }
            octarium_wire::observe::OPERATION_OBSERVE_MEMBERS => {
                return Outcome::Failed {
                    error: octarium_protocol::ErrorBody::new(
                        "unsupported",
                        "No member feed in this fixture",
                    ),
                };
            }
            octarium_wire::lifecycle::OPERATION_UNSUBSCRIBE => serde_json::Value::Null,
            other => panic!("unexpected operation {other}"),
        };
        Outcome::Completed { body }
    })
}

pub(crate) fn scripted_daemon(
    service: WireServiceId,
    hostname: Option<String>,
    respond: impl Fn(&OperationRequest) -> Outcome + Send + 'static,
) -> (
    tempfile::TempDir,
    std::path::PathBuf,
    thread::JoinHandle<()>,
) {
    let (dir, socket, listener) = scripted_listener();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        serve_script(stream, service, hostname, &respond);
    });
    (dir, socket, server)
}

fn scripted_listener() -> (tempfile::TempDir, std::path::PathBuf, UnixListener) {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("daemon.sock");
    let token = octarium_bootstrap::token_path(&socket);
    std::fs::write(&token, "ab01cd23ef45").unwrap();
    std::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o600)).unwrap();
    let listener = UnixListener::bind(&socket).unwrap();
    (dir, socket, listener)
}

fn serve_script(
    stream: UnixStream,
    service: WireServiceId,
    hostname: Option<String>,
    respond: &impl Fn(&OperationRequest) -> Outcome,
) {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let (session, mut lane) = accept_with(
        UnixTransport::from_stream(stream),
        ServerIdentity {
            backend_id: service.backend.value.clone(),
            epoch: Epoch(service.epoch),
            hostname,
        },
        Limits::default(),
        WireSchemaRange::new(
            octarium_wire::MIN_WIRE_SCHEMA_VERSION,
            octarium_wire::WIRE_SCHEMA_VERSION,
        ),
        |hello| {
            hello.check()?;
            assert_eq!(hello.credential.as_deref(), Some("ab01cd23ef45"));
            Ok(())
        },
    )
    .unwrap();
    while let Ok(frame) = lane.receive() {
        let (header, bytes) = decode_payload(&frame, &session.limits).unwrap();
        assert_eq!(header.kind, FrameKind::Request);
        let request: OperationRequest = deserialize(bytes).unwrap();
        let result = OperationResult {
            id: request.id.clone(),
            outcome: respond(&request),
        };
        let bytes = serialize(&result).unwrap();
        // Exercise normal transport reassembly for the oversized artifact.
        if bytes.len() > 128 * 1024 {
            let target = ChunkTarget::Result(request.id);
            for chunk in split_borrowed(&target, 1, &bytes).unwrap() {
                lane.send(&encode_chunk(&chunk, &session.limits).unwrap())
                    .unwrap();
            }
        } else {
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
    }
}
#[cfg(test)]
impl Drop for ScriptedControl {
    fn drop(&mut self) {
        self.control.client().disconnect("owned fixture complete");
        self.server.take().unwrap().join().unwrap();
    }
}
