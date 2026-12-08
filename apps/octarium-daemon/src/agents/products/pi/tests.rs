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
        let A::Unavailable(unavailable) = super::availability_from(Some(Err(&error))) else {
            panic!("failure cannot be ready or unknown")
        };
        assert_eq!(unavailable.reason, expected);
        assert!(unavailable.hint.is_some());
    }
}
