//! Reusable ACP runtime and captured discovery mechanisms.
//! Product profiles, launch defaults and registration belong to octarium-daemon.
mod catalog;
mod controls;
mod host;
mod product;
use octarium_agent_protocol::custody::inputs as queue;
mod runtime;

pub use catalog::Catalog;
pub use host::AcpHost;
pub use product::{AutoApproveSpec, Product};

/// Product key of the Codex ACP registration (see [`Product`]).
pub const KEY: &str = "codex-acp";

#[cfg(test)]
pub(crate) const TEST_PRODUCT: Product = Product::new(
    KEY,
    ".codex",
    Some("CODEX_HOME"),
    &["PATH", "CODEX_PATH", "CODEX_HOME", "HOME"],
);
