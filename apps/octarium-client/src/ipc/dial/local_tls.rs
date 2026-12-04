//! Explicit local TLS attachment. The owner-only Unix lane is the trust root
//! and stays independent of the optional listener. There is no fallback dial.
use std::{path::PathBuf, sync::Arc};

use octarium_api::ServiceId;
use octarium_client_ipc::local_tls::{EnrollError, TlsLane};
use octarium_protocol::ClientIdentity;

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
        let tls =
            TlsLane::enroll(&lane.requests, lane.schema(), &service).map_err(
                |error| match error {
                    EnrollError::Request(error) => RemoteError::from(error),
                    EnrollError::Transport(error) => RemoteError::from(error),
                },
            )?;
        Self::connect_with_connector(Arc::new(Connector {
            tls: Arc::new(tls),
            service,
            identity,
        }))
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
