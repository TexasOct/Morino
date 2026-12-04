//! Explicit local TLS attachment. The owner-only Unix lane is the trust root
//! and stays independent of the optional listener. There is no fallback dial.
use std::{
    path::PathBuf,
    sync::{Arc, mpsc},
    time::Duration,
};

use octarium_api::ServiceId;
use octarium_protocol::{ClientIdentity, OutputGrant, OutputMessage};
use octarium_transport::{OutputConnector, OutputLane, Transport, TransportError, loopback_tls};
use octarium_wire::{
    local_tls::{OPERATION_LOCAL_TLS_ENROLL, WireLocalTlsEnroll, WireLocalTlsEnrollment},
    schema_is_supported,
};

use crate::ipc::{
    BusinessConnection, BusinessConnector, ClientControl, RemoteClient, RemoteError, hello,
};

impl ClientControl {
    /// Read or set the optional listener through this exact management lane.
    pub(crate) fn local_tls_settings(
        &self,
        service: &ServiceId,
        enabled: Option<bool>,
    ) -> Result<bool, RemoteError> {
        let lane = self.registry_client_at(service)?;
        Ok(octarium_client_ipc::local_tls::settings(
            &lane.requests,
            lane.schema(),
            service,
            enabled,
        )?)
    }

    /// Attach over TLS after enrolling through the private local Unix socket.
    /// Enrollment never sends the client's private key to the daemon. All
    /// later lanes use the same trust and service until a fresh enrollment.
    pub fn connect_local_tls(
        socket: impl Into<PathBuf>,
        client_name: impl Into<String>,
        client_version: impl Into<String>,
    ) -> Result<Self, RemoteError> {
        let identity = ClientIdentity {
            name: client_name.into(),
            version: client_version.into(),
        };
        let unix = Self::connect_socket(socket, identity.name.clone(), identity.version.clone())?;
        let service = unix.daemon_service_id()?;
        let lane = unix.registry_client_at(&service)?;
        let (key, csr) = loopback_tls::ClientKey::generate().map_err(TransportError::Io)?;
        let enrollment: WireLocalTlsEnrollment = lane.call(
            OPERATION_LOCAL_TLS_ENROLL,
            serde_json::to_value(WireLocalTlsEnroll {
                schema: lane.schema(),
                service: (&service).into(),
                csr,
            })?,
        )?;
        require_schema(enrollment.schema)?;
        let client = key
            .enroll(
                enrollment.port,
                enrollment.server_cert,
                enrollment.client_cert,
            )
            .map_err(TransportError::Io)?;
        Self::connect_with_connector(Arc::new(Connector {
            tls: Arc::new(TlsLane(client)),
            service,
            identity,
        }))
    }
}

fn require_schema(schema: u32) -> Result<(), RemoteError> {
    if schema_is_supported(schema) {
        Ok(())
    } else {
        Err(RemoteError::Operation(octarium_api::BackendError::new(
            octarium_api::ErrorCode::Unsupported,
            "unsupported secure listener schema",
        )))
    }
}

struct TlsLane(loopback_tls::Client);

impl TlsLane {
    fn dial(&self) -> Result<OutputLane, TransportError> {
        // Synchronous connectors run off the UI. Run the handshake and relay
        // on the independent IO reactor, not the caller's business runtime.
        use tokio::runtime::{Handle, RuntimeFlavor};

        let client = self.0.clone();
        let (sender, receiver) = mpsc::sync_channel(1);
        crate::async_runtime::io_runtime().spawn(async move {
            let _ = sender.send(client.connect(Duration::from_secs(2)).await);
        });
        let wait = || receiver.recv().map_err(|_| TransportError::Closed)?;
        if Handle::try_current()
            .is_ok_and(|handle| handle.runtime_flavor() == RuntimeFlavor::MultiThread)
        {
            tokio::task::block_in_place(wait)
        } else {
            wait()
        }
    }
}

impl OutputConnector for TlsLane {
    fn connect(&self, grant: OutputGrant) -> Result<OutputLane, TransportError> {
        let frame = OutputMessage::Bind {
            grant,
            credential: Vec::new(),
        }
        .encode()
        .map_err(|_| TransportError::Closed)?;
        let mut lane = self.dial()?;
        // A grant is consumed on its first bind; do not retry after a write.
        lane.send(&frame)?;
        Ok(lane)
    }
}

struct Connector {
    tls: Arc<TlsLane>,
    service: ServiceId,
    identity: ClientIdentity,
}

impl BusinessConnector for Connector {
    fn connect(&self) -> Result<BusinessConnection, RemoteError> {
        let (client, bootstrap) = RemoteClient::connect_lane_at(
            self.tls.dial()?,
            &hello(&self.identity.name, &self.identity.version),
            Some(self.tls.clone()),
            Some(&self.service),
        )?;
        Ok(BusinessConnection { client, bootstrap })
    }
}
