//! Pi's product profile and lazy runtime composition belong to the daemon.
use std::sync::Arc;

use octarium_agent_protocol::{
    AgentAvailability, AgentCapabilities, AgentFactory, AgentIdentity, AgentKey, AgentProfile,
    AgentRegistration, AgentRuntimeHost, AgentUnavailable, AgentVersion, Capability,
    SessionRecoverySupport, ToolDisplayProfile, UnavailableReason, WorkspaceReservationInputPolicy,
    process_host::ProcessHost,
};
use octarium_domain::session::subagents::{
    SubagentInspectionRequest, SubagentInspectionTarget,
    observation::{ObservationSteerRequest, ObservationTarget},
};
use octarium_pi::{
    self as pi,
    agent::{KEY, catalog::PiCatalog},
    process::RuntimeSupervisor,
    runtime::{ResolutionError, ResolvedRuntime},
};
use tokio::runtime::Handle;

const RESOLUTION_HINT: &str = "Install Node and Pi together, or set MORINO_NODE_PATH, \
     MORINO_PI_PATH and MORINO_PI_SDK_PATH in the launch environment.";

#[derive(Clone, Copy, Debug, Default)]
struct PiProfile;
impl AgentProfile for PiProfile {
    fn identity(&self) -> AgentIdentity {
        let version = match pi::runtime::cached() {
            Some(Ok(runtime)) => AgentVersion {
                agent: Some(runtime.pi_version.clone()),
                runtime: Some(runtime.node_version.clone()),
                sdk: Some(runtime.pi_ai_version.clone()),
            },
            _ => AgentVersion::default(),
        };
        AgentIdentity {
            key: AgentKey::new(KEY),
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
        availability_from(pi::runtime::cached())
    }

    fn workspace_reservation_input_policy(&self) -> Option<WorkspaceReservationInputPolicy> {
        Some(WorkspaceReservationInputPolicy {
            max_text_bytes: None,
        })
    }

    fn new_subagent_inspection(
        &self,
        target: SubagentInspectionTarget,
        limit: usize,
    ) -> Result<SubagentInspectionRequest, String> {
        match target {
            SubagentInspectionTarget::Observation(target) => {
                pi::protocol::subagents::observation::new_inspection_request(target, limit)
                    .map(SubagentInspectionRequest::Observation)
            }
        }
    }

    fn new_subagent_steering(
        &self,
        target: ObservationTarget,
        text: String,
    ) -> Result<ObservationSteerRequest, String> {
        pi::protocol::subagents::observation::new_steer_request(target, text)
    }

    fn tool_profile(&self) -> ToolDisplayProfile {
        pi::tools::profile()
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
    runtime: Option<Handle>,
    process_host: Option<Arc<dyn ProcessHost>>,
}

impl AgentFactory for PiFactory {
    fn host(&self) -> Box<dyn AgentRuntimeHost> {
        let mut supervisor = RuntimeSupervisor::with_shared_runtime();
        if let Some(runtime) = &self.runtime {
            supervisor = supervisor.with_runtime(runtime.clone());
        }
        if let Some(host) = &self.process_host {
            supervisor = supervisor.with_process_host(Arc::clone(host));
        }
        Box::new(supervisor)
    }
}
fn availability_from(
    cached: Option<Result<&ResolvedRuntime, ResolutionError>>,
) -> AgentAvailability {
    match cached {
        None => AgentAvailability::Unknown,
        Some(Ok(_)) => AgentAvailability::Ready,
        Some(Err(error)) => AgentAvailability::Unavailable(AgentUnavailable {
            reason: match error {
                ResolutionError::NotInstalled(_) => UnavailableReason::NotInstalled,
                ResolutionError::Incompatible(detail) => UnavailableReason::Incompatible { detail },
                ResolutionError::Other(detail) => UnavailableReason::Other { detail },
            },
            hint: Some(RESOLUTION_HINT.into()),
        }),
    }
}
#[cfg(test)]
pub(crate) fn registration() -> AgentRegistration {
    registration_on(None, None)
}

pub(crate) fn registration_on(
    runtime: Option<Handle>,
    process_host: Option<Arc<dyn ProcessHost>>,
) -> AgentRegistration {
    AgentRegistration::new(
        Arc::new(PiProfile),
        Arc::new(PiFactory {
            runtime,
            process_host,
        }),
    )
    .with_catalog(Arc::new(
        PiCatalog::default().with_logger(crate::logging::logger().cloned()),
    ))
}

#[cfg(test)]
mod tests {
    use octarium_agent_protocol::{AgentProfile, Capability};
    use octarium_domain::session::tool::ToolCategory;

    use super::PiProfile;

    #[test]
    fn identity_is_stable_configuration_not_a_version() {
        let identity = PiProfile.identity();
        assert_eq!(identity.key.as_str(), "pi");
        assert_eq!(identity.display_name, "Pi");
    }

    #[test]
    fn capabilities_match_behaviour_and_admit_explicit_gaps() {
        let capabilities = PiProfile.capabilities();
        for capability in [
            Capability::StreamingDeltas,
            Capability::ToolEvents,
            Capability::QueueSteering,
            Capability::QueueFollowUp,
            Capability::QueueControl,
            Capability::Compaction,
            Capability::SessionRename,
            Capability::ModelSwitch,
            Capability::ThinkingLevels,
            Capability::ExtensionUi,
            Capability::Bash,
            Capability::SavedHistory,
            Capability::OfflineModelCatalog,
            Capability::SubagentEvents,
            Capability::SubagentControl,
            Capability::UsageReporting,
        ] {
            assert!(capabilities.supports(capability), "{capability:?}");
        }
        // New capabilities force an explicit support decision, never a silent grant.
        assert!(!capabilities.supports(Capability::Approvals));
        assert!(!capabilities.supports(Capability::SessionOptions));
        assert!(!capabilities.supports(Capability::CommandTargets));
        assert!(!capabilities.supports(Capability::QueueResume));
        assert!(!capabilities.supports(Capability::AutoApproveMode));
        assert_eq!(capabilities.iter().count(), Capability::ALL.len() - 5);
    }

    #[test]
    fn tool_profile_presents_pis_own_tool_names() {
        let profile = PiProfile.tool_profile();
        assert_eq!(profile.resolve("read"), ToolCategory::Read);
        assert_eq!(profile.resolve("write"), ToolCategory::Write);
        assert_eq!(profile.resolve("bash"), ToolCategory::Execute);
        assert_eq!(profile.resolve("grep"), ToolCategory::Search);
        assert_eq!(profile.resolve("subagent"), ToolCategory::Delegate);
        assert_eq!(profile.resolve("some_future_tool"), ToolCategory::Generic);
    }

    #[test]
    fn identity_registration_and_availability_never_initialize_runtime_discovery() {
        let known = octarium_pi::runtime::resolution_known();
        let registration = super::registration();
        assert_eq!(registration.key().as_str(), "pi");
        let _ = registration.profile.identity();
        let _ = registration.profile.availability();
        let _host = registration.factory.host();
        assert_eq!(octarium_pi::runtime::resolution_known(), known);
    }

    #[test]
    fn unprobed_missing_and_incompatible_are_distinct_availability_facts() {
        use octarium_agent_protocol::{AgentAvailability, UnavailableReason};
        use octarium_pi::runtime::ResolutionError;
        assert_eq!(super::availability_from(None), AgentAvailability::Unknown);
        for (error, expected) in [
            (
                ResolutionError::NotInstalled("missing executable".into()),
                UnavailableReason::NotInstalled,
            ),
            (
                ResolutionError::Incompatible("unsupported protocol version".into()),
                UnavailableReason::Incompatible {
                    detail: "unsupported protocol version".into(),
                },
            ),
            (
                ResolutionError::Other("probe infrastructure failed".into()),
                UnavailableReason::Other {
                    detail: "probe infrastructure failed".into(),
                },
            ),
        ] {
            let AgentAvailability::Unavailable(unavailable) =
                super::availability_from(Some(Err(error)))
            else {
                panic!("failure cannot be ready or unknown")
            };
            assert_eq!(unavailable.reason, expected);
            assert!(unavailable.hint.is_some());
        }
    }
}
