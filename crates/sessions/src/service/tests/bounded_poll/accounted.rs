//! Accounted poll ownership: record and source-byte ceilings per batch, with
//! typed contract failures driven through the real `RuntimeService`
//! request/claim/drain seam.
//!
//! The local adapter scripts exact accounted batches and records the
//! `(records, bytes)` allowance it observed; workers stay on an explicit queue.

use octarium_agent_protocol::AccountedPollBatch;

use super::*;
use crate::service::{EVENT_QUOTA, bounded::PollLimits};

fn accounted_allowances(h: &BoundedHarness) -> Vec<(usize, usize)> {
    h.service
        .runtime_for_test()
        .lock()
        .expect("test runtime")
        .accounted
        .as_ref()
        .expect("accounted script")
        .observed_allowances
        .clone()
}

fn bounded_calls(h: &BoundedHarness) -> Option<usize> {
    h.service
        .runtime_for_test()
        .lock()
        .expect("test runtime")
        .source
        .as_ref()
        .map(|source| source.status_calls)
}

#[test]
fn an_exact_allowance_pair_is_retained_in_order_and_every_gate_blocks_a_second_poll() {
    let mut h = BoundedHarness::new_with_accounted(
        None,
        Some(accounted_script(
            2,
            vec![
                accounted(vec![event("pair-0"), event("pair-1")], 1, 5, false),
                accounted(Vec::new(), 0, 0, true),
            ],
        )),
    );
    h.enable_accounted(3, 1, 5)
        .expect("exact allowance configured");
    assert_eq!(
        h.legacy_polls.load(Ordering::SeqCst),
        0,
        "enabling is not a runtime action"
    );
    assert!(h.request());
    assert!(h.service.poll_in_flight);
    assert!(!h.request(), "an in-flight job blocks a second poll");
    assert_eq!(h.run_jobs(), 1);
    assert!(!h.request(), "a submitted job still owns the slot");
    assert_eq!(accounted_allowances(&h), vec![(1, 5)]);
    assert_eq!(h.legacy_polls.load(Ordering::SeqCst), 0);

    assert_eq!(h.claim(), Some(false));
    assert_eq!(h.service.bounded_poll_failure(), None);
    assert!(h.service.bounded_poll_ready());
    assert_eq!(
        h.service.drained_event_epoch, 0,
        "a partial drain never advances the drained epoch"
    );
    assert_eq!(
        payloads(h.service.poll_batch.make_contiguous()),
        ["pair-0", "pair-1"]
    );
    assert!(
        !h.request(),
        "the retained batch and its maintenance turn block a second poll"
    );

    let moved = h.drain();
    assert_eq!(moved.processed, 2);
    assert_eq!(moved.deferred, 0);
    assert!(h.service.poll_batch.is_empty());
    assert_eq!(
        payloads(h.service.events.make_contiguous()),
        ["pair-0", "pair-1"]
    );
    assert!(!h.request(), "queued output blocks a second poll");
    let taken = h.service.take_events();
    assert_eq!(payloads(&taken), ["pair-0", "pair-1"]);

    let maintenance = h.drain();
    assert!(
        maintenance.needs_frame,
        "a nonzero-examination partial drain keeps the recheck"
    );
    assert_eq!(h.run_jobs(), 0, "maintenance never schedules a job");
    let follow_up = h.drain();
    assert!(follow_up.poll_scheduled);
    assert_eq!(h.run_jobs(), 1);
    assert_eq!(h.claim(), Some(false));
    assert_eq!(accounted_allowances(&h), vec![(1, 5), (1, 5)]);
    assert_eq!(h.service.bounded_poll_failure(), None);
    assert!(!h.service.bounded_poll_ready());
    assert_eq!(h.service.drained_event_epoch, 0);
    assert!(!h.drain().needs_frame);
    assert!(h.jobs.lock().unwrap().is_empty());
}

#[test]
fn stale_only_output_keeps_the_recheck_and_a_newer_wake_idles_after_the_drained_tail() {
    let mut h = BoundedHarness::new_with_accounted(
        None,
        Some(accounted_script(
            2,
            vec![
                accounted(Vec::new(), 1, 3, false),
                accounted(Vec::new(), 0, 0, true),
            ],
        )),
    );
    h.service.set_worker_wake(Arc::new(|| {}));
    h.enable_accounted(4, 2, 9).unwrap();
    assert!(h.request());
    assert_eq!(h.run_jobs(), 1);
    h.trigger_wake();
    assert_eq!(h.service.event_wake_epoch.load(Ordering::SeqCst), 1);
    assert_eq!(h.claim(), Some(true));
    assert_eq!(h.service.bounded_poll_failure(), None);
    assert!(
        h.service.bounded_poll_ready(),
        "examined stale records without output keep the recheck"
    );
    assert!(h.service.poll_batch.is_empty());
    assert_eq!(h.service.drained_event_epoch, 0);
    assert_eq!(accounted_allowances(&h), vec![(2, 9)]);

    let maintenance = h.drain();
    assert!(maintenance.needs_frame);
    assert_eq!(h.run_jobs(), 0, "maintenance never starts the next poll");
    let follow_up = h.drain();
    assert!(follow_up.poll_scheduled);
    assert_eq!(h.run_jobs(), 1);
    assert_eq!(h.claim(), Some(false));
    assert!(!h.service.bounded_poll_ready());
    assert_eq!(h.service.drained_event_epoch, 1);
    assert!(!h.drain().needs_frame);
    assert!(h.jobs.lock().unwrap().is_empty());
    assert!(!h.request());
    assert_eq!(accounted_allowances(&h), vec![(2, 9), (2, 9)]);
}

#[test]
fn a_residual_only_witness_at_the_full_cap_keeps_the_prefix_and_resumes() {
    let mut h = BoundedHarness::new_with_accounted(
        None,
        Some(accounted_script(
            2,
            vec![
                accounted_with_refused_head(vec![event("prefix")], 1, 2, false, Some(5)),
                accounted(vec![event("head")], 1, 5, true),
            ],
        )),
    );
    h.enable_accounted(4, 2, 5).unwrap();
    assert!(h.request());
    assert_eq!(h.run_jobs(), 1);
    let receipt = h.drain();
    assert!(receipt.received_events);
    assert_eq!(receipt.processed, 1);
    assert!(
        receipt.needs_frame,
        "the moved prefix still needs a delivery frame"
    );
    assert_eq!(
        h.service.bounded_poll_failure(),
        None,
        "a witness at the full cap is a residual refusal, not a configuration failure"
    );
    assert_eq!(
        payloads(h.service.events.make_contiguous()),
        ["prefix"],
        "the accepted prefix is retained and ordered"
    );
    assert_eq!(h.service.drained_event_epoch, 0);
    assert_eq!(
        payloads(&h.service.take_events()),
        ["prefix"],
        "the prefix is delivered exactly once"
    );
    assert!(!h.request());

    let maintenance = h.drain();
    assert!(maintenance.needs_frame);
    assert_eq!(h.run_jobs(), 0, "maintenance never schedules the next poll");
    let follow_up = h.drain();
    assert!(follow_up.poll_scheduled);
    assert_eq!(h.run_jobs(), 1);
    assert!(h.claim().is_some());
    assert_eq!(h.service.bounded_poll_failure(), None);
    assert_eq!(
        payloads(h.service.poll_batch.make_contiguous()),
        ["head"],
        "the next turn's full allowance admits the previously refused head"
    );
    assert_eq!(h.service.drained_event_epoch, 0);
    assert!(!h.service.bounded_poll_ready());
    assert!(h.service.take_events().is_empty());
    h.drain();
    let taken = h.service.take_events();
    assert_eq!(
        payloads(&taken),
        ["head"],
        "the head is delivered exactly once"
    );
    assert_eq!(h.legacy_polls.load(Ordering::SeqCst), 0);
    assert!(h.jobs.lock().unwrap().is_empty());
}

#[test]
fn every_invalid_refusal_witness_is_typed_and_keeps_originals() {
    let cases = [
        (
            "zero charge",
            accounted_with_refused_head(vec![event("zero")], 1, 2, false, Some(0)),
            vec!["zero"],
        ),
        (
            "charge still fits the residual",
            accounted_with_refused_head(vec![event("fit")], 1, 2, false, Some(3)),
            vec!["fit"],
        ),
        (
            "drained batch with a witness",
            accounted_with_refused_head(vec![event("drained")], 1, 2, true, Some(5)),
            vec!["drained"],
        ),
    ];
    for (label, batch, expected) in cases {
        let mut h =
            BoundedHarness::new_with_accounted(None, Some(accounted_script(2, vec![batch])));
        h.service.set_worker_wake(Arc::new(|| {}));
        h.trigger_wake();
        h.enable_accounted(4, 2, 5).unwrap();
        assert!(h.request(), "{label}");
        assert_eq!(h.run_jobs(), 1);
        assert!(h.claim().is_some());
        assert_eq!(
            failure(&mut h),
            BoundedPollFailure::AccountedContractViolation,
            "{label}"
        );
        assert_eq!(
            payloads(h.service.poll_batch.make_contiguous()),
            expected,
            "{label}: originals remain in adapter order"
        );
        assert_eq!(
            h.service.drained_event_epoch, 0,
            "{label}: an invalid witness never proves a drain"
        );
        assert!(!h.request(), "{label}");
        assert!(
            h.enable_accounted(4, 2, 5).is_err(),
            "{label}: retained originals block re-enable"
        );
        assert_eq!(h.legacy_polls.load(Ordering::SeqCst), 0, "{label}");
    }
}

#[test]
fn an_oversized_witness_types_the_failure_and_requires_larger_explicit_limits() {
    let accepted = vec![event("accepted-0"), event("accepted-1")];
    let mut h = BoundedHarness::new_with_accounted(
        None,
        Some(accounted_script(
            2,
            vec![
                accounted_with_refused_head(accepted.clone(), 1, 2, false, Some(6)),
                accounted(vec![event("refused-head")], 1, 6, true),
            ],
        )),
    );
    h.service.set_worker_wake(Arc::new(|| {}));
    h.trigger_wake();
    h.enable_accounted(4, 2, 5).unwrap();
    assert!(h.request());
    assert_eq!(h.run_jobs(), 1);
    assert!(h.claim().is_some());
    assert_eq!(
        failure(&mut h),
        BoundedPollFailure::AccountedOversizedHead {
            limit: 5,
            required_source_bytes: 6,
        }
    );
    assert_eq!(
        payloads(h.service.poll_batch.make_contiguous()),
        ["accepted-0", "accepted-1"],
        "the accepted prefix keeps its original order"
    );
    assert_eq!(
        h.service.drained_event_epoch, 0,
        "an oversized refusal never proves a drain"
    );
    assert!(!h.request());
    h.trigger_wake();
    assert!(
        !h.request(),
        "a wake cannot resume polling after the typed failure"
    );
    assert!(
        h.enable_accounted(4, 2, 5).is_err(),
        "retained originals block re-enable"
    );

    let moved = h.drain();
    assert_eq!(moved.processed, 2);
    assert_eq!(
        payloads(h.service.events.make_contiguous()),
        ["accepted-0", "accepted-1"]
    );
    assert!(
        h.enable_accounted(4, 2, 5).is_err(),
        "queued output blocks re-enable"
    );
    let taken = h.service.take_events();
    assert_eq!(payloads(&taken), ["accepted-0", "accepted-1"]);
    assert!(
        h.service.poll_maintenance.is_some(),
        "the maintenance turn is still owed"
    );
    assert!(
        h.enable_accounted(4, 2, 5).is_err(),
        "maintenance must settle before re-enable"
    );
    let settled = h.drain();
    assert!(
        !settled.poll_scheduled,
        "the latched failure never authorizes another poll"
    );
    assert!(!h.request());
    assert!(h.jobs.lock().unwrap().is_empty());
    h.trigger_wake();
    let after_wake = h.drain();
    assert!(!after_wake.poll_scheduled);
    assert!(h.jobs.lock().unwrap().is_empty());
    let wake_epoch = h.service.event_wake_epoch.load(Ordering::SeqCst);

    h.enable_accounted(4, 2, 6)
        .expect("an explicit larger ceiling is required and sufficient");
    assert_eq!(h.service.bounded_poll_failure(), None);
    assert!(h.request());
    assert_eq!(h.run_jobs(), 1);
    assert!(h.claim().is_some());
    assert_eq!(h.service.bounded_poll_failure(), None);
    assert_eq!(
        payloads(h.service.poll_batch.make_contiguous()),
        ["refused-head"],
        "the previously refused head is admitted once"
    );
    assert_eq!(
        h.service.drained_event_epoch, wake_epoch,
        "the admitted head proves the current wake's drain"
    );
    let head = h.service.take_events();
    assert!(head.is_empty());
    h.drain();
    let head = h.service.take_events();
    assert_eq!(payloads(&head), ["refused-head"]);
    assert_eq!(h.legacy_polls.load(Ordering::SeqCst), 0);
    assert!(h.jobs.lock().unwrap().is_empty());
}

#[test]
fn a_count_only_adapter_cannot_satisfy_the_accounted_mode() {
    let mut h = BoundedHarness::new_with_accounted(
        Some(script(2, vec![status(vec![event("count-only")], true)])),
        None,
    );
    h.enable_accounted(4, 2, 8).unwrap();
    assert!(h.request());
    assert_eq!(h.run_jobs(), 1);
    assert!(h.claim().is_some());
    assert_eq!(failure(&mut h), BoundedPollFailure::Unsupported);
    assert_eq!(
        bounded_calls(&h),
        Some(0),
        "an accounted request never falls back to the count-only port"
    );
    assert_eq!(h.legacy_polls.load(Ordering::SeqCst), 0);
    assert!(h.service.poll_batch.is_empty());
    assert!(h.service.bounded_drain_gate());
    assert!(!h.service.bounded_poll_ready());
    assert!(!h.request());
    assert!(h.jobs.lock().unwrap().is_empty());
}

#[test]
fn accounted_multiplier_refusals_never_reach_the_port() {
    for multiplier in [0, 6] {
        let mut h = BoundedHarness::new_with_accounted(
            None,
            Some(accounted_script(multiplier, Vec::new())),
        );
        h.enable_accounted(5, 2, 9).unwrap();
        assert!(h.request());
        assert_eq!(h.run_jobs(), 1);
        assert!(h.claim().is_some());
        assert_eq!(
            failure(&mut h),
            BoundedPollFailure::InvalidMultiplier {
                multiplier,
                capacity: 5,
            }
        );
        assert!(accounted_allowances(&h).is_empty());
        assert!(h.service.poll_batch.is_empty());
        assert_eq!(h.service.drained_event_epoch, 0);
        assert_eq!(h.legacy_polls.load(Ordering::SeqCst), 0);
        assert!(!h.request());
        assert!(!h.drain().needs_frame);
        assert!(!h.drain().needs_frame, "failure alone is not perpetual");
        assert!(h.jobs.lock().unwrap().is_empty());
    }
}

#[test]
fn a_marked_batch_keeps_its_originals_and_its_drain_verdict_is_rejected() {
    let expected = vec![event("marked-0"), event("marked-1")];
    let mut h = BoundedHarness::new_with_accounted(
        None,
        Some(accounted_script(
            2,
            vec![marked(expected.clone(), 1, 4, true)],
        )),
    );
    h.service.set_worker_wake(Arc::new(|| {}));
    h.trigger_wake();
    h.enable_accounted(5, 2, 8).unwrap();
    assert!(h.request());
    assert_eq!(h.run_jobs(), 1);

    // The receipt happens inside this drain, so its nonempty signal is the one
    // a frame would observe even though the batch is invalid.
    let moved = h.drain();
    assert!(moved.received_events);
    assert_eq!(moved.processed, 2);
    assert_eq!(
        failure(&mut h),
        BoundedPollFailure::AccountedContractViolation
    );
    assert_eq!(
        h.service.event_wake_epoch.load(Ordering::SeqCst),
        1,
        "the request observed a real wake epoch"
    );
    assert_eq!(
        h.service.drained_event_epoch, 0,
        "a marked batch proves no drain even with valid-looking usage"
    );
    assert!(h.service.bounded_drain_gate());
    assert!(!h.service.bounded_poll_ready());
    assert!(!h.request());
    assert!(
        h.enable_accounted(5, 2, 8).is_err(),
        "retained originals block re-enable"
    );
    let taken = h.service.take_events();
    assert_eq!(
        payloads(&taken),
        ["marked-0", "marked-1"],
        "originals are retained whole and in order"
    );
    h.drain();
    h.enable_accounted(5, 2, 9)
        .expect("re-enable after output and maintenance consumed");
    assert_eq!(h.service.bounded_poll_failure(), None);
}

#[test]
fn every_accounted_limit_violation_is_typed_keeps_originals_and_latches() {
    let cases: Vec<(AccountedPollBatch, BoundedPollFailure, Vec<&str>)> = vec![
        (
            accounted(vec![event("count-0"), event("count-1")], 2, 4, true),
            BoundedPollFailure::OverexaminedRecords {
                limit: 1,
                actual: 2,
            },
            vec!["count-0", "count-1"],
        ),
        (
            accounted(vec![event("bytes-0")], 1, 6, true),
            BoundedPollFailure::OverexaminedSourceBytes {
                limit: 5,
                actual: 6,
            },
            vec!["bytes-0"],
        ),
        (
            accounted(
                vec![event("fanout-0"), event("fanout-1"), event("fanout-2")],
                1,
                4,
                true,
            ),
            BoundedPollFailure::Overproduced {
                reserved: 2,
                actual: 3,
            },
            vec!["fanout-0", "fanout-1", "fanout-2"],
        ),
        (
            accounted(Vec::new(), 0, 3, true),
            BoundedPollFailure::AccountedContractViolation,
            Vec::new(),
        ),
    ];
    for (batch, expected_failure, expected) in cases {
        let mut h =
            BoundedHarness::new_with_accounted(None, Some(accounted_script(2, vec![batch])));
        // Capacity 2 with multiplier 2 admits one record and five bytes.
        h.service.set_worker_wake(Arc::new(|| {}));
        h.trigger_wake();
        h.enable_accounted(2, 1, 5).unwrap();
        assert!(h.request());
        assert_eq!(h.run_jobs(), 1);
        assert!(h.claim().is_some());
        assert_eq!(failure(&mut h), expected_failure);
        assert_eq!(
            payloads(h.service.poll_batch.make_contiguous()),
            expected,
            "invalid batches keep their originals in adapter order"
        );
        assert_eq!(
            h.service.event_wake_epoch.load(Ordering::SeqCst),
            1,
            "the request observed a real wake epoch"
        );
        assert_eq!(
            h.service.drained_event_epoch, 0,
            "an invalid batch never proves a drain"
        );
        assert!(h.service.bounded_drain_gate());
        assert!(!h.service.bounded_poll_ready());
        assert!(!h.request());
        assert_eq!(accounted_allowances(&h), vec![(1, 5)]);
        assert_eq!(h.legacy_polls.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn both_record_ceilings_are_capped_by_the_envelope_reserve() {
    let mut h = BoundedHarness::new_with_accounted(
        None,
        Some(accounted_script(
            2,
            vec![accounted(vec![event("r0"), event("r1")], 1, 128, true)],
        )),
    );
    h.enable_accounted(10, 3, 900).unwrap();
    assert!(h.request());
    assert_eq!(h.run_jobs(), 1);
    assert_eq!(
        accounted_allowances(&h),
        vec![(3, 900)],
        "the record ceiling is below the envelope reserve"
    );
    assert_eq!(h.legacy_polls.load(Ordering::SeqCst), 0);
    assert_eq!(h.claim(), Some(false));
    assert_eq!(
        payloads(h.service.poll_batch.make_contiguous()),
        ["r0", "r1"]
    );
    assert_eq!(
        h.service.bounded_poll.as_ref().unwrap().limits,
        PollLimits::Accounted {
            capacity: 10,
            max_records: 3,
            max_source_bytes: 900,
        }
    );

    let mut h = BoundedHarness::new_with_accounted(
        None,
        Some(accounted_script(2, vec![accounted(Vec::new(), 0, 0, true)])),
    );
    h.enable_accounted(10, 8, 777).unwrap();
    assert!(h.request());
    assert_eq!(h.run_jobs(), 1);
    assert_eq!(
        accounted_allowances(&h),
        vec![(5, 777)],
        "the envelope reserve caps the record quota"
    );
    assert_eq!(h.claim(), Some(false));
    assert!(!h.service.bounded_poll_ready());
}

#[test]
fn each_limited_mode_uses_only_its_own_port() {
    let sources = || {
        (
            Some(script(2, vec![status(vec![event("bounded-only")], true)])),
            Some(accounted_script(
                2,
                vec![accounted(vec![event("accounted-only")], 1, 10, true)],
            )),
        )
    };

    let (bounded_script, accounted_script) = sources();
    let mut accounted = BoundedHarness::new_with_accounted(bounded_script, accounted_script);
    accounted.enable_accounted(4, 2, 100).unwrap();
    assert!(accounted.request());
    assert_eq!(accounted.run_jobs(), 1);
    assert_eq!(accounted.claim(), Some(false));
    assert_eq!(
        payloads(accounted.service.poll_batch.make_contiguous()),
        ["accounted-only"]
    );
    assert_eq!(accounted_allowances(&accounted).len(), 1);
    assert_eq!(bounded_calls(&accounted), Some(0));
    assert_eq!(accounted.legacy_polls.load(Ordering::SeqCst), 0);

    let (bounded_script, accounted_script) = sources();
    let mut bounded = BoundedHarness::new_with_accounted(bounded_script, accounted_script);
    bounded.enable(4).unwrap();
    assert!(bounded.request());
    assert_eq!(bounded.run_jobs(), 1);
    assert_eq!(bounded.claim(), Some(false));
    assert_eq!(
        payloads(bounded.service.poll_batch.make_contiguous()),
        ["bounded-only"]
    );
    assert_eq!(bounded_calls(&bounded), Some(1));
    assert!(accounted_allowances(&bounded).is_empty());
    assert_eq!(bounded.legacy_polls.load(Ordering::SeqCst), 0);
}

#[test]
fn one_receipt_moves_a_full_batch_across_quota_frames_and_maintenance() {
    let all: Vec<AgentEnvelope> = (0..66)
        .map(|index| event(&format!("q{index:02}")))
        .collect();
    let expected = all.clone();
    let mut h = BoundedHarness::new_with_accounted(
        None,
        Some(accounted_script(2, vec![accounted(all, 33, 900, true)])),
    );
    h.enable_accounted(132, 33, 1_000).unwrap();
    assert!(h.request());
    assert_eq!(h.run_jobs(), 1);

    let first = h.drain();
    assert!(first.received_events, "the only receipt owns this batch");
    assert_eq!(first.processed, EVENT_QUOTA);
    assert_eq!(first.deferred, 2);
    assert!(first.needs_frame);
    assert!(h.service.poll_maintenance.is_some());
    assert_eq!(h.claim(), None, "the batch was claimed by the first frame");

    let second = h.drain();
    assert!(!second.received_events);
    assert_eq!(second.processed, 2);
    assert_eq!(second.deferred, 0);
    let events = h.service.take_events();
    assert_eq!(events, expected);
    assert_eq!(
        payloads(&events),
        (0..66)
            .map(|index| format!("q{index:02}"))
            .collect::<Vec<_>>()
    );

    assert!(h.service.poll_maintenance.is_some());
    let maintenance = h.drain();
    assert!(!maintenance.needs_frame, "quiet true drain");
    assert!(h.service.poll_maintenance.is_none());
    assert!(!h.service.bounded_drain_gate());
    assert_eq!(accounted_allowances(&h), vec![(33, 1_000)]);
    assert_eq!(h.legacy_polls.load(Ordering::SeqCst), 0);
    assert!(!h.request());
}

#[test]
fn a_zero_record_undrained_cleanup_continues_and_retirement_proves_a_quiet_drain() {
    let mut h = BoundedHarness::new_with_accounted(
        None,
        Some(accounted_script(
            2,
            vec![
                accounted(Vec::new(), 0, 0, true),
                accounted(Vec::new(), 0, 0, false),
                accounted(Vec::new(), 0, 0, true),
            ],
        )),
    );
    let _id = h.attach("accounted-retirement");
    h.enable_accounted(4, 2, 8).unwrap();
    h.quiet_true_empty();
    assert!(!h.service.bounded_poll_ready());

    h.service.begin_retirement();
    assert!(h.service.bounded_poll_ready());
    assert!(h.service.bounded_drain_gate());
    assert!(!h.service.retirement_ready().unwrap());
    assert!(h.request(), "retiring cleanup may poll accounted work");
    assert_eq!(h.run_jobs(), 1);
    assert_eq!(h.claim(), Some(false));
    assert_eq!(
        h.service.bounded_poll_failure(),
        None,
        "a valid zero-record undrained report is pending, not a failure"
    );
    assert!(h.service.bounded_drain_gate());
    assert!(h.service.poll_maintenance.is_some());
    assert!(!h.service.retirement_ready().unwrap());

    let maintenance = h.drain();
    assert!(maintenance.needs_frame);
    assert_eq!(h.run_jobs(), 0, "maintenance never schedules a job");
    assert!(!h.service.retirement_ready().unwrap());
    let follow_up = h.drain();
    assert!(
        follow_up.poll_scheduled,
        "maintenance permits one more poll"
    );
    assert_eq!(h.run_jobs(), 1);
    assert_eq!(h.claim(), Some(false));
    assert_eq!(h.service.bounded_poll_failure(), None);

    assert!(!h.drain().needs_frame);
    assert!(!h.service.bounded_drain_gate());
    assert!(
        h.service.retirement_ready().unwrap(),
        "the second legal true empty proves a quiet retirement drain"
    );
    assert!(!h.request());
    assert!(h.jobs.lock().unwrap().is_empty());
    assert_eq!(accounted_allowances(&h), vec![(2, 8), (2, 8), (2, 8)]);
}
