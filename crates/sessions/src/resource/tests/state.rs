use octarium_api::{BackendId, SessionKey, WorkspaceKey, snapshots::SessionSnapshot};

use super::{
    ComposerMode, IdentityError, OpenTabRegistry, OpenTabResult, Path, PathBuf, PiEvent,
    RestorePathError, RestoredPathStatus, RoutedEvent, RuntimeState, SessionId, SessionResource,
    WorkspaceFileId, WorkspaceId, WorkspaceRestoreResolver, WorkspaceTabKey, message_end, pi_event,
    queue_update, resource, summary, tempdir,
};

/// Minimal authoritative observation for one session; callers vary only the
/// file source and the fields under test.
fn observation(session_file: Option<&str>) -> SessionSnapshot {
    let session = SessionId::new("session-1");
    SessionSnapshot {
        reading_window: None,
        read_state: Default::default(),
        key: SessionKey {
            workspace: WorkspaceKey {
                backend: BackendId::parse("local").unwrap(),
                workspace: WorkspaceId::new(),
            },
            session: session.clone(),
        },
        summary: crate::domain::SessionSummary {
            id: session,
            session_file: session_file.map(PathBuf::from),
            workspace_root: PathBuf::from("/workspace"),
            name: None,
            name_display: None,
            first_message: None,
            last_activity: 0,
            runtime_state: RuntimeState::Idle,
            unread_activity: false,
        },
        opening: None,
        generation: Some(1),
        input_capabilities: None,
        permissions: vec![],
        permission_timeout: None,
        commands: None,
        transition_prepared: false,
        extension_request_version: None,
        editor_text: None,
        revision: 1,
        transcript: Default::default(),
        conversation: (&crate::domain::ConversationState::default()).into(),
        settings: Default::default(),
        runtime: RuntimeState::Idle,
        queue: vec![],
        queue_state: None,
    }
}

#[test]
fn startup_uses_the_prompt_draft_without_touching_steering() {
    let mut resource = resource("session-1");
    resource.set_composer_mode(ComposerMode::Steer);
    resource.drafts_mut().prompt = "first prompt".into();
    resource.drafts_mut().steer = "queued steer".into();
    resource.attach_runtime(1).unwrap();

    assert_eq!(resource.runtime_state(), &RuntimeState::Starting);
    assert!(resource.has_active_work()); // Close still needs a decision.
    assert!(!resource.uses_queue_drafts());
    // Both composer adapters select Prompt while Starting; the controller
    // clears this same slot after successful plain delivery.
    if !resource.uses_queue_drafts() {
        resource.drafts_mut().prompt.clear();
    }
    assert!(resource.drafts().prompt.is_empty());
    assert_eq!(resource.drafts().steer, "queued steer");
}

#[test]
fn startup_to_idle_or_running_switches_only_the_delivery_policy() {
    let mut idle = resource("idle");
    idle.attach_runtime(1).unwrap();
    assert!(!idle.uses_queue_drafts());
    assert_eq!(
        idle.route_runtime_event((pi_event("idle", 1, PiEvent::AgentSettled)).into()),
        RoutedEvent::Applied
    );
    assert_eq!(idle.runtime_state(), &RuntimeState::Idle);
    assert!(!idle.uses_queue_drafts());

    let mut running = resource("running");
    running.attach_runtime(1).unwrap();
    assert!(!running.uses_queue_drafts());
    assert_eq!(
        running.route_runtime_event((pi_event("running", 1, PiEvent::AgentStart)).into()),
        RoutedEvent::Applied
    );
    assert_eq!(running.runtime_state(), &RuntimeState::Running);
    assert!(running.uses_queue_drafts());
    running.set_composer_mode(ComposerMode::FollowUp);
    running.drafts_mut().prompt = "next plain prompt".into();
    running.drafts_mut().follow_up = "queued follow up".into();
    if running.uses_queue_drafts() && running.composer_mode() == ComposerMode::FollowUp {
        running.drafts_mut().follow_up.clear();
    }
    assert_eq!(running.drafts().prompt, "next plain prompt");
    assert!(running.drafts().follow_up.is_empty());
}

#[test]
fn independent_sessions_keep_independent_state() {
    let mut first = resource("session-a");
    let mut second = resource("session-b");
    first.attach_runtime(1).unwrap();
    second.attach_runtime(1).unwrap();

    assert_eq!(
        first.route_runtime_event((pi_event("session-a", 1, message_end("hello"))).into()),
        RoutedEvent::Applied
    );
    assert_eq!(first.conversation().timeline.len(), 1);
    assert!(second.conversation().timeline.is_empty());

    first.drafts_mut().prompt = "first draft".into();
    second.drafts_mut().prompt = "second draft".into();
    assert_eq!(first.drafts().prompt, "first draft");
    assert_eq!(second.drafts().prompt, "second draft");

    first.set_composer_mode(ComposerMode::FollowUp);
    assert_eq!(second.composer_mode(), ComposerMode::Steer);

    assert_eq!(
        first.route_runtime_event((pi_event("session-a", 1, queue_update(&["steer"]))).into()),
        RoutedEvent::Applied
    );
    assert_eq!(
        first.conversation().steering_queue,
        vec!["steer".to_owned()]
    );
    assert!(second.conversation().steering_queue.is_empty());

    first.set_active(true);
    assert!(first.is_active());
    assert!(!second.is_active());
    assert_ne!(first.session_id(), second.session_id());
}

#[test]
fn duplicate_open_focuses_the_retained_resource() {
    #[derive(Clone, Debug)]
    struct StubResolver {
        root: PathBuf,
    }

    impl WorkspaceRestoreResolver for StubResolver {
        fn workspace_root(&self) -> &Path {
            &self.root
        }

        fn workspace_identity(&self) -> Result<WorkspaceId, IdentityError> {
            Ok(WorkspaceId::parse("test-workset-session-resource").unwrap())
        }

        fn canonical_file_identity(
            &self,
            path: &WorkspaceFileId,
        ) -> Result<WorkspaceFileId, RestorePathError> {
            Ok(path.clone())
        }

        fn restored_path_status(
            &self,
            _path: &WorkspaceFileId,
        ) -> Result<RestoredPathStatus, RestorePathError> {
            Ok(RestoredPathStatus::Missing)
        }
    }

    let directory = tempdir().unwrap();
    let resolver = StubResolver {
        root: directory.path().to_path_buf(),
    };
    let key = WorkspaceTabKey::session(SessionId::new("session-1"));
    let mut registry: OpenTabRegistry<SessionResource> = OpenTabRegistry::new(&resolver);
    let mut builds = 0;

    match registry.open_or_focus(key.clone(), |_| {
        builds += 1;
        SessionResource::new(summary("session-1"))
    }) {
        Ok(OpenTabResult::Opened(_)) => {}
        other => panic!("expected the first open to build a resource: {other:?}"),
    }

    // The first open owns the retained resource; transient state is set on
    // the registry entry so the second open can prove it was not rebuilt.
    {
        let opened = registry
            .lookup_mut(&key)
            .unwrap()
            .expect("the resource is registered");
        opened.attach_runtime(4).unwrap();
        opened.drafts_mut().prompt = "half typed".into();
        opened.set_composer_mode(ComposerMode::FollowUp);
        opened.set_active(false);
    }

    match registry.open_or_focus(key.clone(), |_| {
        builds += 1;
        SessionResource::new(summary("session-1"))
    }) {
        Ok(OpenTabResult::FocusExisting(retained)) => {
            assert_eq!(retained.runtime_generation(), Some(4));
            assert_eq!(retained.drafts().prompt, "half typed");
            assert_eq!(retained.composer_mode(), ComposerMode::FollowUp);
            assert!(!retained.is_active());
            // Reopening focuses the existing resource; it must not attach a
            // second runtime generation.
            assert_eq!(retained.runtime_generation(), Some(4));
        }
        other => panic!("expected the second open to focus the existing resource: {other:?}"),
    }

    assert_eq!(builds, 1);
    assert_eq!(registry.len(), 1);
}

#[test]
fn catalog_identity_is_read_only_while_mutable_fields_have_setters() {
    let mut resource = resource("session-1");
    resource.set_observed_name(Some("Renamed".into()));
    resource.set_session_file(Some(PathBuf::from("/sessions/session-1.jsonl")));
    resource.summary.unread_activity = true;
    resource.summary.last_activity = 42;

    assert_eq!(resource.summary().name.as_deref(), Some("Renamed"));
    assert_eq!(
        resource.summary().session_file.as_deref(),
        Some(Path::new("/sessions/session-1.jsonl"))
    );
    assert!(resource.summary().unread_activity);
    assert_eq!(resource.summary().last_activity, 42);
    // Stable identity and workspace root keep their original values.
    assert_eq!(resource.session_id(), &SessionId::new("session-1"));
    assert_eq!(
        resource.summary().workspace_root,
        PathBuf::from("/workspace")
    );
}

#[test]
fn generated_skill_live_title_matches_history_and_retains_raw_prompt() {
    for suffix in ["", "\n\nActual request"] {
        let mut resource = resource("skill");
        let text = format!(
            "<skill name=\"design\" location=\"/tmp/design.md\">\nReferences are relative to /tmp.\n\nSECRET\n</skill>{suffix}"
        );
        let raw = serde_json::json!({"role":"user", "content":text});
        let message = crate::pi::protocol::normalize_message(raw.clone());
        resource.cache_first_message(&message);
        assert_eq!(
            resource.summary().display_name_or("empty"),
            if suffix.is_empty() {
                "/skill:design"
            } else {
                "Actual request"
            }
        );
        assert_eq!(message.raw, raw);
        assert_eq!(
            crate::domain::session::catalog::first_user_text(&message).as_deref(),
            Some(text.as_str())
        );
    }
}

#[test]
fn history_source_is_per_resource_and_clone_stable() {
    let first = resource("session-1");
    let second = resource("session-1");
    assert_eq!(first.session_id(), second.session_id());
    // Same SessionId does not make two resources one history source.
    assert!(!first.history_source().same_source(&second.history_source()));

    let token = first.history_source();
    assert!(token.same_source(&first.history_source()));
    assert!(first.history_source().same_source(&token));
    assert!(!second.history_source().same_source(&token));
}

#[test]
fn native_identity_changes_rotate_history_source_but_not_retained_owner() {
    let mut resource = resource("session-1");
    let owner = resource.retained_owner();

    resource.adopt_native_session_id(SessionId::new("native-a"));
    let a = resource.history_source();
    assert!(resource.retained_owner().same_owner(&owner));

    // Re-adopting the same native identity is not a source change.
    resource.adopt_native_session_id(SessionId::new("native-a"));
    assert!(resource.history_source().same_source(&a));
    assert!(resource.retained_owner().same_owner(&owner));

    resource.adopt_native_session_id(SessionId::new("native-b"));
    let b = resource.history_source();
    assert!(!b.same_source(&a));
    assert!(resource.retained_owner().same_owner(&owner));

    // A -> B -> A: the value returns but the source generation does not.
    resource.adopt_native_session_id(SessionId::new("native-a"));
    let back_to_a = resource.history_source();
    assert!(!back_to_a.same_source(&a));
    assert!(!back_to_a.same_source(&b));
    assert!(resource.retained_owner().same_owner(&owner));
}

#[test]
fn session_file_changes_rotate_history_source_but_not_retained_owner() {
    let mut resource = resource("session-1");
    let owner = resource.retained_owner();

    resource.set_session_file(None);
    let none = resource.history_source();
    assert!(resource.retained_owner().same_owner(&owner));

    resource.set_session_file(Some(PathBuf::from("/sessions/a.jsonl")));
    let a = resource.history_source();
    assert!(!a.same_source(&none));
    assert!(resource.retained_owner().same_owner(&owner));

    resource.set_session_file(Some(PathBuf::from("/sessions/a.jsonl")));
    assert!(resource.history_source().same_source(&a));
    assert!(resource.retained_owner().same_owner(&owner));

    resource.set_session_file(Some(PathBuf::from("/sessions/b.jsonl")));
    let b = resource.history_source();
    assert!(!b.same_source(&a));
    assert!(resource.retained_owner().same_owner(&owner));

    resource.set_session_file(Some(PathBuf::from("/sessions/a.jsonl")));
    let back_to_a = resource.history_source();
    assert!(!back_to_a.same_source(&a));
    assert!(resource.retained_owner().same_owner(&owner));

    // Some -> None is a real source change.
    resource.set_session_file(None);
    let cleared = resource.history_source();
    assert!(!cleared.same_source(&none));
    assert!(!cleared.same_source(&back_to_a));
    assert!(resource.retained_owner().same_owner(&owner));
}

#[test]
fn viewport_custody_is_revoked_before_file_or_native_aba_can_republish() {
    for native in [false, true] {
        let mut resource = resource("session-1");
        let update = |value: &str, resource: &mut SessionResource| {
            if native {
                resource.adopt_native_session_id(SessionId::new(value));
            } else {
                resource.set_session_file(Some(PathBuf::from(value)));
            }
        };
        let initial = resource.viewport_custody().unwrap();
        update("a", &mut resource);
        assert!(!initial.with_current(&mut || panic!("old locator still verifies")));
        resource.attach_runtime(1).unwrap();
        let first = resource.viewport_custody().unwrap();
        update("a", &mut resource);
        assert!(first.with_current(&mut || {}));
        update("b", &mut resource);
        update("a", &mut resource);
        assert!(!first.with_current(&mut || panic!("old publication still verifies")));
        assert!(resource.viewport_custody().is_none());
    }
}

#[test]
fn title_activity_and_runtime_changes_keep_history_source() {
    let mut resource = resource("session-1");
    let source = resource.history_source();

    resource.set_observed_name(Some("Renamed".into()));
    resource.summary.unread_activity = true;
    resource.summary.last_activity = 42;
    assert!(resource.history_source().same_source(&source));

    // Runtime ownership changes are fenced by the lease, not by source identity.
    resource.attach_runtime(1).unwrap();
    assert!(resource.history_source().same_source(&source));
    resource.note_exit(Some(0));
    assert!(resource.history_source().same_source(&source));
}

#[test]
fn observation_rotates_history_source_only_for_a_changed_file() {
    let mut resource = resource("session-1");
    let source = resource.history_source();

    let custody = resource.viewport_custody().unwrap();
    resource.adopt_observation(observation(None)).unwrap();
    assert!(resource.history_source().same_source(&source));
    assert!(!custody.with_current(&mut || panic!("adopted observation reused old custody")));
    assert!(resource.viewport_custody().is_none());

    resource
        .adopt_observation(observation(Some("/sessions/a.jsonl")))
        .unwrap();
    let a = resource.history_source();
    assert!(!a.same_source(&source));

    resource
        .adopt_observation(observation(Some("/sessions/a.jsonl")))
        .unwrap();
    assert!(resource.history_source().same_source(&a));

    resource
        .adopt_observation(observation(Some("/sessions/b.jsonl")))
        .unwrap();
    let b = resource.history_source();
    assert!(!b.same_source(&a));

    resource
        .adopt_observation(observation(Some("/sessions/a.jsonl")))
        .unwrap();
    let back_to_a = resource.history_source();
    assert!(!back_to_a.same_source(&a));

    resource.adopt_observation(observation(None)).unwrap();
    let cleared = resource.history_source();
    assert!(!cleared.same_source(&back_to_a));

    // Rejected observations must leave the marker untouched, even when the
    // rejected snapshot names a different file.
    let mut foreign = observation(Some("/sessions/c.jsonl"));
    foreign.key.session = SessionId::new("other-session");
    assert!(resource.adopt_observation(foreign).is_err());
    assert!(resource.history_source().same_source(&cleared));

    let mut stale = observation(Some("/sessions/c.jsonl"));
    stale.generation = Some(0);
    assert!(resource.adopt_observation(stale).is_err());
    assert!(resource.history_source().same_source(&cleared));
}
