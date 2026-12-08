//! Test-only assembly of an ACP adapter under a captured catalog authority.
use std::sync::Arc;

use agent_client_protocol::AcpAgentConfig;
pub use octarium_acp::agent::KEY;
use octarium_acp::agent::{AcpHost, AutoApproveSpec, Catalog, Product};
use octarium_agent_protocol::*;
pub const DISPLAY_NAME: &str = "ACP adapter fixture";
pub const PRODUCT: Product = Product::new(
    KEY,
    ".codex",
    Some("CODEX_HOME"),
    &["PATH", "CODEX_PATH", "CODEX_HOME", "HOME"],
);
struct Profile;
impl AgentProfile for Profile {
    fn identity(&self) -> AgentIdentity {
        AgentIdentity {
            key: AgentKey::new(KEY),
            display_name: DISPLAY_NAME.into(),
            version: AgentVersion::default(),
        }
    }
    fn capabilities(&self) -> AgentCapabilities {
        [
            Capability::SavedHistory,
            Capability::StreamingDeltas,
            Capability::ToolEvents,
            Capability::ModelSwitch,
            Capability::ThinkingLevels,
            Capability::SessionOptions,
            Capability::Approvals,
            Capability::CommandTargets,
            Capability::QueueFollowUp,
            Capability::QueueControl,
            Capability::QueueResume,
        ]
        .into_iter()
        .fold(AgentCapabilities::none(), |set, capability| {
            set.with(capability)
        })
    }
    fn settings_discovery(&self) -> SettingsDiscovery {
        SettingsDiscovery::Session
    }
}
struct Factory(AcpAgentConfig, Catalog);
impl AgentFactory for Factory {
    fn host(&self) -> Box<dyn AgentRuntimeHost> {
        Box::new(AcpHost::with_catalog(self.0.clone(), self.1.clone()))
    }
}
pub fn registration(config: AcpAgentConfig) -> AgentRegistration {
    let catalog = Catalog::new(PRODUCT, config.clone());
    AgentRegistration::new(
        Arc::new(Profile),
        Arc::new(Factory(config, catalog.clone())),
    )
    .with_catalog(Arc::new(catalog))
}

#[allow(dead_code)]
pub fn registration_with_auto_approve(config: AcpAgentConfig) -> AgentRegistration {
    let product = PRODUCT.with_auto_approve(
        AutoApproveSpec::new("turbo", "Turbo")
            .with_description("Run all commands without restrictions.")
            .with_companion_mode("auto")
            .with_restricted_modes(&["plan"]),
    );
    let catalog = Catalog::new(product, config.clone());
    AgentRegistration::new(
        Arc::new(Profile),
        Arc::new(Factory(config, catalog.clone())),
    )
    .with_catalog(Arc::new(catalog))
}
