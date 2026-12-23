//! Recovery completes in Backend, independently of any retained UI surface.

use std::time::Instant;

use octarium_agent_protocol::AgentObservation;
use octarium_api::{BackendError, CommandResult, identity::RuntimeLease};
use octarium_pi::process::RuntimeEventKind;
use serde_json::Value;

use super::*;

fn snapshot(owner: &str, epoch: &str, revision: u64) -> Value {
    serde_json::json!({
        "kind":"octarium.subagents.snapshot", "version":1, "ownerSessionUuid":owner,
        "epoch":epoch, "revision":revision,
        "coverage":{"complete":false,"modes":[],"limitations":[]},
        "roots":[], "activeExecutions":0,
        "omitted":{"roots":0,"nodes":0,"history":0},
    })
}

fn publish(h: &mut Harness, lease: &RuntimeLease, snapshot: Option<Value>) {
    let lines = snapshot.map(|snapshot| vec![format!("MORINO_SUBAGENTS_JSON:{snapshot}")]);
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: lease.session.session.clone(),
        generation: lease.generation,
        kind: RuntimeEventKind::Record(octarium_pi::protocol::decode_record(serde_json::json!({
            "type":"extension_ui_request", "method":"setWidget",
            "widgetKey":"octarium-subagents", "widgetLines":lines,
        }))),
    });
    h.drain_runtime();
}

#[test]
fn refresh_waits_for_both_dispatch_and_post_admission_observation_in_either_order() {
    for snapshot_first in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "observation-recovery");
        seed(&mut h, &key);
        let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
        let handle = h
            .backend
            .command(Command::RefreshSubagentObservation {
                lease: lease.clone(),
            })
            .unwrap();
        h.worker.run_once();
        let receipt = h.issued("get_commands");
        let before = h.command_count("prompt");
        if snapshot_first {
            publish(
                &mut h,
                &lease,
                Some(snapshot(&key.session.0, "recovered", 1)),
            );
            assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
        }
        reply_observation_discovery(
            &mut h,
            &key,
            lease.generation,
            &receipt,
            "octarium-subagents-observe",
        );
        assert_eq!(h.command_count("prompt"), before + 1);
        assert_eq!(
            h.trace.lock().unwrap().commands.last().unwrap().2["message"],
            "/octarium-subagents-observe"
        );
        if !snapshot_first {
            assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
            let query = h
                .backend
                .query(Query::RequestOutcome {
                    request: handle.id().clone(),
                })
                .unwrap();
            h.worker.run_once();
            assert!(matches!(
                query.try_poll().unwrap(),
                RequestPoll::Ready(Ok(QueryResult::RequestOutcome(
                    octarium_api::requests::RetainedOutcome::Pending(
                        octarium_api::requests::RequestPhase::Executing,
                    )
                ),))
            ));
            publish(
                &mut h,
                &lease,
                Some(snapshot(&key.session.0, "recovered", 1)),
            );
        }
        assert!(matches!(
            handle.try_poll().unwrap(),
            RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
        ));
        assert!(h.worker.state.interaction.inspections.is_empty());
        h.drain_runtime();
        assert_eq!(
            h.command_count("prompt"),
            before + 1,
            "no idle rediscovery replay"
        );
        assert_eq!(
            h.worker.state.services.runtime.lease(&key.session),
            Some(lease)
        );
    }
}

#[test]
fn refresh_requires_fresh_adopted_owner_evidence_not_cached_rejected_or_stale_frames() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "refresh-evidence");
    seed(&mut h, &key);
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let current = snapshot(&key.session.0, "epoch", 2);
    publish(&mut h, &lease, Some(current.clone()));
    let handle = h
        .backend
        .command(Command::RefreshSubagentObservation {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let receipt = h.issued("get_commands");
    reply_observation_discovery(
        &mut h,
        &key,
        lease.generation,
        &receipt,
        "octarium-subagents-observe",
    );
    assert!(
        matches!(handle.try_poll().unwrap(), RequestPoll::Pending),
        "old cache is not recovery"
    );
    publish(&mut h, &lease, Some(snapshot("foreign", "epoch", 3)));
    publish(&mut h, &lease, Some(snapshot(&key.session.0, "epoch", 1)));
    let mut stale = lease.clone();
    stale.generation += 1;
    publish(&mut h, &stale, Some(current.clone()));
    assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
    publish(&mut h, &lease, Some(current));
    assert!(
        matches!(
            handle.try_poll().unwrap(),
            RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
        ),
        "same-revision republication is valid recovery"
    );
}

#[test]
fn refresh_recovers_when_the_old_child_capture_is_removed_or_rotated() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "refresh-rotated-child");
    seed(&mut h, &key);
    seed_observation(&mut h, &key, "old-epoch");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let handle = h
        .backend
        .command(Command::RefreshSubagentObservation {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let receipt = h.issued("get_commands");
    reply_observation_discovery(
        &mut h,
        &key,
        lease.generation,
        &receipt,
        "octarium-subagents-observe",
    );
    publish(
        &mut h,
        &lease,
        Some(snapshot(&key.session.0, "new-epoch", 1)),
    );
    assert!(matches!(
        handle.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
    ));
}

#[test]
fn refresh_retraction_clears_early_evidence_until_another_snapshot_is_adopted() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "refresh-retraction");
    seed(&mut h, &key);
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let handle = h
        .backend
        .command(Command::RefreshSubagentObservation {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let receipt = h.issued("get_commands");
    publish(&mut h, &lease, Some(snapshot(&key.session.0, "epoch", 1)));
    publish(&mut h, &lease, None);
    reply_observation_discovery(
        &mut h,
        &key,
        lease.generation,
        &receipt,
        "octarium-subagents-observe",
    );
    assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
    publish(&mut h, &lease, Some(snapshot(&key.session.0, "epoch", 1)));
    assert!(matches!(
        handle.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
    ));
}

#[test]
fn refresh_original_deadline_covers_discovery_and_recovery_without_replay() {
    for dispatched in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "refresh-expired");
        seed(&mut h, &key);
        let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
        let handle = h
            .backend
            .command(Command::RefreshSubagentObservation {
                lease: lease.clone(),
            })
            .unwrap();
        h.worker.run_once();
        let receipt = h.issued("get_commands");
        if dispatched {
            reply_observation_discovery(
                &mut h,
                &key,
                lease.generation,
                &receipt,
                "octarium-subagents-observe",
            );
        }
        let before = h.command_count("prompt");
        h.worker
            .expire_inspections(Instant::now() + Duration::from_secs(11));
        assert!(matches!(
            handle.try_poll().unwrap(),
            RequestPoll::Ready(Err(BackendError {
                code: ErrorCode::DeadlineExceeded,
                ..
            }))
        ));
        assert!(h.worker.state.interaction.inspections.is_empty());
        reply_observation_discovery(
            &mut h,
            &key,
            lease.generation,
            &receipt,
            "octarium-subagents-observe",
        );
        publish(&mut h, &lease, Some(snapshot(&key.session.0, "late", 1)));
        assert_eq!(
            h.command_count("prompt"),
            before,
            "late evidence cannot revive a terminal request"
        );
    }
}

#[test]
fn refresh_awaiting_observation_keeps_its_capacity_slot() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "refresh-capacity");
    seed(&mut h, &key);
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let mut handles = Vec::new();
    for _ in 0..4 {
        let handle = h
            .backend
            .command(Command::RefreshSubagentObservation {
                lease: lease.clone(),
            })
            .unwrap();
        h.worker.run_once();
        let receipt = h.issued("get_commands");
        reply_observation_discovery(
            &mut h,
            &key,
            lease.generation,
            &receipt,
            "octarium-subagents-observe",
        );
        assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
        handles.push(handle);
    }
    let overflow = h
        .backend
        .command(Command::RefreshSubagentObservation {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        overflow.try_poll().unwrap(),
        RequestPoll::Ready(Err(BackendError {
            code: ErrorCode::Busy,
            ..
        }))
    ));
    publish(&mut h, &lease, Some(snapshot(&key.session.0, "epoch", 1)));
    for handle in handles {
        assert!(matches!(
            handle.try_poll().unwrap(),
            RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
        ));
    }
    assert!(h.worker.state.interaction.inspections.is_empty());
}

#[test]
fn refresh_runtime_retirement_settles_the_original_request_without_a_surface() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "refresh-retired");
    seed(&mut h, &key);
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let handle = h
        .backend
        .command(Command::RefreshSubagentObservation {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let receipt = h.issued("get_commands");
    reply_observation_discovery(
        &mut h,
        &key,
        lease.generation,
        &receipt,
        "octarium-subagents-observe",
    );
    assert!(
        h.worker
            .state
            .services
            .runtime
            .note_exited(&key.session, lease.generation)
    );
    h.drain_runtime();
    assert!(matches!(
        handle.try_poll().unwrap(),
        RequestPoll::Ready(Err(BackendError {
            code: ErrorCode::NotRunning,
            ..
        }))
    ));
    assert!(h.worker.state.interaction.inspections.is_empty());
}

#[test]
fn backend_retirement_settles_both_refresh_phases_and_fences_late_dispatch() {
    for dispatched in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "refresh-backend-retired");
        seed(&mut h, &key);
        let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
        let handle = h
            .backend
            .command(Command::RefreshSubagentObservation {
                lease: lease.clone(),
            })
            .unwrap();
        h.worker.run_once();
        let receipt = h.issued("get_commands");
        if dispatched {
            reply_observation_discovery(
                &mut h,
                &key,
                lease.generation,
                &receipt,
                "octarium-subagents-observe",
            );
        }
        let before = h.command_count("prompt");
        h.backend.begin_retirement().unwrap();
        h.worker.begin_retirement();
        assert!(matches!(
            handle.try_poll().unwrap(),
            RequestPoll::Ready(Err(BackendError {
                code: ErrorCode::Closed,
                ..
            }))
        ));
        assert!(h.worker.state.interaction.inspections.is_empty());
        reply_observation_discovery(
            &mut h,
            &key,
            lease.generation,
            &receipt,
            "octarium-subagents-observe",
        );
        publish(&mut h, &lease, Some(snapshot(&key.session.0, "late", 1)));
        assert_eq!(h.command_count("prompt"), before);
    }
}
