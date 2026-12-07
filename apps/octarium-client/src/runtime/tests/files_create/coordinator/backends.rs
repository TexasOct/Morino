//! Concurrent authenticated lanes share the coordinator, not custody identity.
use super::*;

fn peer_at(
    backend: &BackendId,
    operations: impl Fn(&OperationRequest) -> Option<Outcome> + Send + 'static,
) -> ScriptedControl {
    let backend = backend.clone();
    let mut bootstrap = bootstrap();
    bootstrap.service.backend = WireBackendId {
        value: backend.as_str().into(),
    };
    ScriptedControl::with_registry_at(
        WireClientImport {
            schema: WIRE_SCHEMA_VERSION,
            backend: bootstrap.service.backend.clone(),
            format: CLIENT_IMPORT_FORMAT.into(),
            bytes: vec![],
        },
        bootstrap.service.clone(),
        move |request| {
            if request.name.as_str() == OPERATION_BOOTSTRAP {
                return Some(completed(bootstrap.clone()));
            }
            operations(request)
        },
    )
}
fn prepared_at(
    peer: &ScriptedControl,
    backend: &BackendId,
) -> octarium_ui_files::create::PreparedFileCreate {
    let mut bootstrap = bootstrap();
    bootstrap.service.backend = WireBackendId {
        value: backend.as_str().into(),
    };
    octarium_ui_files::create::FileCreateTarget::new(
        peer.control.client().requests().clone(),
        WorkspaceKey {
            backend: backend.clone(),
            workspace: workspace().workspace,
        },
        &bootstrap,
    )
    .capture_file_directory(
        &ServiceId {
            backend: backend.clone(),
            epoch: 7,
        },
        "alias".into(),
    )
    .unwrap()
    .prepare(FileOperationId::generate().unwrap(), "new.rs".into())
    .unwrap()
}

#[test]
fn a_blocked_backend_does_not_block_or_mix_another_backend_original() {
    let coordinator = Coordinator::default();
    let a = BackendId::parse("daemon-a").unwrap();
    let b = BackendId::parse("daemon-b").unwrap();
    let (entered, waiting) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let released = Mutex::new(released);
    let calls_a = Arc::new(AtomicUsize::new(0));
    let count_a = calls_a.clone();
    let peer_a = peer_at(&a, move |request| {
        if request.name.as_str() != OPERATION_FILE_CREATE {
            return None;
        }
        let request: WireFileCreateRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        Some(match request.action {
            WireFileCreateAction::Capture { scope, .. } => capture_reply(scope),
            WireFileCreateAction::Execute { intent, .. } => {
                count_a.fetch_add(1, Ordering::SeqCst);
                let receipt = receipt(intent.to_api().unwrap());
                entered.send(receipt.intent.clone()).unwrap();
                released.lock().unwrap().recv().unwrap();
                original_reply(&receipt)
            }
            _ => panic!("unexpected A observation"),
        })
    });
    let calls_b = Arc::new(AtomicUsize::new(0));
    let count_b = calls_b.clone();
    let peer_b = peer_at(&b, move |request| {
        if request.name.as_str() != OPERATION_FILE_CREATE {
            return None;
        }
        let request: WireFileCreateRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        Some(match request.action {
            WireFileCreateAction::Capture { scope, .. } => capture_reply(scope),
            WireFileCreateAction::Execute { intent, .. } => {
                count_b.fetch_add(1, Ordering::SeqCst);
                original_reply(&receipt(intent.to_api().unwrap()))
            }
            _ => panic!("unexpected B observation"),
        })
    });
    let prepared = prepared_at(&peer_a, &a);
    let ticket_a = coordinator
        .create_with(a.clone(), Admission::default(), move || {
            Ok((prepared, None))
        })
        .unwrap();
    let intent_a = waiting.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(
        matches!(coordinator.create_with(a.clone(), Admission::default(), || unreachable!()), Err(failure) if failure.code == ErrorCode::Busy)
    );
    let prepared = prepared_at(&peer_b, &b);
    let original_b = prepared.original().intent().clone();
    let ticket_b = coordinator
        .create_with(b.clone(), Admission::default(), move || {
            Ok((prepared, None))
        })
        .unwrap();
    let result_b = finish(&ticket_b);
    assert!(result_b.error.is_none());
    assert_eq!(result_b.original, Some(original_b));
    assert!(
        matches!(result_b.observation, Some(FileCreateObservation::Record { record }) if record.intent.key.backend == b)
    );
    assert!(!ticket_a.progress().finished);
    release.send(()).unwrap();
    let result_a = finish(&ticket_a);
    assert!(result_a.error.is_none());
    assert_eq!(result_a.original, Some(intent_a));
    assert!(
        matches!(result_a.observation, Some(FileCreateObservation::Record { record }) if record.intent.key.backend == a)
    );
    assert_eq!(calls_a.load(Ordering::SeqCst), 1);
    assert_eq!(calls_b.load(Ordering::SeqCst), 1);
}

#[test]
fn an_inspection_on_a_foreign_backend_never_sends_the_original_key() {
    let a = BackendId::parse("daemon-a").unwrap();
    let b = BackendId::parse("daemon-b").unwrap();
    let peer_a = peer_at(&a, |request| {
        if request.name.as_str() != OPERATION_FILE_CREATE {
            return None;
        }
        let request: WireFileCreateRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        let WireFileCreateAction::Capture { scope, .. } = request.action else {
            panic!("no Execute")
        };
        Some(capture_reply(scope))
    });
    let original = prepared_at(&peer_a, &a).original().intent().clone();
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let peer_b = peer_at(&b, move |request| {
        if request.name.as_str() == OPERATION_FILE_CREATE {
            seen.fetch_add(1, Ordering::SeqCst);
            panic!("foreign backend must not receive the original key");
        }
        None
    });
    let coordinator = Coordinator::default();
    let ticket = coordinator
        .inspect(original.clone(), move |original| {
            peer_b.control.inspect_file_create(original)
        })
        .unwrap();
    let progress = finish(&ticket);
    assert!(
        progress.error.is_none(),
        "the incompatible backend produces an unavailable outcome"
    );
    assert_eq!(progress.original, Some(original));
    assert!(matches!(
        progress.observation,
        Some(FileCreateObservation::Unknown { .. })
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}
