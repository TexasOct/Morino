//! Native Codex product identity and launch selection.
use std::sync::Arc;

use octarium_agent_protocol::{
    AgentCapabilities, AgentFactory, AgentIdentity, AgentKey, AgentProfile, AgentRegistration,
    AgentRuntimeHost, AgentVersion, Capability, SessionRecoverySupport,
    WorkspaceReservationInputPolicy,
};
use octarium_codex::{CodexCatalog, CodexConfig, CodexHost, KEY, MAX_PROMPT_BYTES};
use tokio::runtime::Handle;

use super::follow_up;

struct Profile;
impl AgentProfile for Profile {
    fn identity(&self) -> AgentIdentity {
        AgentIdentity {
            key: AgentKey::new(KEY),
            display_name: "Codex".into(),
            version: AgentVersion::default(),
        }
    }
    fn workspace_reservation_input_policy(&self) -> Option<WorkspaceReservationInputPolicy> {
        Some(WorkspaceReservationInputPolicy {
            max_text_bytes: Some(MAX_PROMPT_BYTES),
        })
    }
    fn capabilities(&self) -> AgentCapabilities {
        follow_up::capabilities_with_steering(AgentCapabilities::none())
            .with(Capability::StreamingDeltas)
            .with(Capability::UsageReporting)
            .with(Capability::SavedHistory)
            .with(Capability::ToolEvents)
            .with(Capability::ModelSwitch)
            .with(Capability::ThinkingLevels)
            .with(Capability::SessionRename)
            .with(Capability::OfflineModelCatalog)
            .with(Capability::Approvals)
            .with(Capability::SessionOptions)
            .with(Capability::ExtensionUi)
    }
    fn recovery_support(&self) -> SessionRecoverySupport {
        SessionRecoverySupport {
            exact_native_load: true,
            history_replay: false,
            live_reattach: false,
        }
    }
}
struct Factory(CodexConfig, Option<Handle>);
impl AgentFactory for Factory {
    fn host(&self) -> Box<dyn AgentRuntimeHost> {
        let host = CodexHost::new(self.0.clone());
        let host = match &self.1 {
            Some(runtime) => host.with_runtime(runtime.clone()),
            None => host,
        };
        follow_up::wrap_with_steering(host, CodexHost::validate_prompt, |turn| {
            turn["turn"]["status"] == "failed"
        })
    }
}
pub(crate) fn registration_on(config: CodexConfig, runtime: Option<Handle>) -> AgentRegistration {
    AgentRegistration::new(
        Arc::new(Profile),
        Arc::new(Factory(config.clone(), runtime)),
    )
    .with_catalog(Arc::new(CodexCatalog::new(config)))
}
