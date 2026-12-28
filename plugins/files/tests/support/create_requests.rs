//! In-process scripted `Requests` lane over a Unix socket pair. No daemon process.
use std::{
    os::unix::net::UnixStream,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};

use morino_api::{
    BackendId, ServiceId, WorkspaceKey,
    files::operations::{
        FileObjectIdentity, FileOperationAuthority, FileOperationIntent, FileOperationRecord,
        FileOperationStatus,
    },
};
use morino_domain::workspace::WorkspaceId;
use morino_protocol::{
    ChannelId, Epoch, ErrorBody, FrameKind, Limits, OperationRequest, OperationResult, Outcome,
    ServerIdentity, WireSchemaRange, decode_payload, deserialize, encode,
};
use morino_transport::{DuplexTransport, Transport, UnixTransport, accept_with};
use morino_ui_core::ipc::{
    bootstrap::ConnectedLane,
    control_lane::ControlLane,
    inbound::{Invalidation, InvalidationReason},
    request::Requests,
};
use morino_wire::{
    MIN_WIRE_SCHEMA_VERSION, WIRE_SCHEMA_VERSION,
    catalog::{OPERATION_BOOTSTRAP, WireBootstrap, WireCapabilities},
    files::create::{
        FEATURE_FILE_CREATE, WireFileCreateReply, WireFileCreateScope, WireFileCreateValue,
    },
    ids::{WireBackendId, WireServiceId},
};
use serde::Serialize;

use super::{coordinator::AcquiredDirectory, exchange::FileCreateTarget};

pub(crate) struct LeaseGuard {
    releases: Arc<AtomicUsize>,
}

impl LeaseGuard {
    pub(crate) fn new(releases: Arc<AtomicUsize>) -> Arc<Self> {
        Arc::new(Self { releases })
    }
}

impl Drop for LeaseGuard {
    fn drop(&mut self) {
        self.releases.fetch_add(1, Ordering::SeqCst);
    }
}

pub(crate) struct ScriptedRequests {
    pub(crate) service: ServiceId,
    pub(crate) requests: Arc<Requests>,
    pub(crate) control_lane: Arc<ControlLane>,
    server: Option<thread::JoinHandle<()>>,
}

impl ScriptedRequests {
    pub(crate) fn new(
        backend: BackendId,
        operations: impl Fn(&OperationRequest) -> Option<Outcome> + Send + 'static,
    ) -> Self {
        let service = ServiceId { backend, epoch: 7 };
        let boot = bootstrap_for(&service);
        let wire_service = boot.service.clone();
        let (client_stream, server_stream) = UnixStream::pair().unwrap();
        let server_identity = ServerIdentity {
            backend_id: service.backend.as_str().to_owned(),
            epoch: Epoch(service.epoch),
            hostname: None,
            app_version: None,
        };
        let server = thread::spawn(move || {
            let (session, mut transport) = accept_with(
                UnixTransport::from_stream(server_stream),
                server_identity,
                Limits::default(),
                WireSchemaRange::new(MIN_WIRE_SCHEMA_VERSION, WIRE_SCHEMA_VERSION),
                |_| Ok(()),
            )
            .unwrap();
            while let Ok(frame) = transport.receive() {
                let (header, bytes) = decode_payload(&frame, &session.limits).unwrap();
                assert_eq!(header.kind, FrameKind::Request);
                let request: OperationRequest = deserialize(bytes).unwrap();
                let outcome = if request.name.as_str() == OPERATION_BOOTSTRAP {
                    completed(boot.clone())
                } else {
                    operations(&request).unwrap_or_else(|| Outcome::Failed {
                        error: ErrorBody::new(
                            "unsupported",
                            format!("unexpected operation {}", request.name.as_str()),
                        ),
                    })
                };
                let result = OperationResult {
                    id: request.id,
                    outcome,
                };
                if transport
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

        let lane = UnixTransport::from_stream(client_stream)
            .into_lane(Duration::from_secs(5))
            .unwrap();
        let hello = morino_ui_core::ipc::hello("ui-files-test", "0.1.0");
        let (connected, _) =
            ConnectedLane::connect(lane, &hello, Some(&service), |_| Vec::new(), |_, _| {})
                .unwrap();
        assert_eq!(wire_service.epoch, service.epoch);
        Self {
            service,
            requests: connected.requests,
            control_lane: connected.control_lane,
            server: Some(server),
        }
    }

    pub(crate) fn target(&self, workspace: WorkspaceKey) -> FileCreateTarget {
        FileCreateTarget::new(
            self.requests.clone(),
            workspace,
            &bootstrap_for(&self.service),
        )
    }

    pub(crate) fn acquired(
        &self,
        workspace: WorkspaceKey,
        releases: Arc<AtomicUsize>,
    ) -> (AcquiredDirectory, Arc<LeaseGuard>) {
        let guard = LeaseGuard::new(releases);
        let dir = AcquiredDirectory::new(self.target(workspace), guard.clone());
        (dir, guard)
    }

    pub(crate) fn disconnect(&self, reason: &str) {
        self.control_lane.close(Invalidation {
            reason: InvalidationReason::Transport,
            error_code: None,
            detail: reason.to_owned(),
        });
    }
}

impl Drop for ScriptedRequests {
    fn drop(&mut self) {
        self.disconnect("owned fixture complete");
        if let Some(server) = self.server.take() {
            let _ = server.join();
        }
    }
}

pub(crate) fn completed(value: impl Serialize) -> Outcome {
    Outcome::Completed {
        body: serde_json::to_value(value).unwrap(),
    }
}

pub(crate) fn backend() -> BackendId {
    BackendId::parse("settings-import").unwrap()
}

pub(crate) fn service(epoch: u128) -> ServiceId {
    ServiceId {
        backend: backend(),
        epoch,
    }
}

pub(crate) fn workspace() -> WorkspaceKey {
    WorkspaceKey {
        backend: backend(),
        workspace: WorkspaceId::parse("captured").unwrap(),
    }
}

pub(crate) fn bootstrap_for(service: &ServiceId) -> WireBootstrap {
    let mut capabilities = WireCapabilities::catalog();
    capabilities.features.push(FEATURE_FILE_CREATE.into());
    WireBootstrap {
        schema: WIRE_SCHEMA_VERSION,
        service: WireServiceId {
            backend: WireBackendId {
                value: service.backend.as_str().into(),
            },
            epoch: service.epoch,
        },
        capabilities,
        can_manage_host: true,
        can_manage_pairing: true,
        route_revision: 0,
        host_info: Default::default(),
    }
}

pub(crate) fn authority() -> FileOperationAuthority {
    FileOperationAuthority {
        service_epoch: 7,
        root: FileObjectIdentity::Unix {
            device: 1,
            inode: 2,
        },
        parent: FileObjectIdentity::Unix {
            device: 1,
            inode: 3,
        },
        parent_relative: "canonical".into(),
    }
}

pub(crate) fn capture_reply(scope: WireFileCreateScope) -> Outcome {
    completed(WireFileCreateReply {
        schema: WIRE_SCHEMA_VERSION,
        value: WireFileCreateValue::Captured {
            scope,
            grant: 8,
            authority: (&authority()).into(),
        },
    })
}

pub(crate) fn receipt(intent: FileOperationIntent) -> FileOperationRecord {
    FileOperationRecord {
        intent,
        revision: 3,
        status: FileOperationStatus::Completed {
            entry: FileObjectIdentity::Unix {
                device: 1,
                inode: 4,
            },
        },
    }
}

pub(crate) fn original_reply(record: &FileOperationRecord) -> Outcome {
    completed(WireFileCreateReply {
        schema: WIRE_SCHEMA_VERSION,
        value: WireFileCreateValue::Original {
            key: (&record.intent.key).into(),
            record: Some(record.into()),
        },
    })
}
