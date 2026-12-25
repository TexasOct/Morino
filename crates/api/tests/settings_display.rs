use morino_api::{
    commands::ThinkingChoice,
    identity::{BackendId, RuntimeLease, ServiceId, SessionKey, WorkspaceKey},
    snapshots::{Selection, SettingsSnapshot},
};
use morino_domain::{SessionId, workspace::WorkspaceId};

#[test]
fn runtime_confirmation_requires_a_lease_without_falling_back_to_stale_selection() {
    let local = Selection {
        thinking: Some(ThinkingChoice("local".into())),
        ..Default::default()
    };
    let confirmed = Selection {
        thinking: Some(ThinkingChoice("runtime".into())),
        ..Default::default()
    };
    let backend = BackendId::parse("display-test").unwrap();
    let lease = RuntimeLease {
        service: ServiceId {
            backend: backend.clone(),
            epoch: 1,
        },
        session: SessionKey {
            workspace: WorkspaceKey {
                backend,
                workspace: WorkspaceId::parse("display").unwrap(),
            },
            session: SessionId::new("display"),
        },
        generation: 1,
    };
    let mut settings = SettingsSnapshot {
        local: Some(local),
        confirmed: Some(confirmed),
        ..Default::default()
    };
    assert_eq!(
        settings.displayed().unwrap().thinking.as_ref().unwrap().0,
        "local"
    );
    settings.confirmed_lease = Some(lease);
    assert_eq!(
        settings.displayed().unwrap().thinking.as_ref().unwrap().0,
        "runtime"
    );
    settings.confirmed = None;
    assert!(settings.displayed().is_none());
    settings.confirmed_lease = None;
    assert_eq!(
        settings.displayed().unwrap().thinking.as_ref().unwrap().0,
        "local"
    );
    settings.local = None;
    assert!(settings.displayed().is_none());
}
