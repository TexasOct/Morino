use std::{sync::atomic::Ordering, time::Instant};

use morino_agent_protocol::AgentObservation;
use morino_api::{
    CommandResult, RequestHandle, RequestId, SubscriptionPoll,
    commands::{PromptMode, QueueItemAction, QueueItemDisposition, QueueItemReceipt},
    events::BackendEvent,
    identity::{QueueItemId, RuntimeLease, SessionKey},
    snapshots::SessionSnapshot,
};
use morino_domain::session::PromptImage;
use morino_pi::{process::RuntimeEventKind, protocol::PiEvent};
use serde_json::Value;

use super::*;
use crate::{OUTCOME_CAPACITY, backend::queue::RecoveryOwner};

mod resume;

#[test]
fn typed_queue_controls_wait_for_poll_contention_before_admission() {
    for delete in [true, false] {
        queue_control_waits_for_poll_contention(delete);
    }
}

fn queue_control_waits_for_poll_contention(delete: bool) {
    let operation = if delete { "delete" } else { "stop" };
    {
        let mut h = harness();
        let (key, lease, ids) = queued(&mut h);
        let runtime = h.worker.state.services.runtime.test_runtime();
        let held = runtime.lock().unwrap();
        let command = h
            .backend
            .command(if delete {
                Command::ChangeQueueItem {
                    lease: lease.clone(),
                    item: ids[2].clone(),
                    action: QueueItemAction::Delete,
                }
            } else {
                Command::StopWork {
                    lease: lease.clone(),
                }
            })
            .unwrap();
        h.worker.inner.run_once();
        assert!(
            matches!(command.try_poll().unwrap(), RequestPoll::Pending),
            "poll contention must wait for {operation}: {:?}",
            command.try_poll().unwrap()
        );
        assert_eq!(h.command_count("clear_queue"), 0);
        assert!(matches!(
            h.worker.inner.pending_queue_outcome(command.id()),
            Some(morino_api::requests::RetainedOutcome::Pending(
                morino_api::requests::RequestPhase::Executing
            ))
        ));
        drop(held);
        h.worker.inner.advance_queue_controls(Instant::now());
        assert_eq!(h.command_count("clear_queue"), 1);
        clear(&mut h, &key, &lease);
        if delete {
            for _ in 0..2 {
                let replay = h.issued("prompt");
                h.reply(
                    &key,
                    lease.generation,
                    &replay,
                    true,
                    Some(serde_json::json!({"disposition":"queued"})),
                );
            }
            assert_eq!(receipt(&command).disposition, QueueItemDisposition::Applied);
        } else {
            let abort = h.issued("abort");
            h.reply(&key, lease.generation, &abort, true, None);
            assert!(queue_receipt(&command).abort.unwrap().is_ok());
        }
    }
}

#[test]
fn typed_queue_waiting_admission_expires_without_transport() {
    let mut h = harness();
    let (_, lease, ids) = queued(&mut h);
    let runtime = h.worker.state.services.runtime.test_runtime();
    let held = runtime.lock().unwrap();
    let command = h
        .backend
        .command(Command::ChangeQueueItem {
            lease,
            item: ids[0].clone(),
            action: QueueItemAction::Delete,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(command.try_poll().unwrap(), RequestPoll::Pending));
    h.worker
        .inner
        .advance_queue_controls(Instant::now() + Duration::from_secs(31));
    assert!(
        matches!(command.try_poll().unwrap(), RequestPoll::Ready(Err(e)) if e.code == ErrorCode::DeadlineExceeded)
    );
    drop(held);
    h.worker.inner.advance_queue_controls(Instant::now());
    assert_eq!(h.command_count("clear_queue"), 0);
}

#[test]
fn typed_queue_waiting_admission_rechecks_inventory_after_poll() {
    let mut h = harness();
    let (key, lease, ids) = queued(&mut h);
    let runtime = h.worker.state.services.runtime.test_runtime();
    let held = runtime.lock().unwrap();
    let command = h
        .backend
        .command(Command::ChangeQueueItem {
            lease: lease.clone(),
            item: ids[0].clone(),
            action: QueueItemAction::Delete,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(command.try_poll().unwrap(), RequestPoll::Pending));
    drop(held);
    // Apply a concurrent inventory change before the next admission attempt.
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .apply_session_event(
            (PiEvent::QueueUpdate {
                steering: vec!["foreign".into()],
                follow_up: vec!["same".into(), "same".into()],
            })
            .into(),
        );
    h.worker.inner.advance_queue_controls(Instant::now());
    assert!(
        matches!(command.try_poll().unwrap(), RequestPoll::Ready(Err(e)) if e.code == ErrorCode::StaleRevision)
    );
    assert_eq!(h.command_count("clear_queue"), 0);
}

fn d_queue(h: &mut Harness) -> (SessionKey, RuntimeLease, Vec<QueueItemId>) {
    let key = open_and_attach(h, "d-owned-queue");
    h.settle_attached_settings(&key);
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let first = h.issued("prompt");
    h.reply(&key, lease.generation, &first, true, None);
    for (text, image, mode) in [
        ("delete", "", PromptMode::Steer),
        (" accepted prefix \n", "YWJj", PromptMode::FollowUp),
        (" unsent tail \n", "ZGVm", PromptMode::FollowUp),
    ] {
        let command = h
            .backend
            .command(Command::PromptWithImages {
                session: key.clone(),
                text: text.into(),
                images: if image.is_empty() {
                    vec![]
                } else {
                    vec![image_a_payload(image)]
                },
                mode,
                client_message_id: None,
            })
            .unwrap();
        h.worker.inner.run_once();
        h.drain_runtime();
        assert!(matches!(
            command.try_poll().unwrap(),
            RequestPoll::Ready(Ok(CommandResult::Delivered(_)))
        ));
        let request = h.issued("prompt");
        h.reply(
            &key,
            lease.generation,
            &request,
            true,
            Some(serde_json::json!({"disposition":"queued"})),
        );
    }
    update(
        h,
        &key,
        lease.generation,
        serde_json::json!({"type":"queue_update","steering":["delete"],"followUp":["accepted prefix","unsent tail"]}),
    );
    let ids = snapshot(h, &key)
        .queue
        .into_iter()
        .map(|p| p.item)
        .collect();
    (key, lease, ids)
}

fn d_clear(h: &mut Harness, key: &SessionKey, lease: &RuntimeLease) {
    let clear = h.issued("clear_queue");
    h.reply(
        key,
        lease.generation,
        &clear,
        true,
        Some(
            serde_json::json!({"steering":["delete"],"followUp":["accepted prefix","unsent tail"]}),
        ),
    );
}

#[test]
fn d_unknown_rebuild_expiry_preserves_exact_tail_and_never_replays_flight_for_both_deadlines() {
    for real_deadline in [false, true] {
        unknown_rebuild_expiry(real_deadline);
    }
}

fn unknown_rebuild_expiry(real_deadline: bool) {
    let mut h = harness();
    let (key, lease, ids) = d_queue(&mut h);
    let original = h.worker.state.services.runtime.queue_inventory(&lease);
    assert_eq!(original.len(), 3);
    let retained = original
        .iter()
        .find(|(id, _)| id == &ids[1])
        .unwrap()
        .1
        .clone();
    assert_eq!(retained.text, " accepted prefix \n");
    assert_eq!(retained.slot, morino_domain::session::DraftMode::FollowUp);
    assert_eq!(retained.images, vec![image_a_payload("YWJj")]);
    let prompt_count = h.command_count("prompt");
    let trace_before = h.trace.lock().unwrap().commands.len();
    let command = begin(&mut h, &lease, &ids[0], QueueItemAction::Delete);
    let deadline = h.worker.state.queue.queue_controls[&key.session].deadline;
    d_clear(&mut h, &key, &lease);
    let flight = h.issued("prompt");
    // Pending flight/waiting projections retain original logical identities;
    // accepted replay transport has its own newly issued host receipt.
    let pending = snapshot(&mut h, &key).queue;
    assert_eq!(pending.len(), 2);
    let flying = pending[0].clone();
    assert_eq!(flying.item, ids[1]);
    assert_eq!(flying.item.lease(), &lease);
    assert_eq!(pending[1].item, ids[2]);
    assert_eq!(pending[1].text, " unsent tail \n");
    assert!(!pending[1].mutable);
    assert_ne!(retained.request_id, flight);
    assert_eq!(h.command_count("prompt"), prompt_count + 1);
    let issued: Vec<_> = h.trace.lock().unwrap().commands[trace_before..]
        .iter()
        .filter(|(_, _, wire)| wire["type"] == "prompt")
        .cloned()
        .collect();
    assert_eq!(issued.len(), 1);
    assert_eq!(issued[0].0, key.session);
    assert_eq!(issued[0].1, flight);
    assert_eq!(issued[0].2["message"], "accepted prefix");
    assert_eq!(issued[0].2["streamingBehavior"], "followUp");
    assert_eq!(
        issued[0].2["images"],
        serde_json::json!([{"type":"image","data":"YWJj","mimeType":"image/png"}])
    );
    let physical = h
        .worker
        .state
        .services
        .runtime
        .test_pending_command(&key.session, &flight)
        .unwrap();
    assert_eq!(physical.kind, "prompt");
    assert_eq!(physical.deadline, deadline);
    assert_eq!(
        h.worker.state.services.runtime.lease(&key.session),
        Some(lease.clone())
    );
    let oracle: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../test-support/src/fixtures/d-unknown-replay-recovery.json"
    )))
    .unwrap();
    let images = |images: &[PromptImage]| {
        images.iter().map(|i| serde_json::json!({"mime_type":i.mime_type,"data":&*i.data,"display_name":i.display_name})).collect::<Vec<_>>()
    };
    let flight_oracle = serde_json::json!({"text":flying.text,"mode":format!("{:?}",flying.mode),"image_count":flying.image_count,"mutable":flying.mutable,"images":images(&retained.images)});
    assert_eq!(flight_oracle, oracle["flight"]);
    let count = h.command_count("prompt");
    assert!(matches!(command.try_poll().unwrap(), RequestPoll::Pending));
    assert_eq!(
        h.worker.state.queue.queue_controls[&key.session].deadline,
        deadline
    );
    if real_deadline {
        std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        assert!(Instant::now() >= deadline);
        h.worker.inner.advance_queue_controls(Instant::now());
    } else {
        h.worker.inner.advance_queue_controls(deadline);
    }
    let result = receipt(&command);
    assert_eq!(result.request, *command.id());
    assert_eq!(result.operation, *command.id());
    assert_eq!(result.lease, lease);
    assert_eq!(result.item, ids[0]);
    assert_eq!(result.action, QueueItemAction::Delete);
    assert_eq!(result.disposition, QueueItemDisposition::Recovered);
    let error = result.error.as_ref().unwrap();
    assert_eq!(
        error.resource.as_deref(),
        Some(&morino_api::identity::ResourceKey::Session(key.clone()))
    );
    let actual = serde_json::json!({"action":format!("{:?}",result.action),"disposition":format!("{:?}",result.disposition),"error":{"code":format!("{:?}",error.code),"detail":error.detail,"conflict":error.conflict,"limit":error.limit},"recovery":result.recovery.iter().map(|p| serde_json::json!({"text":p.text,"mode":format!("{:?}",p.mode),"images":images(&p.images)})).collect::<Vec<_>>(),"flight":flight_oracle});
    assert_eq!(actual, oracle);
    assert_eq!(
        result.error.as_ref().unwrap().code,
        ErrorCode::DeadlineExceeded
    );
    assert_eq!(result.recovery.len(), 1);
    assert_eq!(result.recovery[0].text, " unsent tail \n");
    assert_eq!(result.recovery[0].images, vec![image_a_payload("ZGVm")]);
    assert_eq!(result.recovery[0].mode, PromptMode::FollowUp);
    let expired = snapshot(&mut h, &key).queue;
    assert_eq!(expired.len(), 1);
    assert_eq!(expired[0].item, flying.item);
    assert_eq!(expired[0].text, flying.text);
    assert_eq!(expired[0].mode, flying.mode);
    assert_eq!(expired[0].image_count, flying.image_count);
    h.reply(
        &key,
        lease.generation,
        &flight,
        true,
        Some(serde_json::json!({"disposition":"queued"})),
    );
    assert_eq!(h.command_count("prompt"), count);
    assert_eq!(receipt(&command).recovery, result.recovery);
    assert_eq!(format!("{:?}", receipt(&command)), format!("{result:?}"));
    let late = snapshot(&mut h, &key).queue;
    assert_eq!(late.len(), 1);
    // The transport receipt changes, never the canonical queued occurrence.
    assert_eq!(late[0].item, flying.item);
    assert_eq!(late[0].item.lease(), flying.item.lease());
    assert_eq!(late[0].text, flying.text);
    assert_eq!(late[0].mode, flying.mode);
    assert_eq!(late[0].image_count, flying.image_count);
    assert_eq!(h.command_count("clear_queue"), 1);
    assert_eq!(h.command_count("abort"), 0);
}

#[test]
fn d_stop_unknown_replay_keeps_original_deadline_through_ack_clear_abort() {
    let mut h = harness();
    let (key, lease, ids) = d_queue(&mut h);
    let command = begin(&mut h, &lease, &ids[0], QueueItemAction::Delete);
    let deadline = h.worker.state.queue.queue_controls[&key.session].deadline;
    d_clear(&mut h, &key, &lease);
    let flight = h.issued("prompt");
    let before = h.command_count("prompt");
    let stop = h
        .backend
        .command(Command::StopWork {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(stop.try_poll().unwrap(), RequestPoll::Pending));
    assert!(matches!(command.try_poll().unwrap(), RequestPoll::Pending));
    assert_eq!(
        h.worker.state.queue.queue_controls[&key.session].deadline,
        deadline
    );
    assert_eq!(h.command_count("clear_queue"), 1);
    assert_eq!(h.command_count("abort"), 0);
    h.reply(
        &key,
        lease.generation,
        &flight,
        true,
        Some(serde_json::json!({"disposition":"queued"})),
    );
    assert_eq!(h.command_count("clear_queue"), 2);
    assert_eq!(h.command_count("abort"), 0);
    assert_eq!(
        h.worker.state.queue.queue_controls[&key.session].deadline,
        deadline
    );
    let clear = h.issued("clear_queue");
    h.reply(
        &key,
        lease.generation,
        &clear,
        true,
        Some(serde_json::json!({"steering":[],"followUp":["accepted prefix"]})),
    );
    assert_eq!(h.command_count("abort"), 1);
    assert_eq!(
        h.worker.state.queue.queue_controls[&key.session].deadline,
        deadline
    );
    let abort = h.issued("abort");
    h.reply(&key, lease.generation, &abort, true, None);
    let result = receipt(&command);
    assert_eq!(result.operation, *command.id());
    let stopped = queue_receipt(&stop);
    assert_eq!(stopped.operation, result.operation);
    assert_eq!(stopped.request, *stop.id());
    assert_eq!(stopped.lease, lease);
    assert_eq!(result.request, *command.id());
    assert_eq!(result.lease, lease);
    assert_eq!(result.item, ids[0]);
    assert_eq!(result.action, QueueItemAction::Delete);
    assert_eq!(result.disposition, QueueItemDisposition::Stopped);
    assert!(result.error.is_none());
    assert_eq!(result.recovery.len(), 1);
    assert_eq!(result.recovery[0].mode, PromptMode::FollowUp);
    assert_eq!(
        result.recovery[0].text,
        " accepted prefix \n\n\n unsent tail \n"
    );
    assert_eq!(
        result.recovery[0].images,
        vec![image_a_payload("YWJj"), image_a_payload("ZGVm")]
    );
    assert_eq!(h.command_count("prompt"), before);
    assert_eq!(format!("{:?}", receipt(&command)), format!("{result:?}"));
    assert_eq!(queue_receipt(&stop), stopped);
}

#[test]
fn d_clear_expiry_is_terminal_and_late_clear_remains_fenced_for_both_deadlines() {
    for real_deadline in [false, true] {
        clear_expiry(real_deadline);
    }
}

#[test]
fn d6_late_partial_clear_preserves_each_foreign_occurrence_without_replay() {
    let mut h = harness();
    let (key, lease, ids) = d_queue(&mut h);
    let command = begin(&mut h, &lease, &ids[0], QueueItemAction::Delete);
    let deadline = h.worker.state.queue.queue_controls[&key.session].deadline;
    let clear = h.issued("clear_queue");
    h.worker.inner.advance_queue_controls(deadline);
    let terminal = receipt(&command);
    h.reply(
        &key,
        lease.generation,
        &clear,
        true,
        Some(serde_json::json!({
            "steering":["delete", "foreign", "foreign"], "followUp":[]
        })),
    );
    let bootstrap = h.backend.snapshot_subscribe(vec![], None).unwrap();
    let recoveries = bootstrap.snapshot.queue_recoveries;
    assert_eq!(recoveries.len(), 1);
    assert_eq!(recoveries[0].key.operation, *command.id());
    assert_eq!(recoveries[0].key.lease, lease);
    assert_eq!(
        recoveries[0]
            .payloads
            .iter()
            .map(|p| p.text.as_str())
            .collect::<Vec<_>>(),
        ["delete", "foreign", "foreign"]
    );
    assert!(recoveries[0].payloads.iter().all(|p| p.images.is_empty()));
    assert_eq!(format!("{:?}", receipt(&command)), format!("{terminal:?}"));
    assert_eq!(h.command_count("clear_queue"), 1);
    assert_eq!(h.command_count("abort"), 0);
    assert_eq!(h.command_count("prompt"), 4);
}

#[test]
fn d6_late_stop_second_clear_returns_only_its_actual_replayed_inventory() {
    let mut h = harness();
    let (key, lease, ids) = d_queue(&mut h);
    let command = begin(&mut h, &lease, &ids[0], QueueItemAction::Delete);
    let deadline = h.worker.state.queue.queue_controls[&key.session].deadline;
    d_clear(&mut h, &key, &lease);
    let flight = h.issued("prompt");
    let stop = h
        .backend
        .command(Command::StopWork {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    h.reply(
        &key,
        lease.generation,
        &flight,
        true,
        Some(serde_json::json!({"disposition":"queued"})),
    );
    let clear = h.issued("clear_queue");
    assert_eq!(h.command_count("clear_queue"), 2);
    h.worker.inner.advance_queue_controls(deadline);
    let terminal = receipt(&command);
    assert_eq!(terminal.recovery.len(), 1);
    assert_eq!(terminal.recovery[0].text, " unsent tail \n");
    assert_eq!(terminal.recovery[0].images, vec![image_a_payload("ZGVm")]);
    let stopped = queue_receipt(&stop);
    h.reply(
        &key,
        lease.generation,
        &clear,
        true,
        Some(serde_json::json!({"steering":[],"followUp":["accepted prefix"]})),
    );
    let recoveries = h
        .backend
        .snapshot_subscribe(vec![], None)
        .unwrap()
        .snapshot
        .queue_recoveries;
    assert_eq!(recoveries.len(), 1);
    assert_eq!(recoveries[0].key.operation, *command.id());
    assert_eq!(recoveries[0].payloads.len(), 1);
    assert_eq!(recoveries[0].payloads[0].text, " accepted prefix \n");
    assert_eq!(
        recoveries[0].payloads[0].images,
        vec![image_a_payload("YWJj")]
    );
    assert_eq!(format!("{:?}", receipt(&command)), format!("{terminal:?}"));
    assert_eq!(queue_receipt(&stop), stopped);
    assert_eq!(h.command_count("clear_queue"), 2);
    assert_eq!(h.command_count("abort"), 0);
    assert_eq!(h.command_count("prompt"), 5);
}

fn clear_expiry(real_deadline: bool) {
    let mut h = harness();
    let (key, lease, ids) = d_queue(&mut h);
    let command = begin(&mut h, &lease, &ids[0], QueueItemAction::Delete);
    let deadline = h.worker.state.queue.queue_controls[&key.session].deadline;
    let clear = h.issued("clear_queue");
    let before = h.command_count("prompt");
    let prompt = h
        .backend
        .command(Command::Prompt {
            session: key.clone(),
            text: "unsent".into(),
            mode: PromptMode::FollowUp,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(prompt.try_poll().unwrap(), RequestPoll::Ready(Err(ref e)) if e.code == ErrorCode::Busy)
    );
    if real_deadline {
        std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        assert!(Instant::now() >= deadline);
        h.worker.inner.advance_queue_controls(Instant::now());
    } else {
        h.worker.inner.advance_queue_controls(deadline);
    }
    let result = receipt(&command);
    assert_eq!(
        result.error.as_ref().unwrap().code,
        ErrorCode::DeadlineExceeded
    );
    assert!(
        result.recovery.is_empty(),
        "unknown clear cannot claim returned payload"
    );
    h.reply(
        &key,
        lease.generation,
        &clear,
        true,
        Some(
            serde_json::json!({"steering":["delete"],"followUp":["accepted prefix","unsent tail"]}),
        ),
    );
    assert_eq!(receipt(&command).recovery, result.recovery);
    assert_eq!(
        receipt(&command).error.as_ref().unwrap().code,
        ErrorCode::DeadlineExceeded
    );
    assert_eq!(h.command_count("prompt"), before);
    assert_eq!(h.command_count("abort"), 0);
}

/// Required safety property, expected RED against current production: terminal
/// observer expiry does not prove the accepted destructive clear has finished.
#[test]
fn d6_post_expiry_unknown_clear_must_keep_prompt_fenced() {
    let mut h = harness();
    let (key, lease, ids) = d_queue(&mut h);
    let command = begin(&mut h, &lease, &ids[0], QueueItemAction::Delete);
    let deadline = h.worker.state.queue.queue_controls[&key.session].deadline;
    let clear = h.issued("clear_queue");
    h.worker.inner.advance_queue_controls(deadline);
    let terminal = receipt(&command);
    assert_eq!(terminal.request, *command.id());
    assert_eq!(terminal.operation, *command.id());
    assert_eq!(terminal.lease, lease);
    assert_eq!(terminal.item, ids[0]);
    assert_eq!(
        terminal.error.as_ref().unwrap().code,
        ErrorCode::DeadlineExceeded
    );
    let before = h.command_count("prompt");
    let competing = h
        .backend
        .command(Command::Prompt {
            session: key.clone(),
            text: "must remain unsent".into(),
            mode: PromptMode::FollowUp,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(competing.try_poll().unwrap(), RequestPoll::Ready(Err(ref e)) if e.code == ErrorCode::Busy),
        "unknown physical clear must retain its post-expiry mutation fence"
    );
    assert_eq!(h.command_count("prompt"), before);
    h.reply(
        &key,
        lease.generation,
        &clear,
        true,
        Some(
            serde_json::json!({"steering":["delete"],"followUp":["accepted prefix","unsent tail"]}),
        ),
    );
    assert_eq!(format!("{:?}", receipt(&command)), format!("{terminal:?}"));
    assert_eq!(h.command_count("prompt"), before);
    assert_eq!(h.command_count("abort"), 0);
    // Late payload transport has no approved production seam yet; the full
    // whitespace/image recovery oracle belongs to the subsequent D6 phase.
}

#[test]
fn d6_full_reconciliation_reservation_refuses_actual_clear_before_transport() {
    let mut h = harness();
    let (key, lease, ids) = d_queue(&mut h);
    // Capacity fixture only: these ledger entries do not claim accepted native
    // work. The operation below still uses actual public admission/transport.
    for sequence in 0..OUTCOME_CAPACITY as u64 {
        h.worker
            .state
            .queue
            .queue_reconciliation
            .reserve(
                RecoveryOwner {
                    operation: RequestId {
                        service: lease.service.clone(),
                        sequence: u64::MAX - sequence,
                    },
                    lease: lease.clone(),
                },
                vec![],
                Instant::now(),
            )
            .unwrap_or_else(|error| {
                assert_eq!(error.code, ErrorCode::Busy);
            });
    }
    let before = h.command_count("clear_queue");
    let request = h
        .backend
        .command(Command::ChangeQueueItem {
            lease,
            item: ids[0].clone(),
            action: QueueItemAction::Delete,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(ref error)) if error.code == ErrorCode::Busy)
    );
    assert_eq!(h.command_count("clear_queue"), before);
    assert_eq!(h.command_count("abort"), 0);
    assert_eq!(snapshot(&mut h, &key).queue.len(), 3);
}

#[test]
fn d6_late_clear_publishes_original_payload_once_and_acknowledges_exact_owner() {
    let mut h = harness();
    let (key, lease, ids) = d_queue(&mut h);
    let originals = h.worker.state.services.runtime.queue_inventory(&lease);
    let command = begin(&mut h, &lease, &ids[0], QueueItemAction::Delete);
    let deadline = h.worker.state.queue.queue_controls[&key.session].deadline;
    let clear = h.issued("clear_queue");
    h.worker.inner.advance_queue_controls(deadline);
    let terminal = format!("{:?}", receipt(&command));
    let before = h.command_count("prompt");
    h.reply(
        &key,
        lease.generation,
        &clear,
        true,
        Some(
            serde_json::json!({"steering":["delete"],"followUp":["accepted prefix","unsent tail"]}),
        ),
    );
    let published = h.backend.snapshot_subscribe(vec![], None).unwrap().snapshot;
    assert_eq!(published.queue_recoveries.len(), 1);
    let record = &published.queue_recoveries[0];
    assert_eq!(record.key.operation, *command.id());
    assert_eq!(record.key.lease, lease);
    assert_eq!(record.payloads.len(), originals.len());
    for (payload, (_, source)) in record.payloads.iter().zip(&originals) {
        assert_eq!(payload.text, source.text);
        assert_eq!(payload.images, source.images);
        assert_eq!(
            payload.mode,
            if source.slot == morino_domain::session::DraftMode::Steer {
                PromptMode::Steer
            } else {
                PromptMode::FollowUp
            }
        );
    }
    h.reply(
        &key,
        lease.generation,
        &clear,
        true,
        Some(serde_json::json!({"steering":[],"followUp":[]})),
    );
    let duplicate = h.backend.snapshot_subscribe(vec![], None).unwrap().snapshot;
    assert_eq!(duplicate.queue_recoveries.len(), 1);
    assert_eq!(duplicate.queue_recoveries[0].payloads, record.payloads);
    let consumer = h.backend.queue_recovery_consumer(&key.workspace).unwrap();
    let claim_request = consumer
        .command(Command::ClaimQueueRecovery {
            key: record.key.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let RequestPoll::Ready(Ok(CommandResult::QueueRecoveryClaimed {
        claim, payloads, ..
    })) = claim_request.try_poll().unwrap()
    else {
        panic!("resolved claim")
    };
    assert_eq!(payloads, record.payloads);
    let mut foreign = record.key.clone();
    foreign.lease.generation += 1;
    let wrong = consumer
        .command(Command::AcknowledgeQueueRecovery {
            key: foreign,
            claim: claim.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(wrong.try_poll().unwrap(), RequestPoll::Ready(Err(e)) if e.code == ErrorCode::NotFound)
    );
    let replacement = h.backend.queue_recovery_consumer(&key.workspace).unwrap();
    let contested = replacement
        .command(Command::ClaimQueueRecovery {
            key: record.key.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(contested.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
    );

    // Both commands were admitted with A's custody, but have not executed.
    // B remaining alive must not let either command borrow replacement custody.
    let withdrawn_claim = consumer
        .command(Command::ClaimQueueRecovery {
            key: record.key.clone(),
        })
        .unwrap();
    let withdrawn_ack = consumer
        .command(Command::AcknowledgeQueueRecovery {
            key: record.key.clone(),
            claim: claim.clone(),
        })
        .unwrap();
    drop(consumer);
    h.worker.inner.run_once();
    for withdrawn in [&withdrawn_claim, &withdrawn_ack] {
        assert!(
            matches!(withdrawn.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Denied)
        );
    }
    let reclaimed = replacement
        .command(Command::ClaimQueueRecovery {
            key: record.key.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let RequestPoll::Ready(Ok(CommandResult::QueueRecoveryClaimed {
        claim: fresh,
        payloads,
        ..
    })) = reclaimed.try_poll().unwrap()
    else {
        panic!("replacement claim")
    };
    assert_ne!(fresh, claim);
    assert_eq!(payloads, record.payloads);
    let stale_ack = replacement
        .command(Command::AcknowledgeQueueRecovery {
            key: record.key.clone(),
            claim,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(stale_ack.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Denied)
    );
    let claim = fresh;
    for _ in 0..2 {
        let ack = replacement
            .command(Command::AcknowledgeQueueRecovery {
                key: record.key.clone(),
                claim: claim.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        assert!(
            matches!(ack.try_poll().unwrap(), RequestPoll::Ready(Ok(CommandResult::QueueRecoveryAcknowledged { request, key: actual, claim: actual_claim })) if actual == record.key && request == *ack.id() && actual_claim == claim)
        );
    }
    assert!(
        h.backend
            .snapshot_subscribe(vec![], None)
            .unwrap()
            .snapshot
            .queue_recoveries
            .is_empty()
    );
    assert_eq!(format!("{:?}", receipt(&command)), terminal);
    assert_eq!(h.command_count("prompt"), before);
    assert_eq!(h.command_count("abort"), 0);
}

#[test]
fn d6_fresh_stop_waits_without_clear_and_retains_its_expired_abort_receipt() {
    let mut h = harness();
    let (key, lease, ids) = d_queue(&mut h);
    let original = begin(&mut h, &lease, &ids[0], QueueItemAction::Delete);
    let deadline = h.worker.state.queue.queue_controls[&key.session].deadline;
    let clear = h.issued("clear_queue");
    h.worker.inner.advance_queue_controls(deadline);
    let original_terminal = format!("{:?}", receipt(&original));
    let stop = h
        .backend
        .command(Command::StopWork {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(stop.try_poll().unwrap(), RequestPoll::Pending));
    assert_ne!(stop.id(), original.id());
    assert_eq!(
        h.worker.state.queue.queue_controls[&key.session].operation,
        *stop.id()
    );
    assert_eq!(h.command_count("clear_queue"), 1);
    assert_eq!(h.command_count("abort"), 0);
    h.reply(
        &key,
        lease.generation,
        &clear,
        true,
        Some(
            serde_json::json!({"steering":["delete"],"followUp":["accepted prefix","unsent tail"]}),
        ),
    );
    assert_eq!(h.command_count("clear_queue"), 1);
    assert_eq!(h.command_count("abort"), 1);
    let abort = h.issued("abort");
    let stop_deadline = h.worker.state.queue.queue_controls[&key.session].deadline;
    h.worker.inner.advance_queue_controls(stop_deadline);
    let terminal = stop.try_poll().unwrap();
    assert!(
        matches!(&terminal, RequestPoll::Ready(Ok(CommandResult::StopAfterQueueReconciliation { request, operation, lease: actual, observed, abort: Some(Err(error)), .. })) if request == stop.id() && operation == stop.id() && actual == &lease && observed.operation == *original.id() && observed.lease == lease && error.code == ErrorCode::DeadlineExceeded)
    );
    let prompt = h
        .backend
        .command(Command::Prompt {
            session: key.clone(),
            text: "still fenced".into(),
            mode: PromptMode::FollowUp,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(prompt.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
    );
    h.reply(&key, lease.generation, &abort, true, None);
    assert_eq!(
        format!("{:?}", stop.try_poll().unwrap()),
        format!("{terminal:?}")
    );
    assert_eq!(format!("{:?}", receipt(&original)), original_terminal);
    assert_eq!(h.command_count("clear_queue"), 1);
    assert_eq!(h.command_count("abort"), 1);
    assert_eq!(
        h.backend
            .snapshot_subscribe(vec![], None)
            .unwrap()
            .snapshot
            .queue_recoveries
            .len(),
        1
    );
}

#[test]
fn host_fifo_fresh_stop_overlaps_the_original_dispatch_hold_until_abort_settles() {
    let mut h = harness();
    let (key, lease, ids) = d_queue(&mut h);
    let held = {
        let mut trace = h.trace.lock().unwrap();
        trace.host_managed_queue = true;
        trace.dispatch_holds.clone()
    };
    let original = begin(&mut h, &lease, &ids[0], QueueItemAction::Delete);
    assert_eq!(held.load(Ordering::SeqCst), 1);
    let deadline = h.worker.state.queue.queue_controls[&key.session].deadline;
    let clear = h.issued("clear_queue");
    h.worker.inner.advance_queue_controls(deadline);
    assert!(receipt(&original).error.is_some());
    assert_eq!(
        held.load(Ordering::SeqCst),
        1,
        "unknown clear retains its inhibition"
    );
    let stop = h
        .backend
        .command(Command::StopWork {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(stop.try_poll().unwrap(), RequestPoll::Pending));
    assert_eq!(
        held.load(Ordering::SeqCst),
        2,
        "the successor must acquire before the detached owner can release"
    );
    assert_eq!(h.command_count("abort"), 0);
    h.reply(
        &key,
        lease.generation,
        &clear,
        true,
        Some(
            serde_json::json!({"steering":["delete"],"followUp":["accepted prefix","unsent tail"]}),
        ),
    );
    assert_eq!(h.command_count("abort"), 1);
    assert_eq!(
        held.load(Ordering::SeqCst),
        1,
        "old response retirement leaves the successor continuously protected"
    );
    let abort = h.issued("abort");
    h.reply(&key, lease.generation, &abort, true, None);
    assert_eq!(held.load(Ordering::SeqCst), 0);
    assert!(matches!(
        stop.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
}

#[test]
fn host_fifo_expired_successor_releases_only_its_own_dispatch_hold() {
    let mut h = harness();
    let (key, lease, ids) = d_queue(&mut h);
    let held = {
        let mut trace = h.trace.lock().unwrap();
        trace.host_managed_queue = true;
        trace.dispatch_holds.clone()
    };
    let _original = begin(&mut h, &lease, &ids[0], QueueItemAction::Delete);
    let deadline = h.worker.state.queue.queue_controls[&key.session].deadline;
    let clear = h.issued("clear_queue");
    h.worker.inner.advance_queue_controls(deadline);
    let stop = h
        .backend
        .command(Command::StopWork {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert_eq!(held.load(Ordering::SeqCst), 2);
    let successor_deadline = h.worker.state.queue.queue_controls[&key.session].deadline;
    h.worker.inner.advance_queue_controls(successor_deadline);
    assert!(matches!(
        stop.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    assert_eq!(held.load(Ordering::SeqCst), 1);
    h.reply(
        &key,
        lease.generation,
        &clear,
        true,
        Some(
            serde_json::json!({"steering":["delete"],"followUp":["accepted prefix","unsent tail"]}),
        ),
    );
    assert_eq!(held.load(Ordering::SeqCst), 0);
    assert_eq!(
        h.command_count("abort"),
        0,
        "expiry never authorizes a late abort"
    );
}

#[test]
fn d6_expired_fresh_stop_never_uses_later_original_clear_as_abort_authority() {
    let mut h = harness();
    let (key, lease, ids) = d_queue(&mut h);
    let original = begin(&mut h, &lease, &ids[0], QueueItemAction::Delete);
    let deadline = h.worker.state.queue.queue_controls[&key.session].deadline;
    let clear = h.issued("clear_queue");
    h.worker.inner.advance_queue_controls(deadline);
    let stop = h
        .backend
        .command(Command::StopWork {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(stop.try_poll().unwrap(), RequestPoll::Pending));
    let deadline = h.worker.state.queue.queue_controls[&key.session].deadline;
    h.worker.inner.advance_queue_controls(deadline);
    let terminal = stop.try_poll().unwrap();
    assert!(
        matches!(&terminal, RequestPoll::Ready(Ok(CommandResult::StopAfterQueueReconciliation { abort: None, error: Some(error), .. })) if error.code == ErrorCode::DeadlineExceeded)
    );
    h.reply(
        &key,
        lease.generation,
        &clear,
        true,
        Some(
            serde_json::json!({"steering":["delete"],"followUp":["accepted prefix","unsent tail"]}),
        ),
    );
    assert_eq!(h.command_count("abort"), 0);
    assert_eq!(h.command_count("clear_queue"), 1);
    assert_eq!(
        format!("{:?}", stop.try_poll().unwrap()),
        format!("{terminal:?}")
    );
    assert_eq!(
        receipt(&original).error.unwrap().code,
        ErrorCode::DeadlineExceeded
    );
}

fn queued(h: &mut Harness) -> (SessionKey, RuntimeLease, Vec<QueueItemId>) {
    let key = open_and_attach(h, "typed-items");
    h.settle_attached_settings(&key);
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let first = h.issued("prompt");
    h.reply(&key, lease.generation, &first, true, None);
    let api = h.backend.handle();
    for mode in [
        PromptMode::Steer,
        PromptMode::FollowUp,
        PromptMode::FollowUp,
    ] {
        let send = api
            .command(Command::PromptWithImages {
                session: key.clone(),
                text: " \nsame\n\t".into(),
                images: vec![image_a_payload("YWJj")],
                mode,
                client_message_id: None,
            })
            .unwrap();
        h.worker.inner.run_once();
        h.drain_runtime();
        assert!(matches!(
            send.try_poll().unwrap(),
            RequestPoll::Ready(Ok(CommandResult::Delivered(_)))
        ));
        let request = h.issued("prompt");
        h.reply(
            &key,
            lease.generation,
            &request,
            true,
            Some(serde_json::json!({"disposition":"queued"})),
        );
    }
    update(
        h,
        &key,
        lease.generation,
        serde_json::json!({"type":"queue_update","steering":["same"],"followUp":["same","same"]}),
    );
    let snapshot = snapshot(h, &key);
    assert_eq!(snapshot.queue.len(), 3);
    assert_ne!(snapshot.queue[1].item, snapshot.queue[2].item);
    assert!(
        snapshot
            .queue
            .iter()
            .all(|p| p.mutable && p.text == " \nsame\n\t" && p.image_count == 1)
    );
    let bootstrap = api.snapshot_subscribe(vec![], None).unwrap();
    assert_eq!(
        bootstrap
            .snapshot
            .sessions
            .iter()
            .find(|s| s.key == key)
            .unwrap()
            .queue
            .len(),
        3
    );
    (
        key,
        lease,
        snapshot.queue.into_iter().map(|p| p.item).collect(),
    )
}

fn update(h: &mut Harness, key: &SessionKey, generation: u64, raw: Value) {
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: key.session.clone(),
        generation,
        kind: RuntimeEventKind::Record(morino_pi::protocol::decode_record(raw)),
    });
    h.drain_runtime();
}
fn snapshot(h: &mut Harness, key: &SessionKey) -> SessionSnapshot {
    let query = h
        .backend
        .handle()
        .query(Query::Session {
            session: key.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let RequestPoll::Ready(Ok(QueryResult::Session(s))) = query.try_poll().unwrap() else {
        panic!("session query");
    };
    *s
}
fn receipt(handle: &RequestHandle<CommandResult>) -> QueueItemReceipt {
    let RequestPoll::Ready(Ok(CommandResult::QueueItemChanged(r))) = handle.try_poll().unwrap()
    else {
        panic!("item receipt");
    };
    r
}
fn begin(
    h: &mut Harness,
    lease: &RuntimeLease,
    item: &QueueItemId,
    action: QueueItemAction,
) -> RequestHandle<CommandResult> {
    let command = h
        .backend
        .handle()
        .command(Command::ChangeQueueItem {
            lease: lease.clone(),
            item: item.clone(),
            action,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(command.try_poll().unwrap(), RequestPoll::Pending));
    command
}
fn clear(h: &mut Harness, key: &SessionKey, lease: &RuntimeLease) {
    let request = h.issued("clear_queue");
    h.reply(
        key,
        lease.generation,
        &request,
        true,
        Some(serde_json::json!({"steering":["same"],"followUp":["same","same"]})),
    );
}

#[test]
fn send_now_moves_the_exact_tail_first_and_preserves_queue_occurrences() {
    let mut h = harness();
    let (key, lease, ids) = queued(&mut h);
    let command = begin(&mut h, &lease, &ids[2], QueueItemAction::SendNow);
    clear(&mut h, &key, &lease);
    let expected = [ids[2].clone(), ids[0].clone(), ids[1].clone()];
    for (index, expected_id) in expected.iter().enumerate() {
        let replay = h.issued("prompt");
        h.reply(
            &key,
            lease.generation,
            &replay,
            true,
            Some(serde_json::json!({"disposition":"queued"})),
        );
        let inventory = h.worker.state.services.runtime.queue_inventory(&lease);
        assert_eq!(inventory.len(), index + 1);
        assert_eq!(inventory[index].0, *expected_id);
    }
    let result = receipt(&command);
    assert_eq!(result.action, QueueItemAction::SendNow);
    assert_eq!(result.item, ids[2]);
    assert_eq!(result.disposition, QueueItemDisposition::Applied);
    assert!(result.error.is_none());
    assert!(result.recovery.is_empty());
    assert_eq!(h.command_count("resume_queue"), 0);
}

#[test]
fn typed_item_public_actions_preserve_exact_duplicates_images_order_and_retained_outcomes() {
    for action in [
        QueueItemAction::Edit,
        QueueItemAction::Delete,
        QueueItemAction::Priority,
    ] {
        let mut h = harness();
        let (key, lease, ids) = queued(&mut h);
        let subscription = h.backend.handle().snapshot_subscribe(vec![], None).unwrap();
        let before = h.command_count("prompt");
        let command = begin(&mut h, &lease, &ids[2], action.clone());
        assert!(snapshot(&mut h, &key).queue.iter().all(|p| !p.mutable));
        clear(&mut h, &key, &lease);
        let count = if action == QueueItemAction::Priority {
            3
        } else {
            2
        };
        for i in 0..count {
            assert_eq!(h.command_count("prompt"), before + i + 1);
            let request = h.issued("prompt");
            let wire = h
                .trace
                .lock()
                .unwrap()
                .commands
                .iter()
                .find(|(_, id, _)| id == &request)
                .unwrap()
                .2
                .clone();
            assert_eq!(wire["message"], "same");
            assert_eq!(
                wire["images"][0],
                serde_json::json!({"type":"image","data":"YWJj","mimeType":"image/png"})
            );
            assert_eq!(
                wire["streamingBehavior"],
                if i == 0 || (action == QueueItemAction::Priority && i == 1) {
                    "steer"
                } else {
                    "followUp"
                }
            );
            h.reply(
                &key,
                lease.generation,
                &request,
                true,
                Some(serde_json::json!({"disposition":"queued"})),
            );
        }
        let result = receipt(&command);
        assert_eq!(result.action, action);
        assert_eq!(result.item, ids[2]);
        assert_eq!(result.operation, *command.id());
        assert_eq!(result.disposition, QueueItemDisposition::Applied);
        assert!(result.error.is_none());
        assert_eq!(
            result.recovery.len(),
            usize::from(action == QueueItemAction::Edit)
        );
        if action == QueueItemAction::Edit {
            assert_eq!(result.recovery[0].text, " \nsame\n\t");
            assert_eq!(result.recovery[0].images, vec![image_a_payload("YWJj")]);
        }
        assert_eq!(h.command_count("abort"), 0);
        assert_eq!(snapshot(&mut h, &key).queue.len(), count);
        for _ in 0..2 {
            let query = h
                .backend
                .handle()
                .query(Query::RequestOutcome {
                    request: command.id().clone(),
                })
                .unwrap();
            h.worker.inner.run_once();
            let RequestPoll::Ready(Ok(QueryResult::RequestOutcome(
                morino_api::requests::RetainedOutcome::Command(Ok(terminal)),
            ))) = query.try_poll().unwrap()
            else {
                panic!("retained terminal item outcome");
            };
            let CommandResult::QueueItemChanged(retained) = *terminal else {
                panic!("retained item receipt");
            };
            assert_eq!(retained.operation, result.operation);
            assert_eq!(retained.recovery, result.recovery);
            assert_eq!(retained.item, result.item);
            assert_eq!(retained.disposition, result.disposition);
        }
        let mut observed = false;
        while let SubscriptionPoll::Event(e) = subscription.subscription.try_poll().unwrap() {
            if let BackendEvent::SessionChanged(s) = e.value {
                observed |= s.queue.iter().any(|p| !p.mutable);
            }
        }
        assert!(observed);
        if action == QueueItemAction::Edit {
            let recovered = &result.recovery[0];
            let send = h
                .backend
                .handle()
                .command(Command::PromptWithImages {
                    session: key.clone(),
                    text: recovered.text.clone(),
                    images: recovered.images.clone(),
                    mode: recovered.mode,
                    client_message_id: None,
                })
                .unwrap();
            h.worker.inner.run_once();
            h.drain_runtime();
            assert!(matches!(
                send.try_poll().unwrap(),
                RequestPoll::Ready(Ok(CommandResult::Delivered(_)))
            ));
            let request = h.issued("prompt");
            h.reply(
                &key,
                lease.generation,
                &request,
                true,
                Some(serde_json::json!({"disposition":"queued"})),
            );
            let after = snapshot(&mut h, &key);
            assert_eq!(after.queue.len(), count + 1);
            assert_eq!(after.queue.last().unwrap().text, recovered.text);
            assert_eq!(
                after.queue.last().unwrap().image_count,
                recovered.images.len()
            );
            assert_ne!(after.queue.last().unwrap().item, ids[2]);
        }
    }
}

#[test]
fn typed_item_rejection_wrong_duplicate_timeout_and_late_receipts_never_replay_unknown() {
    for phase in [0, 1, 2] {
        let mut h = harness();
        let (key, lease, ids) = queued(&mut h);
        let before = h.command_count("prompt");
        let command = begin(&mut h, &lease, &ids[2], QueueItemAction::Delete);
        let request = h.issued("clear_queue");
        update(
            &mut h,
            &key,
            lease.generation,
            serde_json::json!({"type":"response","id":request,"command":"abort","success":true}),
        );
        assert!(matches!(command.try_poll().unwrap(), RequestPoll::Pending));
        if phase == 0 {
            h.reply(&key, lease.generation, &request, false, None);
        } else {
            if phase == 2 {
                clear(&mut h, &key, &lease);
            }
            let deadline = h.worker.state.queue.queue_controls[&key.session].deadline;
            h.worker
                .inner
                .advance_queue_controls(deadline + Duration::from_millis(1));
        }
        let result = receipt(&command);
        assert!(result.error.is_some());
        assert_eq!(result.disposition, QueueItemDisposition::Recovered);
        let sent = h.command_count("prompt");
        h.reply(
            &key,
            lease.generation,
            &request,
            true,
            Some(serde_json::json!({"steering":["same"],"followUp":["same","same"]})),
        );
        if phase == 2 {
            let replay = h.issued("prompt");
            h.reply(
                &key,
                lease.generation,
                &replay,
                true,
                Some(serde_json::json!({"disposition":"queued"})),
            );
        }
        assert_eq!(h.command_count("prompt"), sent);
        assert_eq!(sent, before + usize::from(phase == 2));
        assert_eq!(receipt(&command).recovery, result.recovery);
    }
}

#[test]
fn typed_item_stop_takes_pending_clear_once_and_returns_exact_whitespace_and_images() {
    let mut h = harness();
    let (key, lease, ids) = queued(&mut h);
    let command = begin(&mut h, &lease, &ids[2], QueueItemAction::Delete);
    let stop = h
        .backend
        .handle()
        .command(Command::StopWork {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert_eq!(h.command_count("clear_queue"), 1);
    clear(&mut h, &key, &lease);
    let abort = h.issued("abort");
    h.reply(&key, lease.generation, &abort, true, None);
    let returned = queue_receipt(&stop);
    assert_eq!(
        returned.recovery,
        morino_api::QueueControlRecovery::QueueItem
    );
    let exact = returned.clear.unwrap();
    assert_eq!(exact.steering, vec![" \nsame\n\t"]);
    assert_eq!(exact.follow_up, vec![" \nsame\n\t", " \nsame\n\t"]);
    assert_eq!(exact.follow_up_images.len(), 2);
    let item = receipt(&command);
    assert_eq!(item.disposition, QueueItemDisposition::Stopped);
    assert_eq!(item.operation, returned.operation);
    assert_eq!(item.recovery[1].text, " \nsame\n\t\n\n \nsame\n\t");
}

#[test]
fn typed_item_foreign_inventory_consumed_target_and_stale_lease_are_refused() {
    let mut h = harness();
    let (key, lease, ids) = queued(&mut h);
    update(
        &mut h,
        &key,
        lease.generation,
        serde_json::json!({"type":"queue_update","steering":["foreign"],"followUp":["same","same"]}),
    );
    let api = h.backend.handle();
    for stale in [false, true] {
        let mut lease = lease.clone();
        if stale {
            lease.generation += 1;
        }
        let command = api
            .command(Command::ChangeQueueItem {
                lease,
                item: ids[2].clone(),
                action: QueueItemAction::Edit,
            })
            .unwrap();
        h.worker.inner.run_once();
        assert!(matches!(
            command.try_poll().unwrap(),
            RequestPoll::Ready(Err(_))
        ));
    }
    assert_eq!(h.command_count("clear_queue"), 0);
    // Consume the exact duplicate target through a routed user event. Equal
    // surviving captions must not make the old identity actionable again.
    for _ in 0..2 {
        update(
            &mut h,
            &key,
            lease.generation,
            serde_json::json!({"type":"message_start", "message":{"role":"user","content":[{"type":"text","text":"same"},{"type":"image","mimeType":"image/png","data":"YWJj"}]}}),
        );
    }
    assert!(
        !snapshot(&mut h, &key)
            .queue
            .iter()
            .any(|p| p.item == ids[1])
    );
    update(
        &mut h,
        &key,
        lease.generation,
        serde_json::json!({"type":"queue_update","steering":[],"followUp":["same"]}),
    );
    let command = api
        .command(Command::ChangeQueueItem {
            lease: lease.clone(),
            item: ids[1].clone(),
            action: QueueItemAction::Delete,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        command.try_poll().unwrap(),
        RequestPoll::Ready(Err(_))
    ));
    assert_eq!(h.command_count("clear_queue"), 0);
}

#[test]
fn typed_item_rebuild_rejection_recovers_only_refused_and_unsent_originals_once() {
    let mut h = harness();
    let (key, lease, ids) = queued(&mut h);
    let command = begin(&mut h, &lease, &ids[2], QueueItemAction::Edit);
    clear(&mut h, &key, &lease);
    let replay = h.issued("prompt");
    let sent = h.command_count("prompt");
    update(
        &mut h,
        &key,
        lease.generation,
        serde_json::json!({"type":"response","id":replay,"command":"clear_queue","success":true}),
    );
    assert!(matches!(command.try_poll().unwrap(), RequestPoll::Pending));
    assert_eq!(h.command_count("prompt"), sent);
    h.reply(&key, lease.generation, &replay, false, None);
    let result = receipt(&command);
    assert_eq!(result.disposition, QueueItemDisposition::Recovered);
    assert_eq!(result.recovery.len(), 3);
    assert!(
        result
            .recovery
            .iter()
            .all(|p| p.text == " \nsame\n\t" && p.images.len() == 1)
    );
    assert_eq!(result.error.unwrap().code, ErrorCode::Rejected);
    let count = h.command_count("prompt");
    h.reply(&key, lease.generation, &replay, false, None);
    assert_eq!(h.command_count("prompt"), count);
    assert_eq!(receipt(&command).recovery.len(), 3);
    assert!(
        h.worker.state.sessions.sessions[&key.session]
            .drafts()
            .steer
            .is_empty()
    );
}

#[test]
fn typed_item_foreign_clear_never_rebuilds_and_conservatively_recovers_exact_owners() {
    let mut h = harness();
    let (key, lease, ids) = queued(&mut h);
    let before = h.command_count("prompt");
    let command = begin(&mut h, &lease, &ids[2], QueueItemAction::Delete);
    let clear = h.issued("clear_queue");
    h.reply(
        &key,
        lease.generation,
        &clear,
        true,
        Some(serde_json::json!({"steering":["same","foreign","foreign"],"followUp":["same"]})),
    );
    let result = receipt(&command);
    assert_eq!(result.disposition, QueueItemDisposition::Recovered);
    assert_eq!(h.command_count("prompt"), before);
    assert_eq!(result.recovery[0].text, " \nsame\n\t\n\nforeign\n\nforeign");
    assert_eq!(result.recovery[1].text, " \nsame\n\t\n\n \nsame\n\t");
    assert_eq!(result.recovery[1].images.len(), 2);
}

#[test]
fn typed_item_stop_during_rebuild_waits_for_known_receipt_then_clears_new_queue_without_replay() {
    let mut h = harness();
    let (key, lease, ids) = queued(&mut h);
    let before = h.command_count("prompt");
    let command = begin(&mut h, &lease, &ids[2], QueueItemAction::Edit);
    clear(&mut h, &key, &lease);
    let replay = h.issued("prompt");
    let stop = h
        .backend
        .handle()
        .command(Command::StopWork {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert_eq!(h.command_count("clear_queue"), 1);
    assert_eq!(h.command_count("abort"), 0);
    h.reply(
        &key,
        lease.generation,
        &replay,
        true,
        Some(serde_json::json!({"disposition":"queued"})),
    );
    assert_eq!(h.command_count("prompt"), before + 1);
    assert_eq!(h.command_count("clear_queue"), 2);
    let clear = h.issued("clear_queue");
    h.reply(
        &key,
        lease.generation,
        &clear,
        true,
        Some(serde_json::json!({"steering":["same"],"followUp":[]})),
    );
    let abort = h.issued("abort");
    h.reply(&key, lease.generation, &abort, true, None);
    let result = receipt(&command);
    assert_eq!(result.disposition, QueueItemDisposition::Stopped);
    assert_eq!(
        result
            .recovery
            .iter()
            .map(|p| p.images.len())
            .sum::<usize>(),
        3
    );
    assert_eq!(
        queue_receipt(&stop).clear.unwrap().follow_up_images.len(),
        2
    );
}

#[test]
fn typed_item_exit_keeps_unsent_recovery_and_never_replays_accepted_unknown_flight() {
    let mut h = harness();
    let (key, lease, ids) = queued(&mut h);
    let before = h.command_count("prompt");
    let command = begin(&mut h, &lease, &ids[2], QueueItemAction::Edit);
    clear(&mut h, &key, &lease);
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: key.session.clone(),
        generation: lease.generation,
        kind: RuntimeEventKind::Exited { code: Some(1) },
    });
    h.drain_runtime();
    let result = receipt(&command);
    assert_eq!(result.disposition, QueueItemDisposition::Recovered);
    assert_eq!(result.recovery.len(), 2); // selected edit + never-sent sibling
    assert_eq!(h.command_count("prompt"), before + 1);
    assert!(result.error.is_some());
}

#[test]
fn typed_item_pending_original_prompt_blocks_mutation_until_its_genuine_receipt_settles() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "pending-original");
    h.settle_attached_settings(&key);
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let original = h.issued("prompt");
    let api = h.backend.handle();
    let send = api
        .command(Command::PromptWithImages {
            session: key.clone(),
            text: " \nheld\t".into(),
            images: vec![image_a_payload("YWJj")],
            mode: PromptMode::FollowUp,
            client_message_id: None,
        })
        .unwrap();
    h.worker.inner.run_once();
    h.drain_runtime();
    assert!(matches!(
        send.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Delivered(_)))
    ));
    let queued = h.issued("prompt");
    h.reply(
        &key,
        lease.generation,
        &queued,
        true,
        Some(serde_json::json!({"disposition":"queued"})),
    );
    update(
        &mut h,
        &key,
        lease.generation,
        serde_json::json!({"type":"queue_update","steering":[],"followUp":["held"]}),
    );
    let s = snapshot(&mut h, &key);
    assert_eq!(s.queue.len(), 1);
    assert!(!s.queue[0].mutable);
    assert_eq!(s.queue[0].text, " \nheld\t");
    assert_eq!(s.queue[0].image_count, 1);
    let item = s.queue[0].item.clone();
    let command = api
        .command(Command::ChangeQueueItem {
            lease: lease.clone(),
            item: item.clone(),
            action: QueueItemAction::Edit,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        command.try_poll().unwrap(),
        RequestPoll::Ready(Err(_))
    ));
    assert_eq!(h.command_count("clear_queue"), 0);
    h.reply(&key, lease.generation, &original, true, None);
    let s = snapshot(&mut h, &key);
    assert!(s.queue[0].mutable);
    assert_eq!(s.queue[0].item, item);
    let command = begin(&mut h, &lease, &item, QueueItemAction::Edit);
    let clear = h.issued("clear_queue");
    h.reply(
        &key,
        lease.generation,
        &clear,
        true,
        Some(serde_json::json!({"steering":[],"followUp":["held"]})),
    );
    assert_eq!(receipt(&command).recovery[0].text, " \nheld\t");
}

#[test]
fn typed_item_stop_unknown_replay_timeout_recovers_unsent_once_without_clearing_again() {
    let mut h = harness();
    let (key, lease, ids) = queued(&mut h);
    let command = begin(&mut h, &lease, &ids[2], QueueItemAction::Edit);
    clear(&mut h, &key, &lease);
    let flight = h.issued("prompt");
    let stop = h
        .backend
        .handle()
        .command(Command::StopWork {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let deadline = h.worker.state.queue.queue_controls[&key.session].deadline;
    h.worker
        .inner
        .advance_queue_controls(deadline + Duration::from_millis(1));
    let item = receipt(&command);
    assert_eq!(
        item.recovery.iter().map(|p| p.images.len()).sum::<usize>(),
        2
    );
    assert!(queue_receipt(&stop).clear.is_err());
    h.reply(
        &key,
        lease.generation,
        &flight,
        true,
        Some(serde_json::json!({"disposition":"queued"})),
    );
    assert_eq!(receipt(&command).recovery, item.recovery);
    assert_eq!(h.command_count("clear_queue"), 1);
    assert_eq!(h.command_count("abort"), 0);
}

#[test]
fn typed_item_held_runtime_observation_preserves_unknown_clear_and_replay_ownership() {
    for replay in [false, true] {
        let mut h = harness();
        let (key, lease, ids) = queued(&mut h);
        let command = begin(&mut h, &lease, &ids[2], QueueItemAction::Edit);
        if replay {
            clear(&mut h, &key, &lease);
        }
        let deadline = h.worker.state.queue.queue_controls[&key.session].deadline;
        let runtime = h.worker.state.services.runtime.test_runtime();
        let held = runtime.lock().unwrap();
        for _ in 0..3 {
            h.worker.inner.advance_queue_controls(Instant::now());
            assert!(matches!(command.try_poll().unwrap(), RequestPoll::Pending));
            assert_eq!(
                h.worker.state.queue.queue_controls[&key.session].deadline,
                deadline
            );
        }
        let stop = h
            .backend
            .handle()
            .command(Command::StopWork {
                lease: lease.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        assert!(matches!(stop.try_poll().unwrap(), RequestPoll::Pending));
        assert_eq!(h.command_count("clear_queue"), 1);
        assert_eq!(h.command_count("abort"), 0);
        drop(held);
        if replay {
            let flight = h.issued("prompt");
            h.reply(
                &key,
                lease.generation,
                &flight,
                true,
                Some(serde_json::json!({"disposition":"queued"})),
            );
            assert_eq!(h.command_count("clear_queue"), 2);
            let request = h.issued("clear_queue");
            h.reply(
                &key,
                lease.generation,
                &request,
                true,
                Some(serde_json::json!({"steering":["same"],"followUp":[]})),
            );
        } else {
            clear(&mut h, &key, &lease);
        }
        let abort = h.issued("abort");
        h.reply(&key, lease.generation, &abort, true, None);
        let result = receipt(&command);
        assert_eq!(result.operation, queue_receipt(&stop).operation);
        assert_eq!(result.disposition, QueueItemDisposition::Stopped);
        assert_eq!(
            result
                .recovery
                .iter()
                .map(|p| p.images.len())
                .sum::<usize>(),
            3
        );
        assert_eq!(h.command_count("abort"), 1);
    }
}

#[test]
fn typed_item_held_observation_still_expires_at_the_original_deadline() {
    let mut h = harness();
    let (key, lease, ids) = queued(&mut h);
    let command = begin(&mut h, &lease, &ids[2], QueueItemAction::Edit);
    let deadline = h.worker.state.queue.queue_controls[&key.session].deadline;
    let runtime = h.worker.state.services.runtime.test_runtime();
    let held = runtime.lock().unwrap();
    h.worker
        .inner
        .advance_queue_controls(deadline + Duration::from_millis(1));
    let original = receipt(&command);
    assert_eq!(
        original.error.as_ref().unwrap().code,
        ErrorCode::DeadlineExceeded
    );
    assert!(original.recovery.is_empty());
    drop(held);
    clear(&mut h, &key, &lease);
    assert_eq!(
        receipt(&command).error.as_ref().unwrap().code,
        ErrorCode::DeadlineExceeded
    );
    assert_eq!(h.command_count("clear_queue"), 1);
    assert_eq!(h.command_count("abort"), 0);
}

#[test]
fn typed_item_stop_abort_failure_is_retained_with_exact_recovery() {
    let mut h = harness();
    let (key, lease, ids) = queued(&mut h);
    let command = begin(&mut h, &lease, &ids[2], QueueItemAction::Priority);
    let stop = h
        .backend
        .handle()
        .command(Command::StopWork {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    clear(&mut h, &key, &lease);
    let abort = h.issued("abort");
    h.reply(&key, lease.generation, &abort, false, None);
    let result = receipt(&command);
    assert_eq!(result.disposition, QueueItemDisposition::Stopped);
    assert_eq!(result.error.as_ref().unwrap().code, ErrorCode::Rejected);
    assert_eq!(
        result
            .recovery
            .iter()
            .map(|p| p.images.len())
            .sum::<usize>(),
        3
    );
    assert_eq!(
        queue_receipt(&stop).abort.unwrap().unwrap_err().code,
        ErrorCode::Rejected
    );
    h.reply(&key, lease.generation, &abort, true, None);
    assert_eq!(receipt(&command).recovery, result.recovery);
    assert_eq!(
        receipt(&command).error.as_ref().unwrap().code,
        ErrorCode::Rejected
    );
}

#[test]
fn replace_text_edits_in_place_preserving_slot_and_images_and_rejects_empty() {
    let mut h = harness();
    let (key, lease, ids) = queued(&mut h);
    let command = begin(
        &mut h,
        &lease,
        &ids[1],
        QueueItemAction::ReplaceText {
            text: "  edited middle  ".into(),
        },
    );
    clear(&mut h, &key, &lease);
    let mut texts = Vec::new();
    for (index, expected_id) in ids.iter().enumerate() {
        let replay = h.issued("prompt");
        let wire = h
            .trace
            .lock()
            .unwrap()
            .commands
            .iter()
            .find(|(_, id, _)| id == &replay)
            .unwrap()
            .2
            .clone();
        texts.push(wire["message"].as_str().unwrap().to_owned());
        assert_eq!(
            wire["images"][0],
            serde_json::json!({"type":"image","data":"YWJj","mimeType":"image/png"})
        );
        h.reply(
            &key,
            lease.generation,
            &replay,
            true,
            Some(serde_json::json!({"disposition":"queued"})),
        );
        let inventory = h.worker.state.services.runtime.queue_inventory(&lease);
        assert_eq!(inventory.len(), index + 1);
        assert_eq!(inventory[index].0, *expected_id);
    }
    let result = receipt(&command);
    assert_eq!(result.disposition, QueueItemDisposition::Applied);
    assert!(result.recovery.is_empty());
    assert_eq!(texts, ["same", "edited middle", "same"]);

    // Reject whitespace-only text when the queued item has no images.
    let mut h = harness();
    let key = open_and_attach(&mut h, "typed-items-empty-check");
    h.settle_attached_settings(&key);
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let first = h.issued("prompt");
    h.reply(&key, lease.generation, &first, true, None);
    let api = h.backend.handle();
    let send = api
        .command(Command::PromptWithImages {
            session: key.clone(),
            text: "plain".into(),
            images: vec![],
            mode: PromptMode::FollowUp,
            client_message_id: None,
        })
        .unwrap();
    h.worker.inner.run_once();
    h.drain_runtime();
    assert!(matches!(
        send.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Delivered(_)))
    ));
    let request = h.issued("prompt");
    h.reply(
        &key,
        lease.generation,
        &request,
        true,
        Some(serde_json::json!({"disposition":"queued"})),
    );
    update(
        &mut h,
        &key,
        lease.generation,
        serde_json::json!({"type":"queue_update","steering":[],"followUp":["plain"]}),
    );
    let item = snapshot(&mut h, &key).queue[0].item.clone();
    let refused = api
        .command(Command::ChangeQueueItem {
            lease,
            item,
            action: QueueItemAction::ReplaceText { text: "   ".into() },
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        refused.try_poll().unwrap(),
        RequestPoll::Ready(Err(e)) if e.code == ErrorCode::InvalidInput
    ));
}

#[test]
fn move_up_and_move_down_reorder_within_lane_and_refuse_boundaries() {
    let mut h = harness();
    let (key, lease, ids) = queued(&mut h);
    let api = h.backend.handle();
    for (item, action) in [
        (&ids[0], QueueItemAction::MoveUp),
        (&ids[0], QueueItemAction::MoveDown),
        (&ids[1], QueueItemAction::MoveUp),
        (&ids[2], QueueItemAction::MoveDown),
    ] {
        let refused = api
            .command(Command::ChangeQueueItem {
                lease: lease.clone(),
                item: item.clone(),
                action,
            })
            .unwrap();
        h.worker.inner.run_once();
        assert!(matches!(
            refused.try_poll().unwrap(),
            RequestPoll::Ready(Err(e)) if e.code == ErrorCode::StaleRevision
        ));
    }
    let move_up = begin(&mut h, &lease, &ids[2], QueueItemAction::MoveUp);
    clear(&mut h, &key, &lease);
    let expected = [ids[0].clone(), ids[2].clone(), ids[1].clone()];
    for (index, expected_id) in expected.iter().enumerate() {
        let replay = h.issued("prompt");
        h.reply(
            &key,
            lease.generation,
            &replay,
            true,
            Some(serde_json::json!({"disposition":"queued"})),
        );
        let inventory = h.worker.state.services.runtime.queue_inventory(&lease);
        assert_eq!(inventory.len(), index + 1);
        assert_eq!(inventory[index].0, *expected_id);
    }
    assert_eq!(receipt(&move_up).disposition, QueueItemDisposition::Applied);
}
