//! Explicit adapter fixtures, never included in a production dependency.
//!
//! These values exercise the Pi codecs with a fake runtime. They are not the
//! product profile: identity, availability and registration policy belong to
//! `octarium-daemon`.
use std::sync::Arc;

use octarium_agent_protocol::{
    AgentCapabilities, AgentFactory, AgentIdentity, AgentKey, AgentProfile, AgentRegistration,
    AgentRuntimeHost, AgentVersion, Capability, ToolDisplayProfile,
};

#[derive(Clone, Copy, Debug)]
pub struct FixtureProfile;
impl AgentProfile for FixtureProfile {
    fn identity(&self) -> AgentIdentity {
        AgentIdentity {
            key: AgentKey::new(crate::agent::KEY),
            display_name: "Pi adapter fixture".into(),
            version: AgentVersion::default(),
        }
    }
    fn recovery_support(&self) -> octarium_agent_protocol::SessionRecoverySupport {
        octarium_agent_protocol::SessionRecoverySupport {
            exact_native_load: true,
            history_replay: false,
            live_reattach: false,
        }
    }
    fn capabilities(&self) -> AgentCapabilities {
        Capability::ALL
            .iter()
            .copied()
            .filter(|capability| {
                !matches!(
                    capability,
                    Capability::Approvals
                        | Capability::SessionOptions
                        | Capability::CommandTargets
                        | Capability::QueueResume
                )
            })
            .fold(AgentCapabilities::none(), |capabilities, capability| {
                capabilities.with(capability)
            })
    }
    fn new_subagent_inspection(
        &self,
        target: octarium_domain::session::subagents::SubagentInspectionTarget,
        limit: usize,
    ) -> Result<octarium_domain::session::subagents::SubagentInspectionRequest, String> {
        use octarium_domain::session::subagents::{
            SubagentInspectionRequest, SubagentInspectionTarget,
        };
        match target {
            SubagentInspectionTarget::Observation(target) => {
                crate::protocol::subagents::observation::new_inspection_request(target, limit)
                    .map(SubagentInspectionRequest::Observation)
            }
        }
    }
    fn new_subagent_steering(
        &self,
        target: octarium_domain::session::subagents::observation::ObservationTarget,
        text: String,
    ) -> Result<octarium_domain::session::subagents::observation::ObservationSteerRequest, String>
    {
        crate::protocol::subagents::observation::new_steer_request(target, text)
    }
    fn tool_profile(&self) -> ToolDisplayProfile {
        crate::tools::profile()
    }
}
struct Factory;
impl AgentFactory for Factory {
    fn host(&self) -> Box<dyn AgentRuntimeHost> {
        Box::new(crate::process::RuntimeSupervisor::with_shared_runtime())
    }
}
pub fn registration() -> AgentRegistration {
    AgentRegistration::new(Arc::new(FixtureProfile), Arc::new(Factory))
        .with_catalog(Arc::new(crate::agent::catalog::PiCatalog::default()))
}
