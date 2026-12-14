use super::*;
use octarium_api::{BackendError, BackendId};
use octarium_domain::{SessionId, workspace::WorkspaceId};

fn capture() -> SessionCapture {
    let backend = BackendId::parse("naming").unwrap();
    SessionCapture {
        request: 1,
        service: ServiceId {
            backend: backend.clone(),
            epoch: 1,
        },
        session: SessionKey {
            workspace: WorkspaceKey {
                backend,
                workspace: WorkspaceId::new(),
            },
            session: SessionId::new("first"),
        },
        opening_incarnation: 1,
    }
}

#[tokio::test(flavor = "current_thread")]
async fn pending_or_unknown_session_rename_refuses_only_the_same_session() {
    let capture = capture();
    let runtime = tokio::runtime::Handle::current();
    for phase in [Phase::Pending, Phase::Unknown("lost reply".into())] {
        let original = SessionTicket::default();
        original.0.lock().unwrap().phase = phase;
        let mut renames = Renames::default();
        renames.0.insert(capture.session.clone(), original);
        let result = renames.start(
            &runtime,
            capture.clone(),
            "Name".into(),
            SessionTicket::default(),
            || panic!("duplicate must not resolve a lane"),
        );
        assert_eq!(
            result.unwrap_err(),
            "An original session rename is still unresolved"
        );
        let mut other = capture.clone();
        other.session.session = SessionId::new("different");
        let result = renames.start(
            &runtime,
            other,
            "Name".into(),
            SessionTicket::default(),
            || None,
        );
        assert_eq!(
            result.unwrap_err(),
            "The captured acquired workspace is unavailable"
        );
    }
}

#[test]
fn session_reply_maps_a_registry_applied_receipt_to_completion() {
    assert_eq!(session_phase(Ok(RequestPoll::Pending)), Phase::Pending);
    assert_eq!(
        session_phase(Ok(RequestPoll::Ready(Ok(CommandResult::Applied {
            revision: 9
        })))),
        Phase::Completed
    );
    let ambiguous = [CommandResult::SessionOpened(capture().session)];
    for result in ambiguous {
        assert!(matches!(
            session_phase(Ok(RequestPoll::Ready(Ok(result)))),
            Phase::Unknown(_)
        ));
    }
    for code in [
        ErrorCode::InvalidInput,
        ErrorCode::Unsupported,
        ErrorCode::Denied,
        ErrorCode::NotOpen,
        ErrorCode::StaleGeneration,
        ErrorCode::Busy,
        ErrorCode::QueueFull,
    ] {
        assert!(matches!(
            session_phase(Ok(RequestPoll::Ready(Err(BackendError::new(
                code, "refused"
            ))))),
            Phase::Failed(_)
        ));
    }
    for result in [
        Ok(RequestPoll::Ready(Err(BackendError::new(
            ErrorCode::DeadlineExceeded,
            "late",
        )))),
        Err(BackendError::new(ErrorCode::Closed, "gone")),
    ] {
        assert!(matches!(session_phase(result), Phase::Unknown(_)));
    }
}

fn session_row(key: SessionKey, incarnation: Option<u64>) -> SessionRow {
    SessionRow::from_record(crate::reading::row::RowRecord {
        reading_namespace: 0,
        key,
        title: "Session A".into(),
        state: octarium_domain::RuntimeState::Running,
        revision: 1,
        generation: Some(1),
        incarnation,
        transcript: Default::default(),
        composer: Default::default(),
        completion: Default::default(),
        agent: Default::default(),
        session_settings: Default::default(),
        subagents: Default::default(),
        stop: Default::default(),
        queue: Default::default(),
        recovery_status: String::new(),
        permissions: Vec::new(),
        permission_timeout: None,
        history_error: None,
    })
}

#[test]
fn session_capture_requires_original_observation_but_not_an_agent() {
    let capture = capture();
    let sessions = vec![session_row(
        capture.session.clone(),
        Some(capture.opening_incarnation),
    )];
    let live_scope = Some((&capture.service, &capture.session.workspace));
    assert!(capture.current(capture.request, live_scope, &sessions));

    let mut stale_request = capture.clone();
    stale_request.request += 1;
    assert!(!stale_request.current(capture.request, live_scope, &sessions));

    let mut stale_service = capture.clone();
    stale_service.service.epoch += 1;
    assert!(!stale_service.current(capture.request, live_scope, &sessions));

    let mut stale_incarnation = capture.clone();
    stale_incarnation.opening_incarnation += 1;
    assert!(!stale_incarnation.current(capture.request, live_scope, &sessions));

    let mut wrong_backend = capture.clone();
    wrong_backend.session.workspace.backend = BackendId::parse("other").unwrap();
    assert!(!wrong_backend.current(capture.request, live_scope, &sessions));

    let other_workspace = WorkspaceKey {
        backend: capture.service.backend.clone(),
        workspace: WorkspaceId::parse("other").unwrap(),
    };
    assert!(!capture.current(
        capture.request,
        Some((&capture.service, &other_workspace)),
        &sessions,
    ));
    assert!(!capture.current(capture.request, None, &sessions));

    let duplicate = vec![sessions[0].clone(), sessions[0].clone()];
    assert!(!capture.current(capture.request, live_scope, &duplicate));
}
