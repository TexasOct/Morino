//! Owns the optional loopback listener and all of its activation-scoped trust.
use std::{
    fs::{self, OpenOptions},
    io,
    net::Ipv4Addr,
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
    time::Duration,
};

use octarium_protocol::{OperationRequest, Outcome};
use octarium_transport::loopback_tls;
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    error::{WireBackendError, WireErrorCode},
    local_tls::{
        WireLocalTlsEnroll, WireLocalTlsEnrollment, WireLocalTlsSettings, WireLocalTlsStatus,
    },
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{mpsc, mpsc::error::TrySendError, oneshot, watch},
    time::Instant,
};

use crate::{
    backend::state::DaemonState,
    ipc::outcome::{completed, failed},
};

/// Requests reach this queue only through the authenticated local Unix lane.
pub(crate) struct Control(mpsc::Sender<Request>);

impl Control {
    fn submit<T>(
        &self,
        make: impl FnOnce(oneshot::Sender<Result<T, WireBackendError>>) -> Request,
    ) -> Result<T, WireBackendError> {
        let (reply, receipt) = oneshot::channel();
        self.0.try_send(make(reply)).map_err(|error| match error {
            TrySendError::Full(_) => {
                WireBackendError::new(WireErrorCode::Busy, "secure listener is busy")
            }
            TrySendError::Closed(_) => unavailable(),
        })?;
        // Business dispatch runs on the daemon blocking executor. The accept
        // loop owns the actual socket and responds only after applying a change.
        receipt.blocking_recv().map_err(|_| unavailable())?
    }
}

enum Request {
    Settings(
        Option<bool>,
        oneshot::Sender<Result<WireLocalTlsStatus, WireBackendError>>,
    ),
    Enroll(
        Vec<u8>,
        oneshot::Sender<Result<WireLocalTlsEnrollment, WireBackendError>>,
    ),
}

pub(crate) struct Service {
    marker: PathBuf,
    requests: mpsc::Receiver<Request>,
    active: Option<Active>,
}

struct Active {
    listener: TcpListener,
    port: u16,
    identity: loopback_tls::Server,
    stop: watch::Sender<bool>,
    accept_after: Instant,
}

impl Active {
    fn bind() -> io::Result<Self> {
        let identity = loopback_tls::Server::generate()?;
        // The kernel selects a free port. There is no user-selected address,
        // no port race, and no fallback to a wildcard or plaintext listener.
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener: TcpListener::from_std(listener)?,
            port,
            identity,
            stop: watch::channel(false).0,
            accept_after: Instant::now(),
        })
    }
}

impl Drop for Active {
    fn drop(&mut self) {
        self.stop.send_replace(true);
    }
}

pub(crate) struct Peer {
    pub socket: TcpStream,
    pub acceptor: loopback_tls::Acceptor,
    pub stop: watch::Receiver<bool>,
}

impl Service {
    pub(crate) fn new(marker: PathBuf) -> (Control, Self) {
        let (control, requests) = mpsc::channel(8);
        (
            Control(control),
            Self {
                marker,
                requests,
                active: None,
            },
        )
    }

    pub(crate) fn restore(&mut self) {
        if let Err(error) = self.restore_enabled() {
            // An optional listener must not make the private management lane
            // unavailable. Report the actual off state, not the stored intent.
            eprintln!("could not restore the secure listener: {error}");
        }
    }

    fn restore_enabled(&mut self) -> io::Result<()> {
        match fs::symlink_metadata(&self.marker) {
            Ok(meta) if meta.is_file() => self.active = Some(Active::bind()?),
            Ok(_) => return Err(io::Error::other("invalid secure listener setting")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
        Ok(())
    }

    pub(crate) async fn next(&mut self) -> Option<Peer> {
        tokio::select! {
            biased;
            Some(request) = self.requests.recv() => {
                self.apply(request);
                None
            }
            socket = async {
                let active = self.active.as_ref().expect("active listener");
                if active.accept_after > Instant::now() {
                    tokio::time::sleep_until(active.accept_after).await;
                }
                active.listener.accept().await
            }, if self.active.is_some() => {
                let active = self.active.as_mut().expect("active listener");
                match socket {
                    Ok((socket, _)) => {
                        Some(Peer { socket, acceptor: active.identity.acceptor(), stop: active.stop.subscribe() })
                    }
                    Err(error) => {
                        // A transient socket error must not revoke active peers
                        // or undo the user's opt-in. Back off without delaying control.
                        eprintln!("secure listener accept failed: {error}");
                        active.accept_after = Instant::now() + Duration::from_secs(1);
                        None
                    }
                }
            }
            else => std::future::pending().await,
        }
    }

    fn apply(&mut self, request: Request) {
        match request {
            Request::Settings(enabled, reply) => {
                let result = enabled.map_or(Ok(()), |enabled| self.set_enabled(enabled));
                let _ = reply.send(result.map(|()| WireLocalTlsStatus {
                    schema: WIRE_SCHEMA_VERSION,
                    enabled: self.active.is_some(),
                }));
            }
            Request::Enroll(csr, reply) => {
                let _ = reply.send(self.enroll(&csr));
            }
        }
    }

    fn set_enabled(&mut self, enabled: bool) -> Result<(), WireBackendError> {
        let result = if enabled {
            if self.active.is_some() {
                return Ok(());
            }
            self.enable()
        } else {
            // Fail closed even when the saved setting cannot be removed. Status
            // reads report the live state; the write still reports the disk error.
            self.active = None;
            match fs::remove_file(&self.marker) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                result => result,
            }
        };
        result.map_err(|error| {
            eprintln!("could not apply the secure listener setting: {error}");
            WireBackendError::new(
                WireErrorCode::WriteFailed,
                "could not apply the secure listener setting",
            )
        })
    }

    fn enable(&mut self) -> io::Result<()> {
        let active = Active::bind()?;
        // Persist only the opt-in. If saving fails, drop the candidate; it
        // never starts accepting connections and no private key goes to disk.
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&self.marker)
        {
            Ok(_) => (),
            Err(error)
                if error.kind() == io::ErrorKind::AlreadyExists
                    && fs::symlink_metadata(&self.marker)?.is_file() => {}
            Err(error) => return Err(error),
        }
        self.active = Some(active);
        Ok(())
    }

    fn enroll(&self, csr: &[u8]) -> Result<WireLocalTlsEnrollment, WireBackendError> {
        let active = self.active.as_ref().ok_or_else(|| {
            WireBackendError::new(WireErrorCode::Rejected, "the secure listener is off")
        })?;
        Ok(WireLocalTlsEnrollment {
            schema: WIRE_SCHEMA_VERSION,
            port: active.port,
            server_cert: active.identity.certificate().to_vec(),
            client_cert: active
                .identity
                .issue(csr)
                .map_err(|_| WireBackendError::invalid("invalid local TLS certificate request"))?,
        })
    }
}

fn unavailable() -> WireBackendError {
    WireBackendError::unsupported(
        "the secure listener requires a private Unix management endpoint without legacy TCP",
    )
}

fn control(state: &DaemonState) -> Result<&Control, WireBackendError> {
    state.local_tls.as_ref().ok_or_else(unavailable)
}

pub(crate) fn settings(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let Ok(request) = serde_json::from_value::<WireLocalTlsSettings>(request.arguments.clone())
    else {
        return failed(WireBackendError::invalid("invalid secure listener setting"));
    };
    let result = state
        .check_host_service(request.schema, &request.service)
        .and_then(|()| control(state)?.submit(|reply| Request::Settings(request.enabled, reply)));
    match result {
        Ok(status) => completed(&status),
        Err(error) => failed(error),
    }
}

pub(crate) fn enroll(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let Ok(request) = serde_json::from_value::<WireLocalTlsEnroll>(request.arguments.clone())
    else {
        return failed(WireBackendError::invalid("invalid local TLS enrollment"));
    };
    let result = state
        .check_host_service(request.schema, &request.service)
        .and_then(|()| control(state)?.submit(|reply| Request::Enroll(request.csr, reply)));
    match result {
        Ok(enrollment) => completed(&enrollment),
        Err(error) => failed(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn secure_listener_fails_closed_when_the_setting_cannot_be_saved() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("enabled");
        let (_control, mut service) = Service::new(marker.clone());
        fs::create_dir(&marker).unwrap();
        assert!(service.set_enabled(true).is_err());
        assert!(service.active.is_none());

        fs::remove_dir(&marker).unwrap();
        service.set_enabled(true).unwrap();
        let stop = service.active.as_ref().unwrap().stop.subscribe();
        fs::remove_file(&marker).unwrap();
        fs::create_dir(&marker).unwrap();
        assert!(service.set_enabled(false).is_err());
        assert!(service.active.is_none());
        assert!(*stop.borrow());
    }
}
