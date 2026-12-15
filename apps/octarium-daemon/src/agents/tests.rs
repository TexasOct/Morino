use super::*;

#[test]
fn the_daemon_registers_every_built_in_agent() {
    let registry = registry();
    assert_eq!(registry.len(), 4);
    for key in [
        octarium_pi::agent::KEY,
        octarium_codex::KEY,
        octarium_claude::KEY,
        products::agy::KEY,
    ] {
        let key = AgentKey::new(key);
        assert!(registry.contains(&key), "{} is registered", key.as_str());
        let profile = &registry.registration(&key).unwrap().profile;
        for capability in [
            octarium_agent_protocol::Capability::QueueFollowUp,
            octarium_agent_protocol::Capability::QueueControl,
        ] {
            assert!(
                profile.capabilities().supports(capability),
                "{} must support {capability:?}",
                key.as_str()
            );
        }
        assert!(
            registry.registration(&key).is_ok(),
            "{} has a profile, factory and catalog",
            key.as_str()
        );
    }
}

#[test]
fn the_claude_product_ships_its_catalog_profile_and_observation_port() {
    let registry = registry();
    let key = AgentKey::new(octarium_claude::KEY);
    let registration = registry.registration(&key).expect("registered claude");
    assert!(
        registration.catalog.is_some(),
        "claude has an offline catalog"
    );
    let capabilities = registration.profile.capabilities();
    for capability in [
        octarium_agent_protocol::Capability::StreamingDeltas,
        octarium_agent_protocol::Capability::SavedHistory,
        octarium_agent_protocol::Capability::Approvals,
        octarium_agent_protocol::Capability::OfflineModelCatalog,
        octarium_agent_protocol::Capability::SubagentEvents,
        octarium_agent_protocol::Capability::SubagentControl,
    ] {
        assert!(
            capabilities.supports(capability),
            "claude declares {capability:?}"
        );
    }
    assert_eq!(registration.profile.identity().display_name, "Claude Code");
    // The profile allocates its own inspection requests and refuses steering.
    let target = octarium_domain::session::subagents::observation::ObservationTarget {
        identity: octarium_domain::session::subagents::observation::ObservationIdentity {
            owner_session_uuid: "native-session".into(),
            provider_id: "claude".into(),
            run_id: "run".into(),
            node_id: "run".into(),
        },
        epoch: "claude:native-session:1".into(),
    };
    let request = registration
        .profile
        .new_subagent_inspection(
            octarium_domain::session::subagents::SubagentInspectionTarget::Observation(
                target.clone(),
            ),
            25,
        )
        .expect("inspection request");
    assert!(request.request_id().len() > 8);
    let steering = registration
        .profile
        .new_subagent_steering(target, "more detail please".into())
        .expect("steering request");
    assert!(steering.request_id.starts_with("claude-steer-"));
    assert_eq!(steering.message, "more detail please");
}

#[test]
fn the_daemon_runtime_builds_from_its_registry() {
    let _dependencies = dependencies();
}

#[test]
fn antigravity_exposes_host_enforced_turbo_auto_approve_mode() {
    let registry = registry();
    let key = AgentKey::new(products::agy::KEY);
    let registration = registry.registration(&key).expect("registered agy");
    assert!(
        registration
            .profile
            .capabilities()
            .supports(octarium_agent_protocol::Capability::AutoApproveMode)
    );
    let auto = registration
        .profile
        .auto_approve_mode()
        .expect("agy auto-approve mode");
    assert_eq!(auto.value, "turbo");
    assert_eq!(auto.label, "Turbo");
    assert_eq!(auto.companion_mode.as_deref(), Some("auto"));
    assert_eq!(auto.restricted_modes, vec!["plan"]);
}
