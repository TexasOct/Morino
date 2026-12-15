//! Pi's product profile and lazy runtime composition belong to the daemon.
use std::sync::Arc;

use octarium_agent_protocol::{
    AgentAvailability, AgentCapabilities, AgentFactory, AgentIdentity, AgentKey, AgentProfile,
    AgentRegistration, AgentRuntimeHost, AgentUnavailable, AgentVersion, Capability,
    SessionRecoverySupport, ToolDisplayProfile, UnavailableReason,
};

const RESOLUTION_HINT: &str = "Install Node and Pi together, or set OCTARIUM_NODE_PATH, \
     OCTARIUM_PI_PATH and OCTARIUM_PI_SDK_PATH in the launch environment.";

#[derive(Clone, Copy, Debug, Default)]
struct PiProfile;
impl AgentProfile for PiProfile {
    fn identity(&self) -> AgentIdentity {
        let version = match octarium_pi::runtime::cached() {
            Some(Ok(runtime)) => AgentVersion {
                agent: Some(runtime.pi_version.clone()),
                runtime: Some(runtime.node_version.clone()),
                sdk: Some(runtime.pi_ai_version.clone()),
            },
            _ => AgentVersion::default(),
        };
        AgentIdentity {
            key: AgentKey::new(octarium_pi::agent::KEY),
            display_name: "Pi".into(),
            version,
        }
    }

    fn capabilities(&self) -> AgentCapabilities {
        AgentCapabilities::none()
            .with(Capability::StreamingDeltas)
            .with(Capability::ToolEvents)
            .with(Capability::QueueSteering)
            .with(Capability::QueueFollowUp)
            .with(Capability::QueueControl)
            .with(Capability::Compaction)
            .with(Capability::SessionRename)
            .with(Capability::ModelSwitch)
            .with(Capability::ThinkingLevels)
            .with(Capability::ExtensionUi)
            .with(Capability::Bash)
            .with(Capability::SavedHistory)
            .with(Capability::OfflineModelCatalog)
            .with(Capability::SubagentEvents)
            .with(Capability::SubagentControl)
            .with(Capability::UsageReporting)
    }

    fn availability(&self) -> AgentAvailability {
        availability_from(octarium_pi::runtime::cached())
    }

    fn workspace_reservation_input_policy(
        &self,
    ) -> Option<octarium_agent_protocol::WorkspaceReservationInputPolicy> {
        Some(octarium_agent_protocol::WorkspaceReservationInputPolicy {
            max_text_bytes: None,
        })
    }

    fn new_subagent_inspection(
        &self,
        target: octarium_domain::session::subagents::SubagentInspectionTarget,
        limit: usize,
    ) -> Result<octarium_domain::session::subagents::SubagentInspectionRequest, String> {
        use octarium_domain::session::subagents::{
            SubagentInspectionRequest as R, SubagentInspectionTarget as T,
        };
        match target {
            T::Observation(target) => {
                octarium_pi::protocol::subagents::observation::new_inspection_request(target, limit)
                    .map(R::Observation)
            }
        }
    }

    fn new_subagent_steering(
        &self,
        target: octarium_domain::session::subagents::observation::ObservationTarget,
        text: String,
    ) -> Result<octarium_domain::session::subagents::observation::ObservationSteerRequest, String>
    {
        octarium_pi::protocol::subagents::observation::new_steer_request(target, text)
    }

    fn tool_profile(&self) -> ToolDisplayProfile {
        octarium_pi::tools::profile()
    }

    fn recovery_support(&self) -> SessionRecoverySupport {
        SessionRecoverySupport {
            exact_native_load: true,
            history_replay: false,
            live_reattach: false,
        }
    }
}
struct PiFactory {
    runtime: Option<tokio::runtime::Handle>,
}

impl AgentFactory for PiFactory {
    fn host(&self) -> Box<dyn AgentRuntimeHost> {
        let supervisor = octarium_pi::process::RuntimeSupervisor::with_shared_runtime();
        match &self.runtime {
            Some(runtime) => Box::new(supervisor.with_runtime(runtime.clone())),
            None => Box::new(supervisor),
        }
    }
}
fn availability_from(
    cached: Option<
        Result<&octarium_pi::runtime::ResolvedRuntime, &octarium_pi::runtime::ResolutionError>,
    >,
) -> AgentAvailability {
    use octarium_pi::runtime::ResolutionError as E;
    match cached {
        None => AgentAvailability::Unknown,
        Some(Ok(_)) => AgentAvailability::Ready,
        Some(Err(error)) => AgentAvailability::Unavailable(AgentUnavailable {
            reason: match error {
                E::NotInstalled(_) => UnavailableReason::NotInstalled,
                E::Incompatible(detail) => UnavailableReason::Incompatible {
                    detail: detail.clone(),
                },
                E::Other(detail) => UnavailableReason::Other {
                    detail: detail.clone(),
                },
            },
            hint: Some(RESOLUTION_HINT.into()),
        }),
    }
}
#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) fn registration() -> AgentRegistration {
    registration_on(None)
}

pub(crate) fn registration_on(runtime: Option<tokio::runtime::Handle>) -> AgentRegistration {
    AgentRegistration::new(Arc::new(PiProfile), Arc::new(PiFactory { runtime })).with_catalog(
        Arc::new(
            octarium_pi::agent::catalog::PiCatalog::default()
                .with_logger(crate::logging::logger().cloned()),
        ),
    )
}
