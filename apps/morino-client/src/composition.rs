//! L5 client composition layer: Rust plugin runtime composition, trait adapters,
//! connection-scoped services, and generic daemon transport routing.

pub(crate) mod daemon_bridge;
pub(crate) mod plugins;
pub(crate) mod services;
