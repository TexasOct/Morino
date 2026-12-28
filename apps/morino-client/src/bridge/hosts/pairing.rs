//! Continuous nearby-host discovery and client-side pairing polling bridge.
//!
//! Combines Apple Bonjour (`platform::bonjour::BonjourBrowser`, pure-Rust mDNS
//! fallback on non-Apple targets) with periodic `2s` UDP `:47878` probes for the
//! lifetime of the Add Host dialog, surfacing explicit local-network permission
//! states instead of timing out empty.

use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use crate::{
    ipc::{CompletedPairing, DiscoveredHost, discover_nearby_hosts},
    platform::bonjour::{BonjourBrowser, BonjourEvent, DiscoveryPermissionState},
    runtime::Connection,
};

thread_local! {
    pub(super) static CLIENT_PAIRING: RefCell<ClientPairingBridge> =
        RefCell::new(ClientPairingBridge::default());
}

enum DiscoveryMsg {
    Permission(DiscoveryPermissionState),
    Upserted(DiscoveredHost),
    Removed(String),
}

pub(super) struct ClientPairingBridge {
    pub(super) discovering: bool,
    pub(super) permission_state: DiscoveryPermissionState,
    hosts_by_pin: HashMap<String, DiscoveredHost>,
    pub(super) waiting_host: Option<String>,
    pub(super) completed_host: Option<String>,
    pub(super) error: Option<String>,
    discovery_stop: Option<Arc<AtomicBool>>,
    discovery_rx: Option<mpsc::Receiver<DiscoveryMsg>>,
    pub(super) pair_rx: Option<(String, mpsc::Receiver<Result<CompletedPairing, String>>)>,
    pub(super) connect_rx: Option<(String, mpsc::Receiver<Result<(), String>>)>,
}

impl Default for ClientPairingBridge {
    fn default() -> Self {
        Self {
            discovering: false,
            permission_state: DiscoveryPermissionState::Waiting,
            hosts_by_pin: HashMap::new(),
            waiting_host: None,
            completed_host: None,
            error: None,
            discovery_stop: None,
            discovery_rx: None,
            pair_rx: None,
            connect_rx: None,
        }
    }
}

impl ClientPairingBridge {
    pub(super) fn stop_discovery(&mut self) {
        if let Some(stop) = self.discovery_stop.take() {
            stop.store(true, Ordering::Release);
        }
        self.discovery_rx = None;
        self.discovering = false;
    }

    pub(super) fn reset(&mut self) {
        self.stop_discovery();
        self.permission_state = DiscoveryPermissionState::Waiting;
        self.hosts_by_pin.clear();
        self.waiting_host = None;
        self.completed_host = None;
        self.error = None;
        self.pair_rx = None;
        self.connect_rx = None;
    }

    pub(super) fn start_discovery(&mut self) {
        if self.discovering {
            return;
        }
        self.discovering = true;
        self.permission_state = DiscoveryPermissionState::Waiting;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_mdns = stop.clone();
        let stop_udp = stop.clone();
        let (tx, rx) = mpsc::channel::<DiscoveryMsg>();
        let tx_udp = tx.clone();

        // Continuous Bonjour / mDNS stream.
        let _ = thread::Builder::new()
            .name("morino-pair-bonjour".into())
            .spawn(move || {
                let (_browser, bonjour_rx) = BonjourBrowser::start();
                while !stop_mdns.load(Ordering::Acquire) {
                    match bonjour_rx.recv_timeout(Duration::from_millis(200)) {
                        Ok(BonjourEvent::Permission(state)) => {
                            if tx.send(DiscoveryMsg::Permission(state)).is_err() {
                                break;
                            }
                        }
                        Ok(BonjourEvent::Upserted(record)) => {
                            if record.port == 0 || record.pin.trim().is_empty() {
                                continue;
                            }
                            let endpoints: Vec<String> = record
                                .ipv4_addrs
                                .into_iter()
                                .map(|ip| ip.to_string())
                                .collect();
                            let host = DiscoveredHost {
                                host_name: record.host_name,
                                endpoints,
                                port: record.port,
                                pin: record.pin,
                                pairing_active: record.pairing_active,
                                backend_id_short: record.backend_id_short,
                            };
                            if tx.send(DiscoveryMsg::Upserted(host)).is_err() {
                                break;
                            }
                        }
                        Ok(BonjourEvent::Removed { instance_name }) => {
                            if tx.send(DiscoveryMsg::Removed(instance_name)).is_err() {
                                break;
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
            });

        // Periodic 2s UDP :47878 fallback probes.
        let _ = thread::Builder::new()
            .name("morino-pair-udp-probe".into())
            .spawn(move || {
                while !stop_udp.load(Ordering::Acquire) {
                    let found = discover_nearby_hosts(Duration::from_millis(650));
                    for host in found {
                        if tx_udp.send(DiscoveryMsg::Upserted(host)).is_err() {
                            return;
                        }
                    }
                    for _ in 0..14 {
                        if stop_udp.load(Ordering::Acquire) {
                            return;
                        }
                        thread::sleep(Duration::from_millis(100));
                    }
                }
            });

        self.discovery_stop = Some(stop);
        self.discovery_rx = Some(rx);
    }

    pub(super) fn hosts_snapshot(&self) -> Vec<DiscoveredHost> {
        let mut hosts: Vec<DiscoveredHost> = self.hosts_by_pin.values().cloned().collect();
        hosts.sort_by(|a, b| {
            b.pairing_active
                .cmp(&a.pairing_active)
                .then_with(|| a.host_name.cmp(&b.host_name))
        });
        hosts
    }

    pub(super) fn poll(&mut self, connection: Option<&Rc<Connection>>) {
        if let Some(rx) = self.discovery_rx.as_ref() {
            loop {
                match rx.try_recv() {
                    Ok(DiscoveryMsg::Permission(state)) => {
                        self.permission_state = state;
                    }
                    Ok(DiscoveryMsg::Upserted(host)) => {
                        self.permission_state = DiscoveryPermissionState::Granted;
                        self.hosts_by_pin
                            .entry(host.pin.clone())
                            .and_modify(|existing| {
                                existing.host_name = host.host_name.clone();
                                existing.port = host.port;
                                existing.pairing_active = host.pairing_active;
                                if host.backend_id_short.is_some() {
                                    existing.backend_id_short = host.backend_id_short.clone();
                                }
                                for ep in &host.endpoints {
                                    if !existing.endpoints.iter().any(|item| item == ep) {
                                        existing.endpoints.push(ep.clone());
                                    }
                                }
                            })
                            .or_insert(host);
                    }
                    Ok(DiscoveryMsg::Removed(instance_name)) => {
                        self.hosts_by_pin
                            .retain(|_, host| host.host_name != instance_name);
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        self.discovery_rx = None;
                        self.discovering = false;
                        break;
                    }
                }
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
            .hosts_snapshot()
            .into_iter()
            .map(|h| {
                serde_json::json!({
                    "hostName": h.host_name,
                    "pin": h.pin,
                    "port": h.port,
                    "endpoints": h.endpoints,
                    "pairingActive": h.pairing_active,
                    "backendIdShort": h.backend_id_short,
                })
            })
            .collect();
        let permission_state = match self.permission_state {
            DiscoveryPermissionState::Waiting => "waiting",
            DiscoveryPermissionState::Granted => "granted",
            DiscoveryPermissionState::Denied => "denied",
        };
        serde_json::json!({
            "discovering": self.discovering,
            "permissionState": permission_state,
            "hosts": hosts,
            "waitingHost": self.waiting_host,
            "completedHost": self.completed_host,
            "error": self.error,
        })
        .to_string()
    }
}
