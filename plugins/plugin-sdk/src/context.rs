//! Lightweight host metadata passed to Rust plugin lifecycle hooks.

/// Read-only description of the active host runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RustHostContext {
    /// Host backend identifier (`appkit`, `gpui`, or `ios`).
    pub host: String,
    /// Operating system identifier (`macos`, `ios`, `linux`, `windows`, etc.).
    pub platform: String,
}

impl RustHostContext {
    /// Creates a new host context descriptor.
    pub fn new(host: impl Into<String>, platform: impl Into<String>) -> Self {
        Self {
            host: host.into(),
            platform: platform.into(),
        }
    }
}
