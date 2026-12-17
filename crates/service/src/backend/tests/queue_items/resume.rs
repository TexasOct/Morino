//! Resume uses the original item transaction, not an unowned runtime send.
use std::sync::atomic::Ordering;

use octarium_agent_protocol::{
    AgentEnvelope, AgentEvent, AgentObservation, AgentProfile, AgentResponse, ResponsePayload,
    SessionOperation,
};
use octarium_domain::session::queue::{QueuePauseReason, QueueState};

use super::*;

struct ResumeProfile;
impl AgentProfile for ResumeProfile {
    fn identity(&self) -> octarium_agent_protocol::AgentIdentity {
        octarium_pi::test_support::FixtureProfile.identity()
    }
    fn capabilities(&self) -> octarium_agent_protocol::AgentCapabilities {
        octarium_pi::test_support::FixtureProfile
            .capabilities()
            .with(octarium_agent_protocol::Capability::QueueResume)
    }
    fn recovery_support(&self) -> octarium_agent_protocol::SessionRecoverySupport {
        octarium_pi::test_support::FixtureProfile.recovery_support()
    }
}
fn emit(h: &mut Harness, lease: &RuntimeLease, kind: AgentEvent) {
    h.trace.lock().unwrap().neutral_events.push(AgentEnvelope {
        session_id: lease.session.session.clone(),
        generation: lease.generation,
        observation: AgentObservation::synthetic(),
        kind,
    });
    h.drain_runtime();
}
fn paused() -> (
    Harness,
    SessionKey,
    RuntimeLease,
    Vec<QueueItemId>,
    Arc<std::sync::atomic::AtomicUsize>,
) {
    let mut h = harness_with_agent_policy(None, None, None, None, Arc::new(ResumeProfile));
    let (key, lease, ids) = queued(&mut h);
    let held = {
        let mut trace = h.trace.lock().unwrap();
        trace.host_managed_queue = true;
        trace.dispatch_holds.clone()
    };
    emit(
        &mut h,
        &lease,
        AgentEvent::QueueStateChanged(QueueState::new(Some(QueuePauseReason::Stopped))),
    );
    (h, key, lease, ids, held)
}
fn rebuilt(
    h: &mut Harness,
    key: &SessionKey,
    lease: &RuntimeLease,
    ids: &[QueueItemId],
) -> octarium_api::RequestHandle<CommandResult> {
    let command = begin(h, lease, &ids[0], QueueItemAction::Resume);
    clear(h, key, lease);
    for index in 0..3 {
        let replay = h.issued("prompt");
        h.reply(
            key,
            lease.generation,
            &replay,
            true,
            Some(serde_json::json!({"disposition":"queued"})),
        );
        let inventory = h.worker.state.services.runtime.queue_inventory(lease);
        assert_eq!(inventory.len(), index + 1);
        assert_eq!(
            inventory[index].0, ids[index],
            "replay retains canonical occurrence identity"
        );
    }
    assert_eq!(h.command_count("resume_queue"), 1);
    assert!(matches!(command.try_poll().unwrap(), RequestPoll::Pending));
    command
}
fn resume_reply(h: &mut Harness, lease: &RuntimeLease, receipt: &str, payload: ResponsePayload) {
    emit(
        h,
        lease,
        AgentEvent::Response(Box::new(AgentResponse {
            id: Some(receipt.into()),
            command: Some(SessionOperation::ResumeQueue),
            success: true,
            error: None,
            payload,
            selection_metadata: None,
            output: None,
        })),
    );
}

#[test]
fn send_now_rebuilds_any_paused_item_to_head_then_explicitly_resumes() {
    let (mut h, key, lease, ids, held) = paused();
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
        assert_eq!(
            inventory[index].0, *expected_id,
            "send-now replays the exact target first, then the remaining queue"
        );
    }
    assert_eq!(h.command_count("resume_queue"), 1);
    assert!(matches!(command.try_poll().unwrap(), RequestPoll::Pending));
    let resume = h.issued("resume_queue");
    resume_reply(&mut h, &lease, &resume, ResponsePayload::Ack);
    let result = receipt(&command);
    assert_eq!(result.action, QueueItemAction::SendNow);
    assert_eq!(result.item, ids[2]);
    assert_eq!(result.disposition, QueueItemDisposition::Applied);
    assert!(result.error.is_none());
    assert!(result.recovery.is_empty());
    assert_eq!(held.load(Ordering::SeqCst), 0);
}

#[test]
fn send_now_on_paused_queue_without_resume_capability_is_refused_before_clear() {
    let mut h = harness();
    let (key, lease, ids) = queued(&mut h);
    emit(
        &mut h,
        &lease,
        AgentEvent::QueueStateChanged(QueueState::new(Some(QueuePauseReason::Stopped))),
    );
    let command = h
        .backend
        .command(Command::ChangeQueueItem {
            lease,
            item: ids[2].clone(),
            action: QueueItemAction::SendNow,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(command.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Unsupported)
    );
    assert_eq!(h.command_count("clear_queue"), 0);
    let _ = key;
}

#[test]
fn resume_requires_paused_head_and_preserves_every_canonical_item_until_exact_ack() {
    let (mut h, key, lease, ids, held) = paused();
    let stale = h
        .backend
        .command(Command::ChangeQueueItem {
            lease: lease.clone(),
            item: ids[1].clone(),
            action: QueueItemAction::Resume,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(stale.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::StaleRevision)
    );
    assert_eq!(h.command_count("clear_queue"), 0);
    let command = rebuilt(&mut h, &key, &lease, &ids);
    assert_eq!(held.load(Ordering::SeqCst), 1);
    let request = h.issued("resume_queue");
    resume_reply(&mut h, &lease, &request, ResponsePayload::UnknownOutcome);
    resume_reply(
        &mut h,
        &lease,
        &request,
        ResponsePayload::Prompt { queued: true },
    );
    assert!(matches!(command.try_poll().unwrap(), RequestPoll::Pending));
    assert_eq!(
        held.load(Ordering::SeqCst),
        1,
        "malformed success is not dispatch authority"
    );
    resume_reply(&mut h, &lease, &request, ResponsePayload::Ack);
    let result = receipt(&command);
    assert_eq!(result.action, QueueItemAction::Resume);
    assert_eq!(result.disposition, QueueItemDisposition::Applied);
    assert!(result.recovery.is_empty());
    assert_eq!(held.load(Ordering::SeqCst), 0);
    assert_eq!(
        h.worker
            .state
            .services
            .runtime
            .queue_inventory(&lease)
            .into_iter()
            .map(|(id, _)| id)
            .collect::<Vec<_>>(),
        ids
    );
    resume_reply(&mut h, &lease, &request, ResponsePayload::Ack);
    assert_eq!(h.command_count("resume_queue"), 1);
}

#[test]
fn stop_during_resume_waits_then_clears_rebuilt_queue_before_abort_without_a_hold_gap() {
    let (mut h, key, lease, ids, held) = paused();
    let command = rebuilt(&mut h, &key, &lease, &ids);
    let resume = h.issued("resume_queue");
    let stop = h
        .backend
        .command(Command::StopWork {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert_eq!(h.command_count("clear_queue"), 1);
    assert_eq!(h.command_count("abort"), 0);
    assert_eq!(held.load(Ordering::SeqCst), 1);
    resume_reply(&mut h, &lease, &resume, ResponsePayload::Ack);
    assert_eq!(h.command_count("clear_queue"), 2);
    assert_eq!(h.command_count("abort"), 0);
    assert_eq!(held.load(Ordering::SeqCst), 1);
    clear(&mut h, &key, &lease);
    assert_eq!(h.command_count("abort"), 1);
    assert_eq!(held.load(Ordering::SeqCst), 1);
    let abort = h.issued("abort");
    h.reply(&key, lease.generation, &abort, true, None);
    assert_eq!(held.load(Ordering::SeqCst), 0);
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
    assert!(queue_receipt(&stop).abort.unwrap().is_ok());
}

#[test]
fn stop_resume_timeout_never_returns_the_initial_clear_as_removal_of_replayed_payloads() {
    let (mut h, key, lease, ids, held) = paused();
    let command = rebuilt(&mut h, &key, &lease, &ids);
    let resume = h.issued("resume_queue");
    let stop = h
        .backend
        .command(Command::StopWork {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let deadline = h.worker.state.queue.queue_controls[&key.session].deadline;
    h.worker.inner.advance_queue_controls(deadline);
    let original_terminal = receipt(&command);
    assert!(
        original_terminal.recovery.is_empty(),
        "replayed entries remain downstream-owned, not recovered from the initial clear"
    );
    assert!(queue_receipt(&stop).clear.is_err());
    assert_eq!(held.load(Ordering::SeqCst), 1);
    resume_reply(
        &mut h,
        &lease,
        &resume,
        ResponsePayload::Prompt { queued: true },
    );
    assert_eq!(held.load(Ordering::SeqCst), 1);
    assert!(
        h.backend
            .snapshot_subscribe(vec![], None)
            .unwrap()
            .snapshot
            .queue_recoveries
            .is_empty()
    );
    resume_reply(&mut h, &lease, &resume, ResponsePayload::Ack);
    assert_eq!(held.load(Ordering::SeqCst), 0);
    assert!(
        h.backend
            .snapshot_subscribe(vec![], None)
            .unwrap()
            .snapshot
            .queue_recoveries
            .is_empty()
    );
    assert_eq!(
        h.command_count("clear_queue"),
        1,
        "expired Stop cannot perform a late clear"
    );
    assert_eq!(h.command_count("abort"), 0);
    assert_eq!(
        format!("{:?}", receipt(&command)),
        format!("{original_terminal:?}")
    );
}
