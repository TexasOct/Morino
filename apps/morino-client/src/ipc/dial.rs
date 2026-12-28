//! Native daemon dialing helpers owned by the IPC layer.
mod daemon;
mod host_paths;
mod local;
mod local_tls;
mod pairing;
pub use daemon::LocalDaemon;
pub(crate) use local::connect_local;
#[cfg(any(target_os = "ios", target_os = "android"))]
pub(crate) use local::connect_local_at;
pub use local::hello_for_socket;
pub use pairing::{
    CompletedPairing, DiscoveredHost, PairInput, default_device_name,
    discover_host_by_pin, discover_nearby_hosts, pair_with_host, pair_with_host_with_relay,
    pair_with_host_with_relays, parse_host_port_override,
};
pub(crate) use pairing::DeviceRoutesStream;
