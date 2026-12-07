//! Backend replacement may change publication, never the original receipt lane.
mod preparation;
use octarium_wire::{
    catalog::OPERATION_REGISTRY_COMMAND,
    ids::{WireBackendId, WireServiceId},
    lifecycle::{
        OPERATION_REQUEST_OUTCOME, WireCommandOutcome, WireRequestOutcomeRequest,
        WireRetainedOutcome,
    },
};

use super::*;

fn at(backend: &str, epoch: u128) -> (Snapshot, Capture) {
    let (mut model, mut capture) = model();
    let backend = octarium_api::BackendId::parse(backend).unwrap();
    capture.service.backend = backend.clone();
    capture.service.epoch = epoch;
    capture.workspace.backend = backend;
    model.registry_service = Some(capture.service.clone());
    model.workspaces[0].key = capture.workspace.clone();
    (model, capture)
}
fn peer_at(
    capture: &Capture,
    operations: impl Fn(&OperationRequest) -> Option<Outcome> + Send + 'static,
) -> ScriptedControl {
    let service = WireServiceId {
        backend: WireBackendId {
            value: capture.service.backend.as_str().into(),
        },
        epoch: capture.service.epoch,
    };
    ScriptedControl::with_registry_at(
        WireClientImport {
            schema: octarium_wire::WIRE_SCHEMA_VERSION,
            backend: service.backend.clone(),
            format: octarium_wire::registry::CLIENT_IMPORT_FORMAT.into(),
            bytes: vec![],
        },
        service,
        operations,
    )
}
fn completed(value: impl serde::Serialize) -> Outcome {
    Outcome::Completed {
        body: serde_json::to_value(value).unwrap(),
    }
}

#[test]
fn unknown_backend_a_does_not_block_b_or_probe_through_b_and_same_backend_reconnect_never_replays()
{
    let (model_a, capture_a) = at("backend-a", 7);
    let (model_b, capture_b) = at("backend-b", 9);
    let calls_a = Arc::new(Mutex::new(Vec::new()));
    let calls_b = Arc::new(Mutex::new(Vec::new()));
    let log = calls_a.clone();
    let result_a = WireCommandResult::try_from(&receipt(&capture_a)).unwrap();
    let peer_a = peer_at(&capture_a, move |request| match request.name.as_str() {
        OPERATION_REGISTRY_COMMAND => {
            log.lock().unwrap().push(request.clone());
            Some(Outcome::Unknown {
                reason: "original response lost".into(),
            })
        }
        OPERATION_REQUEST_OUTCOME => {
            let probe: WireRequestOutcomeRequest =
                serde_json::from_value(request.arguments.clone()).unwrap();
            let mut calls = log.lock().unwrap();
            assert_eq!(request.id.backend, "backend-a");
            assert_eq!(request.id.epoch.0, 7);
            assert_eq!(probe.sequence, calls[0].id.sequence);
            calls.push(request.clone());
            Some(completed(WireRetainedOutcome::Command {
                result: WireCommandOutcome::Completed {
                    body: Box::new(result_a.clone()),
                },
            }))
        }
        _ => None,
    });
    let log = calls_b.clone();
    let result_b = WireCommandResult::try_from(&receipt(&capture_b)).unwrap();
    let peer_b = peer_at(&capture_b, move |request| {
        assert_ne!(
            request.name.as_str(),
            OPERATION_REQUEST_OUTCOME,
            "A must not be inspected through B"
        );
        if request.name.as_str() != OPERATION_REGISTRY_COMMAND {
            return None;
        }
        log.lock().unwrap().push(request.clone());
        Some(completed(&result_b))
    });
    let mut h = Harness::new(peer_a.control.clone());
    h.worker.model = model_a;
    let ticket_a = begin_workspace_rename(&mut h.worker, capture_a.clone(), "New name".into());
    until(|| matches!(ticket_a.phase(), Phase::Unknown(_)));
    poll_workspace_rename(&mut h.worker);
    assert_eq!(
        h.worker
            .workspace_runtime
            .as_ref()
            .unwrap()
            .unresolved()
            .count(),
        1
    );

    h.worker.backend.disconnect();
    h.worker.model = model_b;
    install_registry_control(&mut h.worker, peer_b.control.clone());
    let ticket_b = begin_workspace_rename(&mut h.worker, capture_b.clone(), "New name".into());
    until(|| ticket_b.phase() == Phase::Completed);
    poll_workspace_rename(&mut h.worker);
    assert_eq!(h.worker.model.workspaces[0].title, "New name");
    assert_eq!(
        h.worker
            .workspace_runtime
            .as_ref()
            .unwrap()
            .unresolved()
            .count(),
        1,
        "A's unknown outcome remains owned"
    );
    let mut next_epoch = capture_a.clone();
    next_epoch.service.epoch += 1;
    let replacement_attempt =
        begin_workspace_rename(&mut h.worker, next_epoch, "Replacement name".into());
    assert!(matches!(replacement_attempt.phase(), Phase::Failed(_)));

    h.worker.model.workspaces[0].title = "B stays current".into();
    ticket_a.check().unwrap();
    until(|| ticket_a.phase() == Phase::Completed);
    poll_workspace_rename(&mut h.worker);
    assert_eq!(h.worker.model.workspaces[0].title, "B stays current");
    assert!(
        h.worker
            .workspace_runtime
            .as_ref()
            .unwrap()
            .unresolved()
            .next()
            .is_none()
    );
    let calls_a = calls_a.lock().unwrap();
    let calls_b = calls_b.lock().unwrap();
    assert_eq!(
        calls_a.len(),
        2,
        "one original mutation and one original receipt probe"
    );
    assert_eq!(calls_b.len(), 1);
    assert_eq!(calls_a[0].id.backend, "backend-a");
    assert_eq!(calls_b[0].id.backend, "backend-b");
}

#[test]
fn original_ticket_completes_or_can_be_inspected_after_its_worker_is_gone() {
    for unknown in [false, true] {
        let (_, capture) = at("settings-import", 7);
        let result = WireCommandResult::try_from(&receipt(&capture)).unwrap();
        let (entered, arrived) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let released = Mutex::new(released);
        let calls = Arc::new(Mutex::new(Vec::new()));
        let log = calls.clone();
        let peer = peer(move |request| match request.name.as_str() {
            OPERATION_REGISTRY_COMMAND => {
                log.lock().unwrap().push(request.clone());
                entered.send(()).unwrap();
                released.lock().unwrap().recv().unwrap();
                Some(if unknown {
                    Outcome::Unknown {
                        reason: "lost direct response".into(),
                    }
                } else {
                    completed(&result)
                })
            }
            OPERATION_REQUEST_OUTCOME => {
                log.lock().unwrap().push(request.clone());
                Some(completed(WireRetainedOutcome::Command {
                    result: WireCommandOutcome::Completed {
                        body: Box::new(result.clone()),
                    },
                }))
            }
            _ => None,
        });
        let mut h = Harness::new(peer.control.clone());
        let ticket = begin_workspace_rename(&mut h.worker, capture, "New name".into());
        arrived.recv_timeout(Duration::from_secs(3)).unwrap();
        drop(h);
        release.send(()).unwrap();
        if unknown {
            until(|| matches!(ticket.phase(), Phase::Unknown(_)));
            ticket.check().unwrap();
        }
        until(|| ticket.phase() == Phase::Completed);
        assert_eq!(calls.lock().unwrap().len(), if unknown { 2 } else { 1 });
    }
}

#[test]
fn queued_rename_is_refused_without_sending_when_stopping_or_losing_its_worker() {
    for mode in ["stopping-dispatch", "shutdown-drain", "receiver-drop"] {
        let calls = Arc::new(Mutex::new(0));
        let log = calls.clone();
        let peer = peer(move |request| {
            if request.name.as_str() == OPERATION_REGISTRY_COMMAND {
                *log.lock().unwrap() += 1;
            }
            None
        });
        let mut h = Harness::new(peer.control.clone());
        let connection = h.detach();
        let ticket = Ticket(
            connection
                .feature::<WorkspaceHandle>()
                .unwrap()
                .rename_workspace(model().1, "New name".into())
                .unwrap(),
        );
        assert_eq!(ticket.phase(), Phase::Pending);
        match mode {
            "receiver-drop" => {
                // Keep both the original observer and mailbox sender alive while
                // the receiver goes away before dispatch.
                drop(h);
            }
            "shutdown-drain" => {
                connection.stop();
                h.worker.refuse_queued_panes();
            }
            _ => {
                connection.stop();
                h.pump();
            }
        }
        assert!(
            matches!(ticket.phase(), Phase::Failed(_)),
            "an unsent rename must not remain pending"
        );
        assert!(ticket.check().is_err(), "nothing was sent to inspect");
        assert_eq!(
            *calls.lock().unwrap(),
            0,
            "shutdown cannot execute the queued mutation"
        );
    }
}

#[test]
fn unresolved_backend_capacity_refuses_without_evicting_any_original() {
    let mut worker = crate::runtime::tests::session_closing::worker();
    let mut retained = Vec::new();
    const MAX_UNRESOLVED_RENAMES: usize = 8;
    for index in 0..MAX_UNRESOLVED_RENAMES {
        let (_, capture) = at(&format!("pending-{index}"), 7);
        let (ticket, delivery) = scripted_rename(
            &mut worker,
            RegistryCapture::Workspace(capture.clone()),
            "New name",
        );
        complete(
            delivery,
            RegistryCommandOutcome::Unknown("original receipt unavailable".into()),
        );
        retained.push((capture, ticket));
    }
    let calls = Arc::new(Mutex::new(0));
    let log = calls.clone();
    let peer = peer(move |request| {
        if request.name.as_str() == OPERATION_REGISTRY_COMMAND {
            *log.lock().unwrap() += 1;
        }
        None
    });
    worker.model = model().0;
    install_registry_control(&mut worker, peer.control.clone());
    let refused = begin_workspace_rename(&mut worker, model().1, "New name".into());
    assert!(matches!(refused.phase(), Phase::Failed(detail) if detail.contains("capacity")));
    assert_eq!(*calls.lock().unwrap(), 0);
    assert_eq!(
        worker
            .workspace_runtime
            .as_ref()
            .unwrap()
            .unresolved()
            .count(),
        MAX_UNRESOLVED_RENAMES
    );
    for (capture, ticket) in retained {
        assert!(
            worker
                .workspace_runtime
                .as_ref()
                .unwrap()
                .unresolved()
                .any(|backend| backend == &capture.workspace.backend)
        );
        assert!(matches!(ticket.phase(), Phase::Unknown(_)));
    }
}
