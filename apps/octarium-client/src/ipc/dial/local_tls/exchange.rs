//! Settings and enrollment through the authenticated local management lane.
use std::{sync::mpsc, time::Duration};

use octarium_api::{BackendError, ErrorCode, ServiceId};
use octarium_protocol::{OutputGrant, OutputMessage};
use octarium_transport::{OutputConnector, OutputLane, Transport, TransportError, loopback_tls};
use octarium_wire::{
    local_tls::{
        OPERATION_LOCAL_TLS_ENROLL, OPERATION_LOCAL_TLS_SETTINGS, WireLocalTlsEnroll,
        WireLocalTlsEnrollment, WireLocalTlsSettings, WireLocalTlsStatus,
    },
    schema_is_supported,
};

use octarium_ui_core::ipc::request::{RequestError, Requests};

pub fn settings(
    requests: &Requests,
    schema: u32,
    service: &ServiceId,
    enabled: Option<bool>,
) -> Result<bool, RequestError> {
    let status: WireLocalTlsStatus = requests.call(
        OPERATION_LOCAL_TLS_SETTINGS,
        serde_json::to_value(WireLocalTlsSettings {
            schema,
            service: service.into(),
            enabled,
        })?,
    )?;
    require_schema(status.schema)?;
    Ok(status.enabled)
}

fn require_schema(schema: u32) -> Result<(), RequestError> {
    if schema_is_supported(schema) {
        Ok(())
    } else {
        Err(RequestError::Operation(BackendError::new(
            ErrorCode::Unsupported,
            "unsupported secure listener schema",
        )))
    }
}

#[derive(Debug)]
pub enum EnrollError {
    Request(RequestError),
    Transport(TransportError),
}

pub struct TlsLane(loopback_tls::Client);

impl TlsLane {
    pub fn enroll(
        requests: &Requests,
        schema: u32,
        service: &ServiceId,
    ) -> Result<Self, EnrollError> {
        let (key, csr) = loopback_tls::ClientKey::generate()
            .map_err(|error| EnrollError::Transport(TransportError::Io(error)))?;
        let arguments = serde_json::to_value(WireLocalTlsEnroll {
            schema,
            service: service.into(),
            csr,
        })
        .map_err(|error| EnrollError::Request(error.into()))?;
        let enrollment: WireLocalTlsEnrollment = requests
            .call(OPERATION_LOCAL_TLS_ENROLL, arguments)
            .map_err(EnrollError::Request)?;
        require_schema(enrollment.schema).map_err(EnrollError::Request)?;
        let client = key
            .enroll(
                enrollment.port,
                enrollment.server_cert,
                enrollment.client_cert,
            )
            .map_err(|error| EnrollError::Transport(TransportError::Io(error)))?;
        Ok(Self(client))
    }

    pub fn dial(&self) -> Result<OutputLane, TransportError> {
        use tokio::runtime::{Handle, RuntimeFlavor};

        // The handshake and relay run on the IO reactor, independently of the
        // business caller waiting for them.
        let client = self.0.clone();
        let (sender, receiver) = mpsc::sync_channel(1);
        octarium_ui_core::ipc::async_runtime::io_runtime().spawn(async move {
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
        // A grant is consumed on its first bind.
        lane.send(&frame)?;
        Ok(lane)
    }
}
