//! Interactive session protocols: permission decisions, extension requests,
//! and subagent inspections.

pub(crate) mod extensions;
pub(crate) mod inspections;
pub(crate) mod permissions;

pub use extensions::{ExtensionIntent, ExtensionTarget, ExtensionView};
pub use permissions::{DecisionIntent, PermissionTarget, PermissionView};
