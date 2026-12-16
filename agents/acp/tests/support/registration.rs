//! Test-only assembly of an ACP adapter under a captured catalog authority.
use std::sync::Arc;

use agent_client_protocol::AcpAgentConfig;
pub use octarium_acp::agent::KEY;
use octarium_acp::agent::{AcpHost, Catalog, Product};
use octarium_agent_protocol::{
    AgentCapabilities, AgentFactory, AgentIdentity, AgentKey, AgentProfile, AgentRegistration,
    AgentRuntimeHost, AgentVersion, Capability, SessionRecoverySupport, SettingsDiscovery,
};
pub const DISPLAY_NAME: &str = "ACP adapter fixture";
pub const PRODUCT: Product = Product::new(
    KEY,
    ".codex",
    Some("CODEX_HOME"),
    &["PATH", "CODEX_PATH", "CODEX_HOME", "HOME"],
);
struct Profile(SettingsDiscovery);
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
        self.0
    }
    fn recovery_support(&self) -> SessionRecoverySupport {
        SessionRecoverySupport {
            exact_native_load: true,
            history_replay: true,
            live_reattach: false,
        }
    }
    fn prompt_acceptance_is_authoritative(&self) -> bool {
        false
    }
}
struct Factory(AcpAgentConfig, Catalog);
impl AgentFactory for Factory {
    fn host(&self) -> Box<dyn AgentRuntimeHost> {
        Box::new(AcpHost::with_catalog(self.0.clone(), self.1.clone()))
    }
}
pub fn registration(config: AcpAgentConfig) -> AgentRegistration {
    registration_with_product(config, PRODUCT)
}

#[allow(dead_code)]
pub fn registration_offline(config: AcpAgentConfig) -> AgentRegistration {
    registration_with_product_and_discovery(config, PRODUCT, SettingsDiscovery::Offline)
}

pub fn registration_with_product(config: AcpAgentConfig, product: Product) -> AgentRegistration {
    registration_with_product_and_discovery(config, product, SettingsDiscovery::Session)
}

fn registration_with_product_and_discovery(
    config: AcpAgentConfig,
    product: Product,
    discovery: SettingsDiscovery,
) -> AgentRegistration {
    let catalog = Catalog::new(product, config.clone());
    AgentRegistration::new(
        Arc::new(Profile(discovery)),
        Arc::new(Factory(config, catalog.clone())),
    )
    .with_catalog(Arc::new(catalog))
}
