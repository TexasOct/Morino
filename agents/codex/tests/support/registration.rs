//! Test-only composition for exercising the native adapter through Backend.
//! Product profile and launch defaults are supplied by octarium-daemon.
use std::sync::Arc;

use octarium_agent_protocol::{
    AgentCapabilities, AgentFactory, AgentIdentity, AgentKey, AgentProfile, AgentRegistration,
    AgentRuntimeHost, AgentVersion, Capability,
};
use octarium_codex::{CodexCatalog, CodexConfig, CodexHost};
struct Profile;
impl AgentProfile for Profile {
    fn identity(&self) -> AgentIdentity {
        AgentIdentity {
            key: AgentKey::new(octarium_codex::KEY),
            display_name: "Codex adapter fixture".into(),
            version: AgentVersion::default(),
        }
    }
    fn capabilities(&self) -> AgentCapabilities {
        [
            Capability::StreamingDeltas,
            Capability::UsageReporting,
            Capability::SavedHistory,
            Capability::ToolEvents,
            Capability::ModelSwitch,
            Capability::ThinkingLevels,
            Capability::SessionRename,
            Capability::OfflineModelCatalog,
            Capability::Approvals,
            Capability::SessionOptions,
            Capability::ExtensionUi,
        ]
        .into_iter()
        .fold(AgentCapabilities::none(), |set, capability| {
            set.with(capability)
        })
    }
    fn recovery_support(&self) -> octarium_agent_protocol::SessionRecoverySupport {
        octarium_agent_protocol::SessionRecoverySupport {
            exact_native_load: true,
            history_replay: false,
            live_reattach: true,
        }
    }
}
struct Factory(CodexConfig);
impl AgentFactory for Factory {
    fn host(&self) -> Box<dyn AgentRuntimeHost> {
        Box::new(CodexHost::new(self.0.clone()))
    }
}
pub fn registration(config: CodexConfig) -> AgentRegistration {
    AgentRegistration::new(Arc::new(Profile), Arc::new(Factory(config.clone())))
        .with_catalog(Arc::new(CodexCatalog::new(config)))
}
