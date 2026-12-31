//! Interactive session protocols: permission decisions, extension requests,
//! subagent inspections, and child steering.

pub(crate) mod extensions;
pub(crate) mod inspections;
pub(crate) mod permissions;
pub(crate) mod steering;

pub use extensions::{ExtensionIntent, ExtensionTarget, ExtensionView};
pub use permissions::{DecisionIntent, PermissionTarget, PermissionView};
