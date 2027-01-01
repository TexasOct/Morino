//! Native daemon dialing helpers owned by the IPC layer.
mod daemon;
mod host_paths;
mod local;
mod local_tls;
mod pairing;
pub use daemon::LocalDaemon;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub(crate) use local::connect_local;
#[cfg(any(target_os = "ios", target_os = "android"))]
pub(crate) use local::connect_local_at;
pub use local::hello_for_socket;
pub(crate) use pairing::DeviceRoutesStream;
#[cfg(feature = "service-tests")]
pub use pairing::pair_with_host_with_relay;
pub use pairing::{
    CompletedPairing, DiscoveredHost, PairInput, default_device_name, discover_host_by_pin,
    discover_nearby_hosts, pair_with_host, pair_with_host_with_relays, parse_host_port_override,
};
