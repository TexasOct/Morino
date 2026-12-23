//! Native bindings, never a coincident local key, establish discovery ownership.
use std::sync::Arc;

use octarium_agent_protocol::{AgentKey, NativeSessionIdentity, NativeSessionRef};
use octarium_domain::{
    SessionId,
    workspace::{WorkspaceDefinition, WorkspaceId},
};
use octarium_store::{persistence::SessionBinding, workspaces::WorkspaceRegistryAdapter};

use crate::{
    AgentDirectory,
    test_support::{Fixture, Trace, fixture, registry},
};

fn foreign_workspace(f: &Fixture) -> WorkspaceDefinition {
    let foreign = WorkspaceDefinition {
        id: WorkspaceId::new(),
        project_id: f.project.clone(),
        checkout: None,
        name: "Other workspace".into(),
        session_ids: vec![],
    };
    f.registry.register_workspace(foreign.clone()).unwrap();
    foreign
}

fn bind_foreign(f: &Fixture, foreign: &WorkspaceDefinition) {
    for agent in ["first", "second"] {
        let local = SessionId::new(format!("foreign-local-{agent}"));
        f.registry
            .bind_session_agent(&foreign.id, local.clone(), Some(agent), "first")
            .unwrap();
        f.registry
            .confirm_session_binding(SessionBinding::new(
                local,
                foreign.id.clone(),
                AgentKey::new(agent),
                NativeSessionIdentity::new(
                    SessionId::new("foreign"),
                    NativeSessionRef::opaque(agent, "foreign"),
                ),
            ))
            .unwrap();
    }
}

#[test]
fn discovery_skips_foreign_owned_sessions_before_duplicate_and_agent_checks() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    let foreign = foreign_workspace(&f);
    bind_foreign(&f, &foreign);
    let directory = AgentDirectory::new(
        registry(
            &trace,
            [&["foreign", "foreign", "local"], &["foreign", "unowned"]],
        ),
        AgentKey::new("first"),
    )
    .unwrap()
    .scoped(f.registry.clone(), f.workspace.clone());
    let before = octarium_store::persistence::read_generation_backend_state(&f.paths, "agents")
        .unwrap()
        .unwrap();
    let saved = directory
        .composite_catalog()
        .saved_sessions(&f.root, &f.root)
        .unwrap();
    let mut natives: Vec<_> = saved
        .iter()
        .map(|saved| {
            let binding = saved.binding.as_ref().unwrap();
            assert_ne!(saved.summary.id, binding.native.session_id);
            (
                binding.agent.as_str().to_owned(),
                binding.native.session_id.0.clone(),
            )
        })
        .collect();
    natives.sort();
    assert_eq!(
        natives,
        [
            ("first".into(), "local".into()),
            ("second".into(), "unowned".into())
        ]
    );
    assert!(directory.routing_cache().is_empty());
    assert!(directory.confirmed_native_bindings().is_empty());
    assert_eq!(
        octarium_store::persistence::read_generation_backend_state(&f.paths, "agents")
            .unwrap()
            .unwrap(),
        before
    );
    let accepted = directory.composite_catalog().admit_sessions(saved).unwrap();
    for saved in &accepted {
        assert_eq!(
            directory.key(&saved.summary.id).unwrap(),
            saved.binding.as_ref().unwrap().agent
        );
    }
    let reopened = WorkspaceRegistryAdapter::open_published(
        f.paths.clone(),
        "agents",
        f.workspace.backend.clone(),
    )
    .unwrap();
    let directory = AgentDirectory::new(
        registry(
            &trace,
            [&["foreign", "foreign", "local"], &["foreign", "unowned"]],
        ),
        AgentKey::new("first"),
    )
    .unwrap()
    .scoped(reopened, f.workspace.clone());
    let again = directory
        .composite_catalog()
        .saved_sessions(&f.root, &f.root)
        .unwrap();
    let mut actual: Vec<_> = again.iter().map(|s| s.summary.id.clone()).collect();
    let mut expected: Vec<_> = accepted.iter().map(|s| s.summary.id.clone()).collect();
    actual.sort_by(|a, b| a.0.cmp(&b.0));
    expected.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(actual, expected);
}

#[test]
fn foreign_only_catalog_is_an_empty_success_without_routing_cache_mutation() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    let foreign = foreign_workspace(&f);
    bind_foreign(&f, &foreign);
    let directory = AgentDirectory::new(
        registry(&trace, [&["foreign"], &["foreign"]]),
        AgentKey::new("first"),
    )
    .unwrap()
    .scoped(f.registry.clone(), f.workspace.clone());
    assert!(
        directory
            .composite_catalog()
            .saved_sessions(&f.root, &f.root)
            .unwrap()
            .is_empty()
    );
    assert!(directory.routing_cache().is_empty());
}

#[test]
fn coincident_foreign_local_key_does_not_claim_native_identity() {
    let f = fixture();
    let foreign = foreign_workspace(&f);
    f.registry
        .assign_session(&foreign.id, SessionId::new("foreign"))
        .unwrap();
    let directory = AgentDirectory::new(
        registry(&Arc::new(Trace::default()), [&["foreign"], &["foreign"]]),
        AgentKey::new("first"),
    )
    .unwrap()
    .scoped(f.registry.clone(), f.workspace.clone());
    let saved = directory
        .composite_catalog()
        .saved_sessions(&f.root, &f.root)
        .unwrap();
    assert_eq!(saved.len(), 2);
    assert_ne!(saved[0].summary.id, saved[1].summary.id);
    assert!(saved.iter().all(|s| s.summary.id.0 != "foreign"));
    assert!(directory.routing_cache().is_empty());
}
