//! Agent directory: which agents exist, their durable session bindings and the
//! project/session-scoped settings a caller may read. Desktop supplies the
//! implementations; callers see descriptors, never concrete adapters.

mod directory;
mod settings;

#[cfg(any(test, feature = "test-support"))]
#[path = "../tests/support/test_support.rs"]
pub mod test_support;

#[cfg(test)]
mod tests;

pub use directory::AgentDirectory;
pub use settings::settings_snapshot;
