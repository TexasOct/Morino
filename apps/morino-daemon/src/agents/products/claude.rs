//! Native Claude Code product identity and launch selection.
use std::sync::Arc;

use morino_agent_protocol::{
    AgentCapabilities, AgentFactory, AgentIdentity, AgentKey, AgentProfile, AgentRegistration,
    AgentRuntimeHost, AgentVersion, SessionRecoverySupport, SettingsDiscovery, ToolDisplayProfile,
    WorkspaceReservationInputPolicy,
};
use morino_claude::{ClaudeCatalog, ClaudeConfig, ClaudeHost, KEY, MAX_PROMPT_BYTES};
use morino_domain::session::subagents::{
    SubagentInspectionRequest, SubagentInspectionTarget,
    observation::{ObservationSteerRequest, ObservationTarget},
};

use super::follow_up;

struct Profile;
impl AgentProfile for Profile {
    fn identity(&self) -> AgentIdentity {
        AgentIdentity {
            key: AgentKey::new(KEY),
            display_name: "Claude Code".into(),
            version: AgentVersion::default(),
        }
    }
    fn capabilities(&self) -> AgentCapabilities {
        follow_up::capabilities_with_steering(morino_claude::capabilities())
    }
    fn settings_discovery(&self) -> SettingsDiscovery {
        // Model discovery is one bounded handshake with the installed CLI; no
        // session is started or resumed.
        SettingsDiscovery::Offline
    }
    fn recovery_support(&self) -> SessionRecoverySupport {
        SessionRecoverySupport {
            exact_native_load: true,
            history_replay: false,
            live_reattach: false,
        }
    }
    fn offline_unmatched_model_falls_back_to_default(&self) -> bool {
        true
    }
    fn workspace_reservation_input_policy(&self) -> Option<WorkspaceReservationInputPolicy> {
        Some(WorkspaceReservationInputPolicy {
            max_text_bytes: Some(MAX_PROMPT_BYTES),
        })
    }
    fn tool_profile(&self) -> ToolDisplayProfile {
        morino_claude::tool_profile()
    }
    fn new_subagent_inspection(
        &self,
        target: SubagentInspectionTarget,
        limit: usize,
    ) -> Result<SubagentInspectionRequest, String> {
        match target {
            SubagentInspectionTarget::Observation(target) => {
                morino_claude::new_subagent_inspection(target, limit)
                    .map(SubagentInspectionRequest::Observation)
            }
        }
    }
    fn new_subagent_steering(
        &self,
        target: ObservationTarget,
        text: String,
    ) -> Result<ObservationSteerRequest, String> {
        morino_claude::new_subagent_steering(target, text)
    }
}
struct Factory(ClaudeConfig);
impl AgentFactory for Factory {
    fn host(&self) -> Box<dyn AgentRuntimeHost> {
        follow_up::wrap_with_steering(
            ClaudeHost::new(self.0.clone()),
            ClaudeHost::validate_prompt,
            morino_claude::turn_failed,
        )
    }
}
pub(crate) fn registration_on(config: ClaudeConfig) -> AgentRegistration {
    AgentRegistration::new(Arc::new(Profile), Arc::new(Factory(config.clone())))
        .with_catalog(Arc::new(ClaudeCatalog::new(config)))
}
