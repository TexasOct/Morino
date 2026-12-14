use super::*;

#[test]
fn actual_host_two_workspaces_and_none_keep_split_and_drafts_and_retire_admission() {
    let mut f = fixture(false);
    let original = std::fs::read(f.metadata.path()).unwrap();
    let activation = std::fs::read(f.host.paths.activation_path()).unwrap();
    let client = std::fs::read(f.host.paths.client_state_path(f.host.generation())).unwrap();
    let backend = std::fs::read(f.host.paths.backend_state_path(f.host.generation())).unwrap();
    let generation = f.host.generation.clone();
    let paths = f.host.paths.root().to_path_buf();
    let rollback_draft = f._dir.path().join("drafts-v1/preserved-draft");
    std::fs::create_dir_all(rollback_draft.parent().unwrap()).unwrap();
    std::fs::write(&rollback_draft, b"unsubmitted rollback bytes").unwrap();
    let client_draft = f
        .host
        .paths
        .client_drafts_dir(&generation)
        .join("preserved-client-draft");
    std::fs::create_dir_all(client_draft.parent().unwrap()).unwrap();
    std::fs::write(&client_draft, b"independent client draft bytes").unwrap();
    let preference_store =
        crate::persistence::open_paired_client_store(f.host.paths.clone(), generation.clone());
    let preferences = preference_store.load().unwrap();
    let first = switch(&mut f.host, Some(f.a.clone()));
    let handle = f.host.handle().unwrap();
    let service = handle.identity();
    let registry = handle.query(Query::Registry).unwrap();
    assert!(matches!(
        registry.wait_timeout(Duration::from_secs(2)).unwrap(),
        RequestPoll::Ready(Ok(QueryResult::Registry(_)))
    ));
    let subscription = handle
        .snapshot_subscribe(vec![], None)
        .unwrap()
        .subscription;
    let second = switch(&mut f.host, Some(f.b.clone()));
    assert_ne!(f.host.service_id().unwrap(), service);
    assert!(f.host.approve_rebind(&first).is_err());
    assert!(
        handle
            .command(Command::PrepareWorkspaceRelease {
                workspace: f.a.clone()
            })
            .is_err()
    );
    assert!(handle.snapshot_subscribe(vec![], None).is_err());
    let outcome = handle
        .query(Query::RequestOutcome {
            request: registry.id().clone(),
        })
        .unwrap();
    assert_eq!(outcome.id().service, service);
    assert!(outcome.id().sequence > registry.id().sequence);
    assert!(matches!(
        outcome.try_poll().unwrap(),
        RequestPoll::Ready(Ok(QueryResult::RequestOutcome(
            octarium_api::requests::RetainedOutcome::Query(Ok(_))
        )))
    ));
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        if matches!(
            subscription.try_poll().unwrap(),
            octarium_api::SubscriptionPoll::Closed
        ) {
            break;
        }
        assert!(Instant::now() < deadline);
    }
    assert!(matches!(
        f.host.poll_rebind(&second).unwrap(),
        HostRebindPoll::Rebound(_)
    ));
    switch(&mut f.host, None);
    assert!(f.host.handle().is_none());
    assert!(f.host.file_drafts().is_none());
    switch(&mut f.host, Some(f.a));
    assert_eq!(f.host.generation(), generation);
    assert_eq!(f.host.paths.root(), paths);
    assert_eq!(
        std::fs::read(&rollback_draft).unwrap(),
        b"unsubmitted rollback bytes"
    );
    assert_eq!(
        std::fs::read(&client_draft).unwrap(),
        b"independent client draft bytes"
    );
    assert_eq!(preference_store.load().unwrap(), preferences);
    assert_eq!(std::fs::read(f.metadata.path()).unwrap(), original);
    assert_eq!(
        std::fs::read(f.host.paths.activation_path()).unwrap(),
        activation
    );
    assert_eq!(
        std::fs::read(f.host.paths.client_state_path(&generation)).unwrap(),
        client
    );
    assert_eq!(
        std::fs::read(f.host.paths.backend_state_path(&generation)).unwrap(),
        backend
    );
    let mut preferences = preferences;
    preferences.appearance = crate::domain::settings::appearance::AppearancePreference::Dark;
    preference_store.apply(&preferences).unwrap();
    assert_eq!(preference_store.load().unwrap(), preferences);
    let current = read_pair(&f.host.paths, &generation, &f.host.backend_id).unwrap();
    assert_eq!(
        current.published.client_state.appearance,
        preferences.appearance
    );
    assert_eq!(
        std::fs::read(f.host.paths.backend_state_path(&generation)).unwrap(),
        backend
    );
    assert_eq!(std::fs::read(f.metadata.path()).unwrap(), original);
    assert_eq!(
        std::fs::read(f.host.paths.activation_path()).unwrap(),
        activation
    );
    f.host.shutdown(Duration::from_secs(2)).unwrap();
}

#[test]
fn actual_prepare_cancel_requires_explicit_approval_and_preserves_binding() {
    let mut f = fixture(true);
    let source = f.host.binding();
    let token = f.host.prepare_rebind(&source, Some(f.b.clone())).unwrap();
    let result = observe(&mut f.host, &token, |p| {
        matches!(p, HostRebindPoll::Prepared(_))
    });
    let HostRebindPoll::Prepared(Some(p)) = result else {
        panic!("actual capture");
    };
    assert_eq!(p.token.service, source.service.clone().unwrap());
    assert!(
        f.host
            .commit_rebind(&token, Duration::from_secs(1))
            .is_err()
    );
    f.host.cancel_rebind(&token).unwrap();
    observe(&mut f.host, &token, |p| {
        matches!(p, HostRebindPoll::Cancelled)
    });
    assert_eq!(f.host.binding(), source);
    assert!(f.host.cancel_rebind(&token).is_err());
    assert!(f.host.approve_rebind(&token).is_err());
    f.host.shutdown(Duration::from_secs(2)).unwrap();
}

#[test]
fn invalid_target_and_pair_changes_preserve_source_without_release_replay() {
    let mut f = fixture(true);
    let source = f.host.binding();
    let foreign = WorkspaceKey {
        backend: BackendId::parse("foreign").unwrap(),
        workspace: f.b.workspace.clone(),
    };
    assert!(f.host.prepare_rebind(&source, Some(foreign)).is_err());
    let missing = WorkspaceKey {
        backend: f.b.backend.clone(),
        workspace: WorkspaceId::parse("missing").unwrap(),
    };
    assert!(f.host.prepare_rebind(&source, Some(missing)).is_err());
    assert_eq!(f.host.binding(), source);
    let token = f.host.prepare_rebind(&source, Some(f.b)).unwrap();
    observe(&mut f.host, &token, |p| {
        matches!(p, HostRebindPoll::Prepared(_))
    });
    f.host.approve_rebind(&token).unwrap();
    observe(&mut f.host, &token, |p| {
        matches!(p, HostRebindPoll::Approved(_))
    });
    let path = f.host.paths.activation_path();
    let bytes = std::fs::read(&path).unwrap();
    std::fs::write(&path, b"corrupt fixture").unwrap();
    f.host
        .commit_rebind(&token, Duration::from_secs(2))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if matches!(
            f.host.poll_rebind(&token).unwrap(),
            HostRebindPoll::Failed {
                phase: HostRebindPhase::Validating,
                ..
            }
        ) {
            break;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(f.host.binding(), source);
    assert!(!f.host.transition.as_ref().unwrap().committed);
    assert!(
        f.host
            .commit_rebind(&token, Duration::from_secs(2))
            .is_err()
    );
    std::fs::write(&path, bytes).unwrap();
    f.host.cancel_rebind(&token).unwrap();
    observe(&mut f.host, &token, |p| {
        matches!(p, HostRebindPoll::Cancelled)
    });
    f.host.shutdown(Duration::from_secs(2)).unwrap();
}
