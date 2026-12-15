//! Fresh launch confirmation is a new binding, never an idempotent adoption.
#[path = "fresh_start/cleanup.rs"]
mod cleanup;
use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use octarium_agent_protocol::{
    AgentCatalogError, AgentCommandError, AgentEnvelope, AgentFactory, AgentKey,
    AgentLaunchRequest, AgentRegistration, AgentRegistry, AgentRuntimeHost, AgentStartError,
    AgentStartResult, AgentStatus, AgentStopOutcome, BoundedPoll, BoundedPollBatch, ExtensionReply,
    NativeSessionIdentity, NativeSessionRef, PromptDelivery, QueueCustody, Receipt, SessionIntent,
};
use octarium_domain::SessionId;
use octarium_store::persistence::SessionBinding;

use octarium_agents::AgentDirectory;

use crate::test_support::{Fake, Fixture, Trace, fixture};

fn pi_directory(f: &Fixture, trace: &Arc<Trace>) -> AgentDirectory {
    let fake = Arc::new(Fake {
        key: "pi",
        saved: Vec::new(),
        trace: trace.clone(),
    });
    let mut registry = AgentRegistry::new();
    registry
        .register(AgentRegistration::new(fake.clone(), fake.clone()).with_catalog(fake))
        .unwrap();
    AgentDirectory::new(registry, AgentKey::new("pi"))
        .unwrap()
        .scoped(f.registry.clone(), f.workspace.clone())
}

#[test]
fn fresh_catalog_never_substitutes_a_saved_or_confirmed_source() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    let directory = pi_directory(&f, &trace);
    let id = SessionId::new("fresh-catalog-source");
    let (_, epoch) = f
        .registry
        .bind_session_launch(&f.workspace.workspace, id.clone(), Some("pi"), "pi")
        .unwrap();
    let mut request = AgentLaunchRequest::new(id.clone(), &f.root);
    request.fresh_membership_epoch = Some(epoch);
    let catalog = directory.composite_catalog();
    assert!(catalog.execution_source(&request).unwrap().is_none());
    request.resume = Some(NativeSessionRef::opaque("pi", "old-source"));
    assert!(matches!(
        catalog.execution_source(&request),
        Err(AgentCatalogError::Conflict { .. })
    ));
    request.resume = None;
    let mut unscoped_registry = AgentRegistry::new();
    let fake = Arc::new(Fake {
        key: "pi",
        saved: Vec::new(),
        trace: trace.clone(),
    });
    unscoped_registry
        .register(AgentRegistration::new(fake.clone(), fake.clone()).with_catalog(fake))
        .unwrap();
    let unscoped = AgentDirectory::new(unscoped_registry, AgentKey::new("pi")).unwrap();
    assert!(matches!(
        unscoped.composite_catalog().execution_source(&request),
        Err(AgentCatalogError::Conflict { .. })
    ));
    f.registry
        .confirm_session_launch(
            SessionBinding::new(
                id,
                f.workspace.workspace.clone(),
                AgentKey::new("pi"),
                NativeSessionIdentity::new(
                    SessionId::new("old-native"),
                    NativeSessionRef::opaque("pi", "old-source"),
                ),
            ),
            epoch,
        )
        .unwrap();
    assert!(matches!(
        catalog.execution_source(&request),
        Err(AgentCatalogError::Conflict { .. })
    ));
    assert!(trace.launches.lock().unwrap().is_empty());
}

#[test]
fn fresh_confirmation_refuses_even_an_identical_binding_created_during_start() {
    for identical in [false, true] {
        let f = fixture();
        let trace = Arc::new(Trace::default());
        let directory = pi_directory(&f, &trace);
        let id = SessionId::new("reserved-fresh");
        let (_, epoch) = f
            .registry
            .bind_session_launch(&f.workspace.workspace, id.clone(), Some("pi"), "pi")
            .unwrap();
        let native = NativeSessionIdentity::new(
            SessionId::new("new-native"),
            NativeSessionRef::opaque("pi", "new-native"),
        );
        *trace.native.lock().unwrap() = Some(native.clone());
        let competing = SessionBinding::new(
            id.clone(),
            f.workspace.workspace.clone(),
            AgentKey::new("pi"),
            if identical {
                native.clone()
            } else {
                NativeSessionIdentity::new(
                    SessionId::new("competing-native"),
                    NativeSessionRef::opaque("pi", "competing-native"),
                )
            },
        );
        let registry = f.registry.clone();
        let expected = competing.clone();
        *trace.before_ready.lock().unwrap() = Some(Box::new(move || {
            registry.confirm_session_launch(competing, epoch).unwrap();
        }));
        let mut host = directory.host();
        let mut request = AgentLaunchRequest::new(id.clone(), &f.root);
        request.fresh_membership_epoch = Some(epoch);
        assert!(
            host.start(request.clone()).is_err(),
            "even an identical competing binding cannot acknowledge this fresh launch"
        );
        assert_eq!(f.registry.session_binding(&id), Some(expected));
        assert_eq!(trace.launches.lock().unwrap().len(), 1);
        assert_eq!(trace.stops.load(Ordering::SeqCst), 1);
        // This fake deliberately has no physical-drain port. NotRunning alone
        // cannot release the failed generation's retained responsibility.
        assert!(matches!(
            host.status(&id),
            AgentStatus::Stopping { generation: 1 }
        ));
        assert!(host.start(request).is_err());
        assert!(
            host.send(
                &id,
                SessionIntent::Prompt {
                    text: "never delivered".into(),
                    images: Vec::new(),
                    delivery: PromptDelivery::Now
                }
            )
            .is_err()
        );
        assert_eq!(trace.launches.lock().unwrap().len(), 1);
    }
}
