//! Pi's product profile and lazy runtime composition belong to the daemon.
use std::sync::Arc;

use octarium_agent_protocol::{
    AgentAvailability, AgentCapabilities, AgentFactory, AgentIdentity, AgentKey, AgentProfile,
    AgentRegistration, AgentRuntimeHost, AgentUnavailable, AgentVersion, Capability,
    SessionRecoverySupport, ToolDisplayProfile, UnavailableReason,
};

const RESOLUTION_HINT: &str = "Install Node and Pi together, or set MORINO_NODE_PATH, \
     MORINO_PI_PATH and MORINO_PI_SDK_PATH in the launch environment.";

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
    process_host: Option<Arc<dyn octarium_agent_protocol::process_host::ProcessHost>>,
}

impl AgentFactory for PiFactory {
    fn host(&self) -> Box<dyn AgentRuntimeHost> {
        let mut supervisor = octarium_pi::process::RuntimeSupervisor::with_shared_runtime();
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
    cached: Option<
        Result<&octarium_pi::runtime::ResolvedRuntime, octarium_pi::runtime::ResolutionError>,
    >,
) -> AgentAvailability {
    use octarium_pi::runtime::ResolutionError as E;
    match cached {
        None => AgentAvailability::Unknown,
        Some(Ok(_)) => AgentAvailability::Ready,
        Some(Err(error)) => AgentAvailability::Unavailable(AgentUnavailable {
            reason: match error {
                E::NotInstalled(_) => UnavailableReason::NotInstalled,
                E::Incompatible(detail) => UnavailableReason::Incompatible { detail },
                E::Other(detail) => UnavailableReason::Other { detail },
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
    runtime: Option<tokio::runtime::Handle>,
    process_host: Option<Arc<dyn octarium_agent_protocol::process_host::ProcessHost>>,
) -> AgentRegistration {
    AgentRegistration::new(
        Arc::new(PiProfile),
        Arc::new(PiFactory {
            runtime,
            process_host,
        }),
    )
    .with_catalog(Arc::new(
        octarium_pi::agent::catalog::PiCatalog::default()
            .with_logger(crate::logging::logger().cloned()),
    ))
}

#[cfg(test)]
mod tests {
    use octarium_agent_protocol::{AgentProfile, Capability};
    use octarium_domain::session::tool::ToolCategory;

    use super::PiProfile as PiAgent;

    #[test]
    fn identity_is_stable_configuration_not_a_version() {
        let identity = PiAgent.identity();
        assert_eq!(identity.key.as_str(), "pi");
        assert_eq!(identity.display_name, "Pi");
    }

    #[test]
    fn capabilities_match_behaviour_and_admit_explicit_gaps() {
        let capabilities = PiAgent.capabilities();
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
        let profile = PiAgent.tool_profile();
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
        use octarium_agent_protocol::{AgentAvailability as A, UnavailableReason as R};
        use octarium_pi::runtime::ResolutionError as E;
        assert_eq!(super::availability_from(None), A::Unknown);
        for (error, expected) in [
            (
                E::NotInstalled("missing executable".into()),
                R::NotInstalled,
            ),
            (
                E::Incompatible("unsupported protocol version".into()),
                R::Incompatible {
                    detail: "unsupported protocol version".into(),
                },
            ),
            (
                E::Other("probe infrastructure failed".into()),
                R::Other {
                    detail: "probe infrastructure failed".into(),
                },
            ),
        ] {
            let A::Unavailable(unavailable) = super::availability_from(Some(Err(error))) else {
                panic!("failure cannot be ready or unknown")
            };
            assert_eq!(unavailable.reason, expected);
            assert!(unavailable.hint.is_some());
        }
    }
}
