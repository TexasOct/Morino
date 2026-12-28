//! Authenticated socket fixture shared by IPC and App bootstrap tests.

use std::{
    fs::Permissions,
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::PathBuf,
    thread,
    time::Duration,
};

use morino_protocol::{
    ChannelId, ChunkTarget, Epoch, ErrorBody, FrameKind, Limits, OperationRequest, OperationResult,
    Outcome, ServerIdentity, WireSchemaRange, decode_payload, deserialize, encode, encode_chunk,
    serialize, split_borrowed,
};
use morino_transport::{Transport, UnixTransport, accept_with};
use morino_wire::{
    MIN_WIRE_SCHEMA_VERSION, WIRE_SCHEMA_VERSION,
    catalog::{OPERATION_BOOTSTRAP, WireBootstrap, WireCapabilities},
    ids::WireServiceId,
    lifecycle::{OPERATION_REGISTRY_SNAPSHOT, OPERATION_UNSUBSCRIBE},
    observe::OPERATION_OBSERVE_MEMBERS,
};
use serde_json::Value;

#[cfg(test)]
use crate::ClientControl;

// Real owner-only socket/token and production connect_socket; no daemon process.
#[cfg(test)]
pub(crate) struct ScriptedControl {
    pub(crate) control: ClientControl,
    pub(crate) socket: PathBuf,
    server: Option<thread::JoinHandle<()>>,
    _socket_directory: tempfile::TempDir,
}
#[cfg(test)]
impl ScriptedControl {
    pub(crate) fn new(registry: Value) -> Self {
        Self::with_files(registry, |_| panic!("unexpected files operation"))
    }

    pub(crate) fn with_hostname(hostname: Option<String>) -> Self {
        Self::with_metadata(
            serde_json::json!({"projects": [], "workspaces": [], "workspace_naming": {}}),
            |_| panic!("unexpected files operation"),
            |_| None,
            WireServiceId {
                backend: morino_wire::ids::WireBackendId {
                    value: "settings-import".into(),
                },
                epoch: 7,
            },
            hostname,
        )
    }

    pub(crate) fn with_files(
        registry: Value,
        files: impl Fn(morino_wire::files::WireFileAccess) -> morino_wire::files::WireFileReply
        + Send
        + 'static,
    ) -> Self {
        Self::with_operations(registry, files, |_| None)
    }

    pub(crate) fn with_registry(
        operations: impl Fn(&OperationRequest) -> Option<Outcome> + Send + 'static,
    ) -> Self {
        Self::with_operations(
            serde_json::json!({"projects": [], "workspaces": [], "workspace_naming": {}}),
            |_| panic!("unexpected files operation"),
            operations,
        )
    }

    pub(crate) fn with_registry_at(
        service: WireServiceId,
        operations: impl Fn(&OperationRequest) -> Option<Outcome> + Send + 'static,
    ) -> Self {
        Self::with_operations_at(
            serde_json::json!({"projects": [], "workspaces": [], "workspace_naming": {}}),
            |_| panic!("unexpected files operation"),
            operations,
            service,
        )
    }

    fn with_operations(
        registry: Value,
        files: impl Fn(morino_wire::files::WireFileAccess) -> morino_wire::files::WireFileReply
        + Send
        + 'static,
        operations: impl Fn(&OperationRequest) -> Option<Outcome> + Send + 'static,
    ) -> Self {
        Self::with_operations_at(
            registry,
            files,
            operations,
            WireServiceId {
                backend: morino_wire::ids::WireBackendId {
                    value: "settings-import".into(),
                },
                epoch: 7,
            },
        )
    }

    fn with_operations_at(
        registry: Value,
        files: impl Fn(morino_wire::files::WireFileAccess) -> morino_wire::files::WireFileReply
        + Send
        + 'static,
        operations: impl Fn(&OperationRequest) -> Option<Outcome> + Send + 'static,
        service: WireServiceId,
    ) -> Self {
        Self::with_metadata(registry, files, operations, service, None)
    }

    fn with_metadata(
        registry: Value,
        files: impl Fn(morino_wire::files::WireFileAccess) -> morino_wire::files::WireFileReply
        + Send
        + 'static,
        operations: impl Fn(&OperationRequest) -> Option<Outcome> + Send + 'static,
        service: WireServiceId,
        hostname: Option<String>,
    ) -> Self {
        let (dir, socket, server) = scripted_daemon(service.clone(), hostname, move |request| {
            if let Some(outcome) = operations(request) {
                return outcome;
            }
            let body = match request.name.as_str() {
                OPERATION_BOOTSTRAP => {
                    let mut capabilities = WireCapabilities::catalog();
                    capabilities.features.push(
                        morino_wire::workspace::provisioning::FEATURE_WORKSPACE_PROVISIONING_RESERVE.to_owned(),
                    );
                    serde_json::to_value(WireBootstrap {
                        schema: WIRE_SCHEMA_VERSION,
                        service: service.clone(),
                        capabilities,
                        can_manage_host: true,
                        can_manage_pairing: true,
                        route_revision: 0,
                        host_info: Default::default(),
                    })
                    .unwrap()
                }
                OPERATION_REGISTRY_SNAPSHOT => registry.clone(),
                morino_wire::registry::OPERATION_REGISTRY_AUTHORITY => {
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
                morino_wire::catalog::OPERATION_REGISTRY_REGISTER_PROJECT => {
                    let request: morino_wire::catalog::WireRegisterProjectRequest =
                        serde_json::from_value(request.arguments.clone()).unwrap();
                    serde_json::json!({"project": {
                        "id": request.root,
                        "display_name": request.display_name,
                        "description": request.description,
                    }})
                }
                morino_wire::catalog::OPERATION_REGISTRY_REGISTER_WORKSPACE => {
                    let request: morino_wire::catalog::WireRegisterWorkspaceRequest =
                        serde_json::from_value(request.arguments.clone()).unwrap();
                    serde_json::json!({"workspace": {
                        "backend": service.backend.value,
                        "workspace": request.definition.id,
                    }})
                }
                morino_wire::files::OPERATION_FILE_ACCESS => {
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
            server: Some(server),
            _socket_directory: dir,
        }
    }
    pub(crate) fn empty() -> Self {
        Self::new(serde_json::json!({"projects": [], "workspaces": [], "workspace_naming": {}}))
    }
}

/// A single authenticated lane that runs a test action before replying to the registry read.
pub fn scripted_registry_daemon(
    service: WireServiceId,
    before_registry_reply: impl Fn() + Send + 'static,
) -> (tempfile::TempDir, PathBuf, thread::JoinHandle<()>) {
    scripted_daemon(service.clone(), None, move |request| {
        let body = match request.name.as_str() {
            OPERATION_BOOTSTRAP => serde_json::to_value(WireBootstrap {
                schema: WIRE_SCHEMA_VERSION,
                service: service.clone(),
                capabilities: WireCapabilities::catalog(),
                can_manage_host: true,
                can_manage_pairing: true,
                route_revision: 0,
                host_info: Default::default(),
            })
            .unwrap(),
            OPERATION_REGISTRY_SNAPSHOT => {
                before_registry_reply();
                serde_json::json!({"projects": [], "workspaces": [], "workspace_naming": {}})
            }
            OPERATION_OBSERVE_MEMBERS => {
                return Outcome::Failed {
                    error: ErrorBody::new("unsupported", "No member feed in this fixture"),
                };
            }
            OPERATION_UNSUBSCRIBE => Value::Null,
            other => panic!("unexpected operation {other}"),
        };
        Outcome::Completed { body }
    })
}

pub(crate) fn scripted_daemon(
    service: WireServiceId,
    hostname: Option<String>,
    respond: impl Fn(&OperationRequest) -> Outcome + Send + 'static,
) -> (tempfile::TempDir, PathBuf, thread::JoinHandle<()>) {
    let (dir, socket, listener) = scripted_listener();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        serve_script(stream, service, hostname, &respond);
    });
    (dir, socket, server)
}

fn scripted_listener() -> (tempfile::TempDir, PathBuf, UnixListener) {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("daemon.sock");
    let token = morino_bootstrap::token_path(&socket);
    std::fs::write(&token, "ab01cd23ef45").unwrap();
    std::fs::set_permissions(&token, Permissions::from_mode(0o600)).unwrap();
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
            app_version: None,
        },
        Limits::default(),
        WireSchemaRange::new(MIN_WIRE_SCHEMA_VERSION, WIRE_SCHEMA_VERSION),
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
