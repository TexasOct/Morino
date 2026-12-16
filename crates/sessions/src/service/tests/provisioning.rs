//! Consuming reserved dispatch through actual registry custody and queued workers.
use octarium_agent_protocol::{AvailableModel, SessionSelection, ThinkingLevel};
use octarium_api::{
    BackendError, ErrorCode,
    commands::CommandResult,
    workspace::{drafts::*, provisioning::*},
};
use octarium_store::{
    persistence::{DraftStore, UiMetadataStore},
    workspaces::{WorkspaceDispatchAdmission, WorkspaceDispatchWinner, WorkspaceRegistryAdapter},
};

use super::*;

struct Policy;
impl WorkspaceReservationPreflight for Policy {
    fn validate_session(
        &self,
        _: &str,
        _: &WorkspaceDraftSettings,
        _: &WorkspaceDraftPayload,
    ) -> Result<(), BackendError> {
        Ok(())
    }
}

fn reserved() -> (
    Harness,
    WorkspaceRegistryAdapter,
    WorkspaceReservationRecord,
    RuntimeLease,
) {
    reserved_with_bounded_poll(false)
}

fn reserved_with_bounded_poll(
    bounded: bool,
) -> (
    Harness,
    WorkspaceRegistryAdapter,
    WorkspaceReservationRecord,
    RuntimeLease,
) {
    let mut h = Harness::new();
    if bounded {
        h.service
            .test_runtime()
            .lock()
            .unwrap()
            .bounded_reserved_poll = true;
        h.service
            .enable_bounded_poll(std::num::NonZeroUsize::new(4).unwrap())
            .unwrap();
    }
    let metadata = h._root.path().join("ui-metadata.json");
    let registry = WorkspaceRegistryAdapter::migrate_and_open(
        &UiMetadataStore::new(&metadata),
        &DraftStore::for_metadata_path(&metadata),
        "reserved-dispatch",
        service_id().backend,
    )
    .unwrap();
    let root = h._root.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let CommandResult::ProjectRegistered(project) = registry
        .register_project(root.clone(), "Project".into(), None)
        .unwrap()
    else {
        panic!("registered project");
    };
    let record = registry
        .reserve_workspace_original(
            WorkspaceReservationRequest {
                client: WorkspaceProvisioningClient::parse("service-test").unwrap(),
                workspace: WorkspaceId::new(),
                session: SessionId::new("reserved-session"),
                intent: WorkspaceDraftIntent {
                    operation: WorkspaceProvisioningId::parse("a".repeat(48)).unwrap(),
                    draft: WorkspaceDraftId::generate().unwrap(),
                    source_revision: 1,
                    target: WorkspaceDraftTarget {
                        worktree_base: None,
                        backend: service_id().backend,
                        project: project.id,
                        agent: WorkspaceDraftAgent::Session { agent: "pi".into() },
                        settings: WorkspaceDraftSettings {
                            model: Some(WorkspaceDraftModel {
                                provider: "fixture".into(),
                                id: "model".into(),
                            }),
                            thinking: Some("low".into()),
                            options: Vec::new(),
                        },
                    },
                    payload: WorkspaceDraftPayload {
                        text: "  original reserved text  ".into(),
                        attachments: Vec::new(),
                    },
                },
            },
            &Policy,
        )
        .unwrap();
    let id = record.destination.session.clone();
    let mut opened = summary(&id.0);
    opened.workspace_root = root;
    h.service
        .open(record.destination.workspace.clone(), opened)
        .unwrap();
    let generation = h.run_start(&id);
    let settings = confirmed_settings();
    h.service
        .sync_reserved_prompt_settings(&id, Some(generation), &settings, true);
    let lease = h.service.lease(&id).unwrap();
    (h, registry, record, lease)
}

fn confirmed_settings() -> crate::resource::settings::SessionSettings {
    crate::resource::settings::SessionSettings {
        runtime_confirmed: true,
        synchronized: true,
        confirmed: Some(SessionSelection {
            model: Some(AvailableModel {
                provider: "fixture".into(),
                id: "model".into(),
                name: "Fixture model".into(),
                reasoning: true,
                metadata: Default::default(),
            }),
            thinking_level: Some(ThinkingLevel::Low),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn winner(
    registry: &WorkspaceRegistryAdapter,
    record: &WorkspaceReservationRecord,
) -> WorkspaceDispatchWinner {
    let WorkspaceDispatchAdmission::Won(winner) = registry.arm_workspace_dispatch(record).unwrap()
    else {
        panic!("new durable slot");
    };
    winner
}

fn result(
    h: &mut Harness,
    observer: &super::super::ReservedPromptDispatch,
) -> Result<super::super::ReservedPromptReceipt, BackendError> {
    h.run_jobs();
    h.service.receive_lifecycle(Duration::from_millis(20));
    observer
        .try_poll()
        .unwrap()
        .expect("original worker completed")
}

#[test]
fn bounded_maintenance_settles_reserved_dispatch_without_skipping_its_turn() {
    let (mut h, registry, record, lease) = reserved_with_bounded_poll(true);
    // Claim startup polling before observing its required maintenance turn.
    h.run_jobs();
    h.service.receive_lifecycle(Duration::from_millis(20));
    h.service.receive_poll_batch();
    if h.service.poll_maintenance.is_none() {
        assert!(h.service.request_poll());
        h.run_jobs();
        h.service.receive_poll_batch();
    }
    assert!(h.service.poll_maintenance.is_some());
    let observer = h
        .service
        .dispatch_reserved_prompt(&lease, winner(&registry, &record))
        .unwrap();
    let jobs = h.jobs.lock().unwrap().len();
    assert!(
        !h.service.request_poll(),
        "direct request must not skip maintenance"
    );
    assert_eq!(h.jobs.lock().unwrap().len(), jobs);
    h.run_jobs();
    let maintenance = h.service.drain(Duration::from_millis(20));
    assert!(!maintenance.poll_scheduled);
    assert!(h.service.poll_maintenance.is_none());
    let receipt = observer.try_poll().unwrap().unwrap().unwrap();
    assert_eq!(receipt.lease, lease);
    assert!(
        h.service.sessions[&lease.session.session]
            .host
            .pending
            .contains_key(&receipt.request_id)
    );
    assert_eq!(
        h.service
            .test_runtime()
            .lock()
            .unwrap()
            .semantic_prompt_texts,
        ["original reserved text"]
    );
    assert!(
        h.service.request_poll(),
        "maintenance must release the next poll turn"
    );
}

#[test]
fn reserved_dispatch_registers_one_transport_receipt_before_releasing_events() {
    let (mut h, registry, record, lease) = reserved();
    let observer = h
        .service
        .dispatch_reserved_prompt(&lease, winner(&registry, &record))
        .unwrap();
    h.service
        .events
        .push_back(response(&lease.session.session, lease.generation, "fake-request").into());
    h.service
        .events
        .push_back(response(&lease.session.session, lease.generation, "queued-suffix").into());
    assert!(
        h.service.take_events().is_empty(),
        "do not release an early ACK before receipt registration"
    );
    assert!(
        h.service
            .try_take_event::<()>(|_| panic!("dispatch still queued"))
            .unwrap()
            .is_none()
    );
    h.run_jobs();
    assert!(
        h.service.take_events().is_empty(),
        "worker completion alone is not registration"
    );
    assert!(
        h.service
            .try_take_event::<()>(|_| panic!("receipt still unregistered"))
            .unwrap()
            .is_none()
    );
    h.service.receive_lifecycle(Duration::from_millis(20));
    let receipt = observer.try_poll().unwrap().unwrap().unwrap();
    assert_eq!(receipt.lease, lease);
    assert_eq!(receipt.request_id, "fake-request");
    assert!(
        h.service.sessions[&lease.session.session]
            .host
            .pending
            .contains_key(&receipt.request_id)
    );
    for request in ["fake-request", "queued-suffix"] {
        let event = h
            .service
            .try_take_event(|_| Ok::<_, ()>(()))
            .unwrap()
            .unwrap();
        let crate::runtime::RuntimeEventKind::Response(response) = event.kind else {
            panic!("expected queued response");
        };
        assert_eq!(response.id.as_deref(), Some(request));
    }
    assert!(h.service.take_events().is_empty());
    assert_eq!(
        h.service
            .test_runtime()
            .lock()
            .unwrap()
            .semantic_prompt_texts,
        ["original reserved text"]
    );
    assert!(matches!(
        registry.arm_workspace_dispatch(&record).unwrap(),
        WorkspaceDispatchAdmission::AlreadyArmed(_)
    ));
}

#[test]
fn reserved_dispatch_withdraws_before_competing_queue_transport() {
    let (mut h, registry, record, lease) = reserved();
    let observer = h
        .service
        .dispatch_reserved_prompt(&lease, winner(&registry, &record))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    let _queue_owner = admitted_queue_owner(&mut h, &lease, deadline);
    h.service.send_queue_phase(&lease, false, deadline).unwrap();
    let outcome = result(&mut h, &observer);
    assert_eq!(outcome.unwrap_err().code, ErrorCode::Cancelled);
    assert!(
        h.service
            .test_runtime()
            .lock()
            .unwrap()
            .semantic_prompt_texts
            .is_empty()
    );
}

#[test]
fn reserved_dispatch_rechecks_durable_membership_at_the_actual_send() {
    let (mut h, registry, record, lease) = reserved();
    let observer = h
        .service
        .dispatch_reserved_prompt(&lease, winner(&registry, &record))
        .unwrap();
    registry
        .remove_workspace(&record.original.workspace)
        .unwrap();
    assert!(result(&mut h, &observer).is_err());
    assert!(
        h.service
            .test_runtime()
            .lock()
            .unwrap()
            .semantic_prompt_texts
            .is_empty()
    );
    assert!(matches!(
        registry.arm_workspace_dispatch(&record).unwrap(),
        WorkspaceDispatchAdmission::AlreadyArmed(_)
    ));
}

#[test]
fn reserved_dispatch_owner_barriers_do_not_need_the_runtime_mutex() {
    for barrier in [
        "close",
        "quarantine",
        "retire",
        "settings",
        "ordinary",
        "prepare",
    ] {
        let (mut h, registry, record, lease) = reserved();
        let observer = h
            .service
            .dispatch_reserved_prompt(&lease, winner(&registry, &record))
            .unwrap();
        let runtime = h.service.test_runtime();
        let locked = runtime.lock().unwrap();
        match barrier {
            "close" => h
                .service
                .close_session(&lease.session.session, Some(lease.generation)),
            "quarantine" => h
                .service
                .quarantine(&lease.session.session, lease.generation),
            "retire" => h.service.begin_retirement(),
            "settings" => h.service.set_settings_context(&lease.session.session, 1),
            "prepare" => h.service.withdraw_reserved_prompt(&lease.session.session),
            "ordinary" => h.service.hold_prompt(
                &lease.session.session,
                "other".into(),
                false,
                ComposerMode::FollowUp,
            ),
            _ => unreachable!(),
        }
        drop(locked);
        assert!(result(&mut h, &observer).is_err(), "{barrier}");
        assert!(
            runtime.lock().unwrap().semantic_prompt_texts.is_empty(),
            "{barrier}"
        );
    }
}

#[test]
fn reserved_dispatch_settings_mirror_changes_refuse_admission_and_withdraw_queued_originals() {
    for queued in [false, true] {
        for change in [
            "model",
            "thinking",
            "confirmation",
            "synchronization",
            "lifecycle",
            "generation",
        ] {
            let (mut h, registry, record, lease) = reserved();
            let slot = winner(&registry, &record);
            let (observer, slot) = if queued {
                (
                    Some(h.service.dispatch_reserved_prompt(&lease, slot).unwrap()),
                    None,
                )
            } else {
                (None, Some(slot))
            };
            let mut settings = confirmed_settings();
            match change {
                "model" => {
                    settings
                        .confirmed
                        .as_mut()
                        .unwrap()
                        .model
                        .as_mut()
                        .unwrap()
                        .id = "changed-model".into()
                }
                "thinking" => {
                    settings.confirmed.as_mut().unwrap().thinking_level =
                        Some(ThinkingLevel::Unknown("future".into()))
                }
                "confirmation" => settings.runtime_confirmed = false,
                "synchronization" => settings.synchronized = false,
                "lifecycle" | "generation" => {}
                _ => unreachable!(),
            }
            let generation = lease.generation + u64::from(change == "generation");
            h.service.sync_reserved_prompt_settings(
                &lease.session.session,
                Some(generation),
                &settings,
                change != "lifecycle",
            );
            if let Some(observer) = observer {
                assert_eq!(
                    result(&mut h, &observer).unwrap_err().code,
                    ErrorCode::Cancelled,
                    "queued {change}"
                );
            } else {
                let Err(error) = h.service.dispatch_reserved_prompt(&lease, slot.unwrap()) else {
                    panic!("unsettled settings admitted: {change}");
                };
                assert_eq!(error.code, ErrorCode::Busy, "{change}");
            }
            assert!(
                h.service
                    .test_runtime()
                    .lock()
                    .unwrap()
                    .semantic_prompt_texts
                    .is_empty(),
                "{change}"
            );
            assert!(matches!(
                registry.arm_workspace_dispatch(&record).unwrap(),
                WorkspaceDispatchAdmission::AlreadyArmed(_)
            ));
        }
    }
}

#[test]
fn reserved_dispatch_retains_inflight_producer_across_close_without_faking_cancellation() {
    let (mut h, registry, record, lease) = reserved();
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let release_rx = Mutex::new(release_rx);
    let runtime = h.service.test_runtime();
    // Deliberately block only this test adapter's send, never a production callback.
    runtime.lock().unwrap().send_hook = Some(Arc::new(move || {
        entered_tx.send(()).unwrap();
        release_rx.lock().unwrap().recv().unwrap();
    }));
    let observer = h
        .service
        .dispatch_reserved_prompt(&lease, winner(&registry, &record))
        .unwrap();
    // Start the newest dispatch job, not an older queued poll from attachment.
    let job = h.jobs.lock().unwrap().pop_back().unwrap();
    let worker = std::thread::spawn(job);
    entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    h.service
        .close_session(&lease.session.session, Some(lease.generation));
    assert!(!h.service.retirement_ready().unwrap());
    assert!(observer.try_poll().unwrap().is_none());
    release_tx.send(()).unwrap();
    worker.join().unwrap();
    h.service.receive_lifecycle(Duration::from_millis(20));
    let receipt = observer.try_poll().unwrap().unwrap().unwrap();
    assert_eq!(receipt.lease, lease);
    assert_eq!(
        runtime.lock().unwrap().semantic_prompt_texts,
        ["original reserved text"]
    );
    assert!(
        h.service
            .sessions
            .get(&lease.session.session)
            .is_none_or(|owned| !owned.host.pending.contains_key(&receipt.request_id))
    );
    assert!(matches!(
        registry.arm_workspace_dispatch(&record).unwrap(),
        WorkspaceDispatchAdmission::AlreadyArmed(_)
    ));
}

#[test]
fn reserved_dispatch_panicking_worker_settles_unknown_and_keeps_retirement_broken() {
    let (mut h, registry, record, lease) = reserved();
    let observer = h
        .service
        .dispatch_reserved_prompt(&lease, winner(&registry, &record))
        .unwrap();
    let job = h.jobs.lock().unwrap().pop_back().unwrap();
    // An executor panic drops the owned job before entry. Exercise unwind
    // cleanup without poisoning process-global registry locks for other tests.
    assert!(
        std::thread::spawn(move || {
            let _owned_job = job;
            panic!("fixture executor panic");
        })
        .join()
        .is_err()
    );
    h.service.receive_lifecycle(Duration::from_millis(20));
    assert_eq!(
        observer.try_poll().unwrap().unwrap().unwrap_err().code,
        ErrorCode::UnknownOutcome
    );
    assert!(h.service.dispatch_jobs.is_empty());
    h.run_jobs();
    h.service.receive_lifecycle(Duration::from_millis(20));
    assert!(
        h.service.retirement_ready().is_err(),
        "a panicking producer is not physical retirement proof"
    );
    assert!(matches!(
        registry.arm_workspace_dispatch(&record).unwrap(),
        WorkspaceDispatchAdmission::AlreadyArmed(_)
    ));
}

#[test]
fn reserved_dispatch_closed_owner_never_turns_an_empty_native_receipt_into_success() {
    let (mut h, registry, record, lease) = reserved();
    let observer = h
        .service
        .dispatch_reserved_prompt(&lease, winner(&registry, &record))
        .unwrap();
    let id = *h.service.dispatch_jobs.keys().next().unwrap();
    h.service
        .dispatch_tx
        .send(super::super::ProducerResult {
            id,
            value: super::super::provisioning::DispatchDelivery {
                result: Ok(String::new()),
                recording: None,
            },
        })
        .unwrap();
    h.service
        .sessions
        .get_mut(&lease.session.session)
        .unwrap()
        .close_open = false;
    h.service.receive_lifecycle(Duration::from_millis(20));
    assert_eq!(
        observer.try_poll().unwrap().unwrap().unwrap_err().code,
        ErrorCode::UnknownOutcome
    );
    // The still-owned original worker must also lose commitment, not be replayed.
    h.jobs.lock().unwrap().clear();
}

#[test]
fn reserved_dispatch_lost_worker_finishes_unknown_without_blocking_every_event() {
    let (mut h, registry, record, lease) = reserved();
    let observer = h
        .service
        .dispatch_reserved_prompt(&lease, winner(&registry, &record))
        .unwrap();
    // Dropped executor job models a failed worker before result publication.
    // Its producer guard terminates, but no runtime send or receipt exists.
    h.jobs.lock().unwrap().clear();
    h.service
        .events
        .push_back(response(&lease.session.session, lease.generation, "unrelated").into());
    h.service.receive_lifecycle(Duration::from_millis(20));
    let outcome = observer
        .try_poll()
        .unwrap()
        .expect("lost worker must settle the original observer");
    assert_eq!(outcome.unwrap_err().code, ErrorCode::UnknownOutcome);
    assert_eq!(
        h.service.take_events().len(),
        1,
        "original failed custody cannot stall unrelated intake forever"
    );
    assert!(matches!(
        registry.arm_workspace_dispatch(&record).unwrap(),
        WorkspaceDispatchAdmission::AlreadyArmed(_)
    ));
}
