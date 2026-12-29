//! Directory ownership and adoption invariants that inspect private test hooks.
mod discovery_scope;

use std::sync::Arc;

use morino_agent_protocol::{AgentKey, NativeSessionIdentity, NativeSessionRef};
use morino_domain::SessionId;

use crate::{
    AgentDirectory,
    test_support::{Trace, fixture, registry},
};

#[test]
fn injected_directory_preserves_native_uniqueness_and_stable_admission() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    let directory =
        AgentDirectory::new(registry(&trace, [&["shared"], &[]]), AgentKey::new("first")).unwrap();
    let catalog = directory.composite_catalog();
    let discovered_before_start = catalog.saved_sessions(&f.root, &f.root).unwrap();
    let native = NativeSessionIdentity::new(
        SessionId::new("shared"),
        NativeSessionRef::opaque("first", "shared"),
    );
    let local = SessionId::new("local-before-admission");
    directory
        .confirm_native_for_test(&local, &AgentKey::new("first"), native.clone(), None)
        .unwrap();
    assert!(
        directory
            .confirm_native_for_test(
                &SessionId::new("another-local"),
                &AgentKey::new("first"),
                native.clone(),
                None
            )
            .is_err()
    );
    assert!(catalog.admit_sessions(discovered_before_start).is_err());
    let accepted = catalog
        .admit_sessions(catalog.saved_sessions(&f.root, &f.root).unwrap())
        .unwrap();
    assert_eq!(accepted[0].summary.id, local);
    let before = directory.confirmed_native_bindings();
    assert!(
        catalog
            .admit_sessions(vec![accepted[0].clone(), accepted[0].clone()])
            .is_err()
    );
    assert_eq!(directory.confirmed_native_bindings(), before);
    let mut changed = accepted[0].clone();
    changed.native = NativeSessionRef::opaque("first", "changed-locator");
    changed.binding.as_mut().unwrap().native.locator = changed.native.clone();
    assert!(catalog.admit_sessions(vec![changed]).is_err());
    assert_eq!(directory.confirmed_native_bindings(), before);
    directory
        .confirm_native_for_test(
            &SessionId::new("second-agent-local"),
            &AgentKey::new("second"),
            native,
            None,
        )
        .unwrap();
}

#[test]
fn duplicate_discovery_is_atomic_and_cannot_rebind_implicit_legacy_ownership() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    let directory = AgentDirectory::new(
        registry(&trace, [&["duplicate", "duplicate"], &[]]),
        AgentKey::new("first"),
    )
    .unwrap()
    .scoped(f.registry.clone(), f.workspace.clone());
    assert!(
        directory
            .composite_catalog()
            .saved_sessions(&f.root, &f.root)
            .is_err()
    );
    assert!(directory.routing_cache().is_empty());
    f.registry
        .assign_session(&f.workspace.workspace, SessionId::new("legacy"))
        .unwrap();
    let directory =
        AgentDirectory::new(registry(&trace, [&[], &["legacy"]]), AgentKey::new("first"))
            .unwrap()
            .scoped(f.registry.clone(), f.workspace.clone());
    let candidates = directory
        .composite_catalog()
        .saved_sessions(&f.root, &f.root)
        .unwrap();
    assert_eq!(candidates.len(), 1);
    assert_ne!(candidates[0].summary.id.0, "legacy");
    assert_eq!(
        candidates[0].binding.as_ref().unwrap().native.session_id.0,
        "legacy"
    );
    assert_eq!(
        directory.key(&SessionId::new("legacy")).unwrap().as_str(),
        "first"
    );
    assert!(directory.routing_cache().is_empty());
    let accepted = directory
        .composite_catalog()
        .admit_sessions(candidates)
        .unwrap();
    assert_eq!(
        directory.key(&accepted[0].summary.id).unwrap().as_str(),
        "second"
    );
}

#[test]
fn bound_catalog_reads_committed_epoch_for_scoped_session() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    let session = SessionId::new("codex-bound");
    f.registry
        .assign_session(&f.workspace.workspace, session.clone())
        .unwrap();
    let directory = AgentDirectory::new(registry(&trace, [&[], &[]]), AgentKey::new("first"))
        .unwrap()
        .scoped(f.registry.clone(), f.workspace.clone());
    assert!(directory.bound_catalog(&session).is_ok());
}

#[test]
fn enabled_filter_hides_disabled_agents_and_preserves_existing_owners() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    let directory = AgentDirectory::new(registry(&trace, [&[], &[]]), AgentKey::new("first"))
        .unwrap()
        .scoped(f.registry.clone(), f.workspace.clone())
        .with_enabled_filter(Some(Arc::new(|key| key != "first")));

    let descriptors = directory.descriptors();
    assert_eq!(descriptors.len(), 1);
    assert_eq!(descriptors[0].key, "second");
    assert_eq!(directory.default_key().as_str(), "second");

    // New unrequested session falls back to the first enabled agent.
    let fresh = SessionId::new("fresh-session");
    assert_eq!(
        directory.candidate_key(&fresh, None).unwrap().as_str(),
        "second"
    );
    // Explicitly requesting a disabled agent for a new session is rejected.
    assert!(directory.candidate_key(&fresh, Some("first")).is_err());

    // Already-owned existing session remains accessible even if its agent is disabled.
    let existing = SessionId::new("existing-first");
    f.registry
        .bind_session_agent(
            &f.workspace.workspace,
            existing.clone(),
            Some("first"),
            "first",
        )
        .unwrap();
    assert_eq!(
        directory.candidate_key(&existing, None).unwrap().as_str(),
        "first"
    );
    assert_eq!(
        directory
            .candidate_key(&existing, Some("first"))
            .unwrap()
            .as_str(),
        "first"
    );
}
