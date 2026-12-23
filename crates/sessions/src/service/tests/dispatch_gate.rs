//! Automatic dispatch authority is independent of UI/prompt admission.
use octarium_agent_protocol::{QueueDispatchGate, Receipt};
use octarium_domain::session::{DraftMode, presentation::ComposerMode};

use super::*;

fn granted(h: &mut Harness, id: &SessionId) -> (u64, QueueDispatchGate) {
    h.open(&id.0);
    let generation = h.run_start(id);
    let runtime = h.service.test_runtime();
    runtime.lock().unwrap().host_managed_queue = true;
    let gate = runtime.lock().unwrap().dispatch_gate.clone();
    h.service
        .set_queue_dispatch_authority(id, Some(generation), Some(7), true);
    assert_eq!(gate.with_ready(7, || true), Some(true));
    (generation, gate)
}

#[test]
fn gate_retrieval_is_retryable_but_revocation_never_needs_the_runtime_lock() {
    let mut h = Harness::new();
    let id = SessionId::new("gate-contention");
    h.open(&id.0);
    let generation = h.run_start(&id);
    let runtime = h.service.test_runtime();
    let mut locked = runtime.lock().unwrap();
    locked.host_managed_queue = true;
    let gate = locked.dispatch_gate.clone();
    h.service
        .set_queue_dispatch_authority(&id, Some(generation), Some(7), true);
    assert_eq!(gate.with_ready(7, || true), None);
    drop(locked);
    h.service
        .set_queue_dispatch_authority(&id, Some(generation), Some(7), true);
    assert_eq!(gate.with_ready(7, || true), Some(true));
    let _locked = runtime.lock().unwrap();
    h.service.revoke_queue_dispatch(&id);
    assert_eq!(gate.with_ready(7, || true), None);
}

#[test]
fn exact_stop_cannot_be_undone_by_a_later_ready_projection() {
    let mut h = Harness::new();
    let id = SessionId::new("gate-stop");
    let (generation, gate) = granted(&mut h, &id);
    h.service.stop_generation(id.clone(), generation + 1);
    assert_eq!(
        gate.with_ready(7, || true),
        Some(true),
        "foreign stop has no authority"
    );
    h.service.stop_generation(id.clone(), generation);
    for _ in 0..2 {
        h.service
            .set_queue_dispatch_authority(&id, Some(generation), Some(7), true);
        assert_eq!(gate.with_ready(7, || true), None);
    }
    // Even a terminal timeout is unknown physical outcome, not permission to
    // resume this generation. The exact stop ledger survives.
    h.service.apply_stop_outcome(AgentStopOutcome::TimedOut {
        session_id: id.clone(),
        generation,
    });
    h.service
        .set_queue_dispatch_authority(&id, Some(generation), Some(7), true);
    assert_eq!(gate.with_ready(7, || true), None);
}

#[test]
fn generation_exit_and_permanent_lifecycle_barriers_deny_retained_gate_clones() {
    for barrier in [
        "exit",
        "stop",
        "close",
        "quarantine",
        "retire",
        "failed_start",
    ] {
        let mut h = Harness::new();
        let id = SessionId::new(format!("gate-{barrier}"));
        let (generation, gate) = granted(&mut h, &id);
        match barrier {
            "exit" => {
                assert!(h.service.note_exited(&id, generation));
            }
            "stop" => {
                assert!(h.service.apply_stop_outcome(AgentStopOutcome::Stopped {
                    session_id: id.clone(),
                    generation,
                    code: Some(0)
                }));
            }
            "close" => h.service.close_session(&id, Some(generation)),
            "quarantine" => h.service.quarantine(&id, generation),
            "retire" => h.service.begin_retirement(),
            "failed_start" => h.service.fail_start(&id, "failed".into()),
            _ => unreachable!(),
        }
        assert_eq!(gate.with_ready(7, || true), None, "{barrier}");
        h.service
            .set_queue_dispatch_authority(&id, Some(generation), Some(7), true);
        assert_eq!(
            gate.with_ready(7, || true),
            None,
            "{barrier} cannot be reversed by projection"
        );
    }
}

#[test]
fn exact_dispatch_receipt_retires_only_its_occurrence_before_ack_and_during_close() {
    let mut h = Harness::new();
    let id = SessionId::new("exact-dispatched");
    let (generation, _) = granted(&mut h, &id);
    let host = &mut h.service.sessions.get_mut(&id).unwrap().host;
    for request in ["first", "second"] {
        host.retain_prompt(
            request.into(),
            "identical".into(),
            vec![],
            true,
            ComposerMode::FollowUp,
        );
    }
    host.retain_prompt(
        "ordinary".into(),
        "identical".into(),
        vec![octarium_domain::session::PromptImage {
            mime_type: "image/png".into(),
            data: "YQ==".into(),
            display_name: None,
        }],
        false,
        ComposerMode::FollowUp,
    );
    assert!(host.accepted_prompts.iter().all(|prompt| !prompt.queued));
    h.service.sessions.get_mut(&id).unwrap().close_open = false;
    h.service.quarantine(&id, generation);
    assert!(
        !h.service
            .consume_dispatched_prompt(&id, generation + 1, &Receipt::new("first"))
    );
    assert!(!h.service.consume_dispatched_prompt(
        &SessionId::new("foreign"),
        generation,
        &Receipt::new("first")
    ));
    assert!(
        !h.service
            .consume_dispatched_prompt(&id, generation, &Receipt::new("ordinary"))
    );
    assert!(
        h.service
            .consume_dispatched_prompt(&id, generation, &Receipt::new("second"))
    );
    assert!(
        !h.service
            .consume_dispatched_prompt(&id, generation, &Receipt::new("second"))
    );
    assert!(
        !h.service
            .consume_dispatched_prompt(&id, generation, &Receipt::new("unknown"))
    );
    let host = &mut h.service.sessions.get_mut(&id).unwrap().host;
    assert!(host.prompt_response("second", true, true).is_none());
    assert_eq!(
        host.accepted_prompts
            .iter()
            .map(|p| (&*p.request_id, p.slot))
            .collect::<Vec<_>>(),
        [
            ("first", DraftMode::FollowUp),
            ("ordinary", DraftMode::Prompt)
        ]
    );
}
