//! The daemon's one production composition of built-in agents.
//!
//! Agent registrations are chosen once in the process that executes sessions.
//! A client never composes this list: it learns the served agents from the
//! backend and may choose only among them.
use morino_claude::ClaudeConfig;
use morino_codex::CodexConfig;
use tokio::runtime::Handle;
mod fixture;
pub(crate) mod process_host;
mod products;

use std::sync::Arc;

use morino_agent_protocol::{AgentKey, AgentRegistry, process_host::ProcessHost};
use morino_host::RuntimeDependencies;

/// Builds the registry the daemon executes.
#[cfg(test)]
pub fn registry() -> AgentRegistry {
    registry_with_runtime(None, None)
}

/// Builds a dedicated registry for isolated HostAgent naming without attaching
/// the supervisor process host, keeping naming children off supervisor IPC and
/// handoff inventory.
pub(crate) fn registry_for_naming(runtime: Handle) -> AgentRegistry {
    registry_with_runtime(Some(runtime), None)
}

fn registry_with_runtime(
    runtime: Option<Handle>,
    process_host: Option<Arc<dyn ProcessHost>>,
) -> AgentRegistry {
    let mut registry = AgentRegistry::new();
    if fixture::requested() {
        registry
            .register(fixture::registration())
            .expect("unique fixture agent");
        return registry;
    }
    registry
        .register(products::pi::registration_on(
            runtime.clone(),
            process_host.clone(),
        ))
        .expect("unique built-in agent");
    let mut codex_config = CodexConfig::default();
    if let Some(host) = &process_host {
        codex_config = codex_config.with_process_host(Arc::clone(host));
    }
    registry
        .register(products::codex::registration_on(
            codex_config,
            runtime.clone(),
        ))
        .expect("unique built-in agent");
    let mut claude_config = ClaudeConfig::default();
    if let Some(host) = &process_host {
        claude_config = claude_config.with_process_host(Arc::clone(host));
    }
    registry
        .register(products::claude::registration_on(claude_config))
        .expect("unique built-in agent");
    registry
        .register(products::agy::registration_on(runtime, process_host))
        .expect("unique built-in agent");
    registry
}

/// Builds the runtime that executes the daemon registry. Sessions open with Pi
/// unless the caller selects another registered agent.
#[cfg(test)]
pub fn dependencies() -> RuntimeDependencies {
    dependencies_with_runtime(None, None)
}

pub fn dependencies_on_with_host(
    runtime: Handle,
    process_host: Option<Arc<dyn ProcessHost>>,
) -> RuntimeDependencies {
    dependencies_with_runtime(Some(runtime), process_host)
}

fn dependencies_with_runtime(
    runtime: Option<Handle>,
    process_host: Option<Arc<dyn ProcessHost>>,
) -> RuntimeDependencies {
    let legacy = if fixture::requested() {
        AgentKey::new(fixture::KEY)
    } else {
        AgentKey::new(morino_pi::agent::KEY)
    };
    RuntimeDependencies::from_registry(registry_with_runtime(runtime, process_host), legacy)
        .expect("built-in agents have catalogs")
}

#[cfg(test)]
pub(crate) fn fixture_dependencies() -> RuntimeDependencies {
    RuntimeDependencies::from_registration(fixture::registration()).expect("fixture has a catalog")
}

#[cfg(test)]
mod tests;
