#[cfg(unix)]
#[test]
fn canonical_binding_is_per_runtime_consumed_on_failure_and_never_relabels_old_stdout() {
    use std::os::unix::fs::PermissionsExt;

    use morino_logging::{IdentityKind, LogContext};

    use super::*;
    let root = tempfile::tempdir().unwrap();
    let script = root.path().join("PRIVATE_runtime");
    std::fs::write(&script, "#!/bin/sh\nwhile IFS= read -r line; do printf '%s\\n' '{\"type\":\"agent_start\"}'; done\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let guard = morino_logging::start(
        morino_logging::LoggingOptions::new()
            .with_directory(root.path().join("logs"))
            .unwrap()
            .with_stderr(false),
    )
    .unwrap();
    let logger = guard.logger();
    let a = LogContext::new().with_reference(
        IdentityKind::Session,
        logger
            .reference(IdentityKind::Session, None, "PRIVATE_a")
            .unwrap(),
    );
    let b = LogContext::new().with_reference(
        IdentityKind::Session,
        logger
            .reference(IdentityKind::Session, None, "PRIVATE_b")
            .unwrap(),
    );
    let id = SessionId::new("PRIVATE_same_session");
    let other = SessionId::new("PRIVATE_other_session");
    let mut supervisor = RuntimeSupervisor::new(script);
    supervisor.set_logger(Some(logger.clone()));
    supervisor.bind_session_identity(&id, a.clone());
    let generation = supervisor
        .start(id.clone(), root.path(), root.path(), None)
        .unwrap();
    assert_eq!(
        supervisor
            .session_events(&id)
            .producer
            .context(&logger, &id.0, generation)
            .session_ref(),
        a.session_ref()
    );
    supervisor
        .send_command(&id, json!({"type":"prompt"}))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let old = loop {
        if let Some(event) = supervisor
            .poll()
            .into_iter()
            .find(|event| event.observation.is_stdout())
        {
            break event;
        }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    };
    let old_context = old.observation.context(&logger, &id.0, generation);
    // A second active runtime binds independently, not by mutating the base sender.
    supervisor.bind_session_identity(&other, b.clone());
    let other_generation = supervisor
        .start(other.clone(), root.path(), root.path(), None)
        .unwrap();
    assert_eq!(
        supervisor
            .session_events(&other)
            .producer
            .context(&logger, &other.0, other_generation)
            .session_ref(),
        b.session_ref()
    );
    assert_eq!(
        supervisor
            .session_events(&id)
            .producer
            .context(&logger, &id.0, generation)
            .session_ref(),
        a.session_ref()
    );
    assert!(matches!(
        supervisor.stop(&id, Duration::from_secs(1)),
        RuntimeStopOutcome::Stopped { .. }
    ));
    while supervisor.stopping.contains_key(&id) {
        supervisor.poll();
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    // A failed matching attempt consumes b; the next unbound start must not inherit it.
    supervisor.bind_session_identity(&id, b.clone());
    assert!(
        supervisor
            .start(
                id.clone(),
                &root.path().join("PRIVATE_missing"),
                root.path(),
                None
            )
            .is_err()
    );
    assert!(supervisor.next_session_identity.is_none());
    let fallback = supervisor
        .start(id.clone(), root.path(), root.path(), None)
        .unwrap();
    assert_ne!(
        supervisor
            .session_events(&id)
            .producer
            .context(&logger, &id.0, fallback)
            .session_ref(),
        b.session_ref()
    );
    assert!(matches!(
        supervisor.stop(&id, Duration::from_secs(1)),
        RuntimeStopOutcome::Stopped { .. }
    ));
    while supervisor.stopping.contains_key(&id) {
        supervisor.poll();
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    supervisor.bind_session_identity(&id, b.clone());
    let replacement = supervisor
        .start(id.clone(), root.path(), root.path(), None)
        .unwrap();
    assert!(replacement > generation);
    assert_eq!(
        supervisor
            .session_events(&id)
            .producer
            .context(&logger, &id.0, replacement)
            .session_ref(),
        b.session_ref()
    );
    assert_eq!(
        old.observation
            .context(&logger, "PRIVATE_rebound_argument", generation),
        old_context
    );
    let old_json = serde_json::to_value(&old_context).unwrap();
    let current_json = serde_json::to_value(supervisor.session_events(&id).producer.context(
        &logger,
        &id.0,
        replacement,
    ))
    .unwrap();
    assert_ne!(old_json["session_ref"], current_json["session_ref"]);
    assert_eq!(
        old_json["runtime_owner_ref"],
        current_json["runtime_owner_ref"]
    );
    assert!(matches!(
        supervisor.stop(&id, Duration::from_secs(1)),
        RuntimeStopOutcome::Stopped { .. }
    ));
    assert!(matches!(
        supervisor.stop(&other, Duration::from_secs(1)),
        RuntimeStopOutcome::Stopped { .. }
    ));
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
}
