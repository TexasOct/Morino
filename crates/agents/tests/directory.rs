//! Two independent fake implementations through the real durable registry.
#[path = "directory/bounded_poll.rs"]
mod bounded_poll;
#[path = "directory/discovery_scope.rs"]
mod discovery_scope;
#[path = "directory/fresh_start.rs"]
mod fresh_start;
#[path = "directory/legacy_opening.rs"]
mod legacy_opening;
#[path = "directory/provisioning.rs"]
mod provisioning;

#[allow(dead_code)]
#[path = "support/test_support.rs"]
mod test_support;

use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use octarium_agent_protocol::{
    AgentCatalogError, AgentKey, AgentLaunchRequest, NativeSessionIdentity, NativeSessionRef,
    SessionIntent, SubagentAction,
};
use octarium_domain::SessionId;
use octarium_store::workspaces::WorkspaceRegistryAdapter;

use octarium_agents::AgentDirectory;

use crate::test_support::{Trace, fixture, registry};

#[test]
fn startup_adopts_native_once_and_refuses_deleted_or_changed_bindings() {
    for scenario in ["changed", "deleted"] {
        let f = fixture();
        let trace = Arc::new(Trace::default());
        let native = NativeSessionIdentity::new(
            SessionId::new("native-created-by-agent"),
            NativeSessionRef::opaque("first", "native-created-by-agent"),
        );
        *trace.native.lock().unwrap() = Some(native.clone());
        let directory = AgentDirectory::new(registry(&trace, [&[], &[]]), AgentKey::new("first"))
            .unwrap()
            .scoped(f.registry.clone(), f.workspace.clone());
        let local = SessionId::new("local-resource-only");
        directory.bind(&local).unwrap();
        let mut host = directory.host();
        let launch = || AgentLaunchRequest::new(local.clone(), f.root.clone());
        let started = host.start(launch()).unwrap();
        assert_eq!(started.native, native);
        let original = f.registry.session_binding(&local).unwrap();
        assert_eq!(original.native, native);
        assert_ne!(original.session_id, original.native.session_id);
        host.stop(&local, Duration::ZERO);
        if scenario == "changed" {
            *trace.native.lock().unwrap() = Some(NativeSessionIdentity::new(
                SessionId::new("changed-native"),
                NativeSessionRef::opaque("first", "changed-native"),
            ));
        } else {
            let registry = f.registry.clone();
            let workspace = f.workspace.workspace.clone();
            *trace.before_ready.lock().unwrap() = Some(Box::new(move || {
                let mut definition = registry
                    .snapshot()
                    .workspaces
                    .into_iter()
                    .find(|value| value.id == workspace)
                    .unwrap();
                definition.session_ids.clear();
                registry.update_workspace(definition).unwrap();
            }));
        }
        let stops = trace.stops.load(Ordering::SeqCst);
        assert!(host.start(launch()).is_err());
        assert_eq!(trace.stops.load(Ordering::SeqCst), stops + 1);
        assert_eq!(
            f.registry.session_binding(&local),
            (scenario == "changed").then_some(original)
        );
    }
}

#[test]
fn project_preference_survives_restart_without_rebinding_legacy_or_discovered_sessions() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    let old = SessionId::new("legacy");
    f.registry
        .assign_session(&f.workspace.workspace, old.clone())
        .unwrap();
    let directory = AgentDirectory::new(
        registry(&trace, [&[], &["saved-second"]]),
        AgentKey::new("first"),
    )
    .unwrap()
    .scoped(f.registry.clone(), f.workspace.clone());
    directory
        .choose_project(&f.registry, &f.project, "second")
        .unwrap();
    assert_eq!(directory.key(&old).unwrap().as_str(), "first");
    assert_eq!(
        directory
            .bind(&SessionId::new("new-second"))
            .unwrap()
            .as_str(),
        "second"
    );
    let saved = directory
        .composite_catalog()
        .saved_sessions(&f.root, &f.root)
        .unwrap();
    assert_eq!(saved.len(), 1);
    directory
        .choose_project(&f.registry, &f.project, "first")
        .unwrap();
    let saved = directory.composite_catalog().admit_sessions(saved).unwrap();
    let saved_id = saved[0].summary.id.clone();
    assert_ne!(saved_id.0, "saved-second");
    assert_eq!(directory.bind(&saved_id).unwrap().as_str(), "second");
    let reopened = WorkspaceRegistryAdapter::open_published(
        f.paths.clone(),
        "agents",
        f.workspace.backend.clone(),
    )
    .unwrap();
    let after = AgentDirectory::new(registry(&trace, [&[], &[]]), AgentKey::new("first"))
        .unwrap()
        .scoped(reopened.clone(), f.workspace.clone());
    assert_eq!(
        reopened.project_agent(&f.project, "first").unwrap(),
        "first"
    );
    assert_eq!(after.key(&old).unwrap().as_str(), "first");
    assert_eq!(after.key(&saved_id).unwrap().as_str(), "second");
    assert_eq!(
        after.key(&SessionId::new("new-second")).unwrap().as_str(),
        "second"
    );
    assert!(after.bind_selected(&saved_id, Some("first")).is_err());
    assert!(
        after
            .choose_project(&reopened, &f.project, "missing")
            .is_err()
    );
    assert_eq!(
        after
            .project_settings(&reopened, &f.project, Some("second"))
            .unwrap()
            .settings
            .models[0]
            .identity
            .provider,
        "second"
    );
}

#[test]
fn dispatch_and_subagent_validation_use_exact_session_and_preserve_explicit_storage() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    let directory = AgentDirectory::new(registry(&trace, [&[], &[]]), AgentKey::new("first"))
        .unwrap()
        .scoped(f.registry.clone(), f.workspace.clone())
        .with_storage_override(Some(f.root.join("override")));
    let a = SessionId::new("a");
    let b = SessionId::new("b");
    directory.bind_selected(&a, Some("first")).unwrap();
    directory.bind_selected(&b, Some("second")).unwrap();
    let mut host = directory.host();
    for id in [&a, &b] {
        let mut request = AgentLaunchRequest::new(id.clone(), &f.root);
        request.storage_root = Some(f.root.join("explicit"));
        host.start(request).unwrap();
    }
    assert_eq!(
        host.send(&b, SessionIntent::ReadSelection).unwrap().0,
        "second"
    );
    let catalog = directory.composite_catalog();
    assert!(catalog.source_identity_for(&a, b"first").is_ok());
    assert!(
        catalog.source_identity_for(&a, b"second").is_err(),
        "another adapter cannot interpret the owner's refused prefix"
    );
    assert!(catalog.source_identity_for(&b, b"second").is_ok());
    host.subagents()
        .unwrap()
        .validate(&b, &SubagentAction::Refresh)
        .unwrap();
    host.subagents()
        .unwrap()
        .validate(&a, &SubagentAction::Refresh)
        .unwrap();
    assert_eq!(
        *trace.validated.lock().unwrap(),
        [("second".into(), b), ("first".into(), a)]
    );
    assert!(
        trace
            .launches
            .lock()
            .unwrap()
            .iter()
            .all(|(_, request)| request.storage_root.as_ref() == Some(&f.root.join("explicit")))
    );
    directory
        .composite_catalog()
        .saved_sessions(&f.root, &f.root.join("override"))
        .unwrap();
    assert!(
        trace
            .discoveries
            .lock()
            .unwrap()
            .iter()
            .all(|(_, root)| root == &f.root.join("override"))
    );
}

#[test]
fn history_pages_route_captured_native_owner_and_refuse_stale_identity() {
    use octarium_agent_protocol::{HistoryOpenLimits, HistoryPageError};
    let f = fixture();
    let trace = Arc::new(Trace::default());
    let native = NativeSessionIdentity::new(
        SessionId::new("native-history"),
        NativeSessionRef::opaque("first", "native-history"),
    );
    *trace.native.lock().unwrap() = Some(native.clone());
    let directory = AgentDirectory::new(registry(&trace, [&[], &[]]), AgentKey::new("first"))
        .unwrap()
        .scoped(f.registry.clone(), f.workspace.clone());
    let local = SessionId::new("local-history");
    directory.bind(&local).unwrap();
    let mut host = directory.host();
    host.start(AgentLaunchRequest::new(local.clone(), f.root.clone()))
        .unwrap();
    assert!(matches!(
        directory.composite_catalog().open_history_pages(
            &f.root,
            &native,
            HistoryOpenLimits::default()
        ),
        Err(HistoryPageError::Catalog(AgentCatalogError::Unsupported))
    ));
    let unscoped =
        AgentDirectory::new(registry(&trace, [&[], &[]]), AgentKey::new("first")).unwrap();
    let compatibility = unscoped
        .bound_catalog(&SessionId::new("compatibility"))
        .unwrap();
    assert!(matches!(
        compatibility.open_history_pages(&f.root, &native, HistoryOpenLimits::default()),
        Err(HistoryPageError::Catalog(AgentCatalogError::Unsupported))
    ));
    let (catalog, captured) = directory.history_catalog(&local).unwrap();
    assert_eq!(captured, native);
    catalog.validate_history_identity(&native).unwrap();
    catalog
        .open_history_pages(&f.root, &native, HistoryOpenLimits::default())
        .unwrap();
    assert_eq!(
        *trace.history_reads.lock().unwrap(),
        [("first".into(), native.clone())]
    );
    let foreign = NativeSessionIdentity::new(SessionId::new("other"), native.locator.clone());
    assert!(matches!(
        catalog.open_history_pages(&f.root, &foreign, HistoryOpenLimits::default()),
        Err(HistoryPageError::Catalog(
            AgentCatalogError::Conflict { .. }
        ))
    ));
    let binding = f.registry.session_binding(&local).unwrap();
    let mut definition = f
        .registry
        .snapshot()
        .workspaces
        .into_iter()
        .find(|w| w.id == f.workspace.workspace)
        .unwrap();
    definition.session_ids.clear();
    f.registry.update_workspace(definition).unwrap();
    assert!(matches!(
        catalog.open_history_pages(&f.root, &native, HistoryOpenLimits::default()),
        Err(HistoryPageError::Catalog(
            AgentCatalogError::Conflict { .. }
        ))
    ));
    assert!(matches!(
        catalog.validate_history_identity(&native),
        Err(AgentCatalogError::Conflict { .. })
    ));
    f.registry
        .admit_native_sessions(
            &binding.workspace_id,
            vec![(binding.session_id, binding.agent, binding.native)],
        )
        .unwrap();
    // Re-adding the exact same binding cannot revive the original captured epoch.
    let (fresh, identity) = directory.history_catalog(&local).unwrap();
    assert_eq!(identity, native);
    fresh.validate_history_identity(&native).unwrap();
    assert!(matches!(
        catalog.validate_history_identity(&native),
        Err(AgentCatalogError::Conflict { .. })
    ));
    assert_eq!(trace.history_reads.lock().unwrap().len(), 1);
}

#[test]
fn history_pages_honor_workspace_checkout_root_and_reject_project_root() {
    use octarium_agent_protocol::{HistoryOpenLimits, HistoryPageError};
    let f = fixture();
    let checkout = f._dir.path().join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    let worktree_id = octarium_domain::workspace::WorkspaceId::new();
    let definition = octarium_domain::workspace::WorkspaceDefinition {
        id: worktree_id.clone(),
        project_id: f.project.clone(),
        checkout: Some(checkout.clone()),
        name: "Worktree".into(),
        session_ids: vec![],
    };
    f.registry.register_workspace(definition.clone()).unwrap();
    let worktree_key = octarium_api::WorkspaceKey {
        backend: f.workspace.backend.clone(),
        workspace: worktree_id,
    };

    let trace = Arc::new(Trace::default());
    let native = NativeSessionIdentity::new(
        SessionId::new("native-worktree"),
        NativeSessionRef::opaque("first", "native-worktree"),
    );
    *trace.native.lock().unwrap() = Some(native.clone());
    let directory = AgentDirectory::new(registry(&trace, [&[], &[]]), AgentKey::new("first"))
        .unwrap()
        .scoped(f.registry.clone(), worktree_key);
    let local = SessionId::new("local-worktree");
    directory.bind(&local).unwrap();
    let mut host = directory.host();
    host.start(AgentLaunchRequest::new(local.clone(), checkout.clone()))
        .unwrap();

    let (catalog, captured) = directory.history_catalog(&local).unwrap();
    assert_eq!(captured, native);
    catalog
        .open_history_pages(&checkout, &native, HistoryOpenLimits::default())
        .unwrap();
    assert!(matches!(
        catalog.open_history_pages(&f.root, &native, HistoryOpenLimits::default()),
        Err(HistoryPageError::Catalog(
            AgentCatalogError::Conflict { .. }
        ))
    ));
}
