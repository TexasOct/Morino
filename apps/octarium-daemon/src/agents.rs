//! The daemon's one production composition of built-in agents.
//!
//! Agent registrations are chosen once in the process that executes sessions.
//! A client never composes this list: it learns the served agents from the
//! backend and may choose only among them.
mod fixture;
mod products;

use octarium_agent_protocol::{AgentKey, AgentRegistry};
use octarium_host::RuntimeDependencies;

/// Builds the registry the daemon executes.
#[cfg(test)]
pub fn registry() -> AgentRegistry {
    registry_with_runtime(None)
}

fn registry_with_runtime(runtime: Option<tokio::runtime::Handle>) -> AgentRegistry {
    let mut registry = AgentRegistry::new();
    if fixture::requested() {
        registry
            .register(fixture::registration())
            .expect("unique fixture agent");
        return registry;
    }
    registry
        .register(products::pi::registration_on(runtime.clone()))
        .expect("unique built-in agent");
    registry
        .register(products::codex::registration_on(
            octarium_codex::CodexConfig::default(),
            runtime.clone(),
        ))
        .expect("unique built-in agent");
    registry
        .register(products::claude::registration_on(
            octarium_claude::ClaudeConfig::default(),
        ))
        .expect("unique built-in agent");
    registry
        .register(products::agy::registration_on(runtime))
        .expect("unique built-in agent");
    registry
}

/// Builds the runtime that executes the daemon registry. Sessions open with Pi
/// unless the caller selects another registered agent.
#[cfg(test)]
pub fn dependencies() -> RuntimeDependencies {
    dependencies_with_runtime(None)
}

pub fn dependencies_on(runtime: tokio::runtime::Handle) -> RuntimeDependencies {
    dependencies_with_runtime(Some(runtime))
}

fn dependencies_with_runtime(runtime: Option<tokio::runtime::Handle>) -> RuntimeDependencies {
    let legacy = if fixture::requested() {
        AgentKey::new(fixture::KEY)
    } else {
        AgentKey::new(octarium_pi::agent::KEY)
    };
    RuntimeDependencies::from_registry(registry_with_runtime(runtime), legacy)
        .expect("built-in agents have catalogs")
}

#[cfg(test)]
pub(crate) fn fixture_dependencies() -> RuntimeDependencies {
    RuntimeDependencies::from_registration(fixture::registration()).expect("fixture has a catalog")
}

#[cfg(test)]
mod tests;
