//! Local nearby-host discovery and client-side pairing polling bridge.

use std::{cell::RefCell, rc::Rc, sync::mpsc};

use crate::{
    ipc::{CompletedPairing, DiscoveredHost},
    runtime::Connection,
};

thread_local! {
    pub(super) static CLIENT_PAIRING: RefCell<ClientPairingBridge> =
        RefCell::new(ClientPairingBridge::default());
}

#[derive(Default)]
pub(super) struct ClientPairingBridge {
    pub(super) discovering: bool,
    pub(super) hosts: Vec<DiscoveredHost>,
    pub(super) waiting_host: Option<String>,
    pub(super) completed_host: Option<String>,
    pub(super) error: Option<String>,
    pub(super) discover_rx: Option<mpsc::Receiver<Vec<DiscoveredHost>>>,
    pub(super) pair_rx: Option<(String, mpsc::Receiver<Result<CompletedPairing, String>>)>,
    pub(super) connect_rx: Option<(String, mpsc::Receiver<Result<(), String>>)>,
}

impl ClientPairingBridge {
    pub(super) fn reset(&mut self) {
        self.discovering = false;
        self.hosts.clear();
        self.waiting_host = None;
        self.completed_host = None;
        self.error = None;
        self.discover_rx = None;
        self.pair_rx = None;
        self.connect_rx = None;
    }

    pub(super) fn poll(&mut self, connection: Option<&Rc<Connection>>) {
        if let Some(rx) = self.discover_rx.as_ref() {
            match rx.try_recv() {
                Ok(found) => {
                    self.discover_rx = None;
                    self.discovering = false;
                    self.hosts = found;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.discover_rx = None;
                    self.discovering = false;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        let paired = self
            .pair_rx
            .as_ref()
            .and_then(|(_, rx)| match rx.try_recv() {
                Ok(result) => Some(Ok(result)),
                Err(mpsc::TryRecvError::Disconnected) => Some(Err(())),
                Err(mpsc::TryRecvError::Empty) => None,
            });
        if let Some(outcome) = paired {
            let (label, _) = self.pair_rx.take().expect("checked pair_rx");
            match outcome {
                Ok(Ok(completed)) => {
                    let Some(connection) = connection else {
                        self.waiting_host = None;
                        self.error = Some("Client connection unavailable".to_owned());
                        return;
                    };
                    match connection
                        .add_paired_and_connect(completed.draft, completed.expected_backend)
                    {
                        Ok(reply) => {
                            let host_label = if completed.host_name.trim().is_empty() {
                                label
                            } else {
                                completed.host_name
                            };
                            self.connect_rx = Some((host_label, reply));
                        }
                        Err(err) => {
                            self.waiting_host = None;
                            self.error = Some(err);
                        }
                    }
                }
                Ok(Err(err)) => {
                    self.waiting_host = None;
                    self.error = Some(err);
                }
                Err(()) => {
                    self.waiting_host = None;
                    self.error = Some("Pairing task exited unexpectedly".to_owned());
                }
            }
        }
        let connected = self
            .connect_rx
            .as_ref()
            .and_then(|(_, rx)| match rx.try_recv() {
                Ok(result) => Some(Ok(result)),
                Err(mpsc::TryRecvError::Disconnected) => Some(Err(())),
                Err(mpsc::TryRecvError::Empty) => None,
            });
        if let Some(outcome) = connected {
            let (label, _) = self.connect_rx.take().expect("checked connect_rx");
            self.waiting_host = None;
            match outcome {
                Ok(Ok(())) => {
                    self.completed_host = Some(label);
                    self.error = None;
                }
                Ok(Err(err)) => {
                    self.error = Some(err);
                }
                Err(()) => {
                    self.error = Some("Daemon profiles unavailable".to_owned());
                }
            }
        }
    }

    pub(super) fn to_json(&self) -> String {
        let hosts: Vec<_> = self
            .hosts
            .iter()
            .map(|h| {
                serde_json::json!({
                    "hostName": h.host_name,
                    "pin": h.pin,
                    "port": h.port,
                    "endpoints": h.endpoints,
                })
            })
            .collect();
        serde_json::json!({
            "discovering": self.discovering,
            "hosts": hosts,
            "waitingHost": self.waiting_host,
            "completedHost": self.completed_host,
            "error": self.error,
        })
        .to_string()
    }
}
