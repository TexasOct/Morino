//! Bounded poll ownership: opt-in configuration, quotas, typed refusal,
//! maintenance turns, source-change hooks and drain gates.
//!
//! These tests drive the same public request/claim/drain seam as the legacy
//! controller tests. The local adapter scripts exact bounded status batches and
//! records the quota it observed; workers run on an explicit queue.

use std::{
    collections::VecDeque,
    num::NonZeroUsize,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use octarium_agent_protocol::{
    AccountedPoll, AccountedPollBatch, AgentLaunchRequest, AgentStartError, AgentStartResult,
    BoundedPoll, BoundedPollBatch, ExtensionReply, Receipt, SessionIntent,
};
use octarium_api::{
    BackendError, ErrorCode,
    identity::{RuntimeLease, SessionKey},
};

use super::{
    super::{ProducerResult, StartDelivery},
    *,
};
use crate::{
    domain::SessionId,
    runtime::{EventReadyWake, RuntimeEvent, RuntimeEventKind, RuntimeStatus, RuntimeStopOutcome},
    service::{BoundedPollFailure, DrainResult, RuntimeAdapter},
};

type JobQueue = Arc<Mutex<VecDeque<WorkerJob>>>;

mod accounted;
mod queued_admission;

struct BoundedScript {
    multiplier: usize,
    statuses: VecDeque<BoundedPollBatch>,
    observed_quotas: Vec<usize>,
    status_calls: usize,
}

impl BoundedScript {
    fn new(multiplier: usize, statuses: Vec<BoundedPollBatch>) -> Self {
        Self {
            multiplier,
            statuses: statuses.into(),
            observed_quotas: Vec::new(),
            status_calls: 0,
        }
    }
}

impl BoundedPoll for BoundedScript {
    fn max_envelopes_per_record(&self) -> usize {
        self.multiplier
    }

    fn poll(&mut self, _: usize) -> Vec<RuntimeEvent> {
        panic!("bounded mode must never fall back to the ordinary poll seam")
    }

    fn poll_with_status(&mut self, max_records: usize) -> BoundedPollBatch {
        self.observed_quotas.push(max_records);
        self.status_calls += 1;
        self.statuses
            .pop_front()
            .expect("test script has a bounded status for this poll")
    }
}

struct AccountedScript {
    multiplier: usize,
    batches: VecDeque<AccountedPollBatch>,
    observed_allowances: Vec<(usize, usize)>,
}

impl AccountedScript {
    fn new(multiplier: usize, batches: Vec<AccountedPollBatch>) -> Self {
        Self {
            multiplier,
            batches: batches.into(),
            observed_allowances: Vec::new(),
        }
    }
}

impl AccountedPoll for AccountedScript {
    fn max_envelopes_per_record(&self) -> usize {
        self.multiplier
    }

    fn poll_accounted(
        &mut self,
        max_records: usize,
        max_source_bytes: usize,
    ) -> AccountedPollBatch {
        self.observed_allowances
            .push((max_records, max_source_bytes));
        self.batches
            .pop_front()
            .expect("test script has an accounted batch for this poll")
    }
}

struct BoundedRuntime {
    source: Option<BoundedScript>,
    accounted: Option<AccountedScript>,
    legacy_polls: Arc<AtomicUsize>,
    wake_slot: Arc<Mutex<Option<EventReadyWake>>>,
    sends: usize,
}

impl RuntimeAdapter for BoundedRuntime {
    fn set_event_ready_wake(&mut self, wake: Option<EventReadyWake>) {
        *self.wake_slot.lock().expect("wake slot") = wake;
    }

    fn status(&self, _: &SessionId) -> RuntimeStatus {
        RuntimeStatus::Running { generation: 1 }
    }

    fn start(&mut self, _: AgentLaunchRequest) -> Result<AgentStartResult, AgentStartError> {
        unreachable!("bounded tests attach their deterministic generation directly")
    }

    fn send(
        &mut self,
        _: &SessionId,
        _: SessionIntent,
    ) -> Result<Receipt, crate::runtime::RuntimeCommandError> {
        self.sends += 1;
        Ok(Receipt::new(format!("bounded-receipt-{}", self.sends)))
    }

    fn extension_response_typed(
        &mut self,
        _: &SessionId,
        _: ExtensionReply,
    ) -> Result<(), crate::runtime::RuntimeCommandError> {
        Ok(())
    }

    fn stop(&mut self, session: &SessionId, _: Duration) -> RuntimeStopOutcome {
        RuntimeStopOutcome::NotRunning {
            session_id: session.clone(),
        }
    }

    fn poll(&mut self) -> Vec<RuntimeEvent> {
        self.legacy_polls.fetch_add(1, Ordering::SeqCst);
        Vec::new()
    }

    fn bounded_poll(&mut self) -> Option<&mut dyn BoundedPoll> {
        self.source
            .as_mut()
            .map(|source| source as &mut dyn BoundedPoll)
    }

    fn accounted_poll(&mut self) -> Option<&mut dyn AccountedPoll> {
        self.accounted
            .as_mut()
            .map(|source| source as &mut dyn AccountedPoll)
    }
}

struct BoundedHarness {
    service: RuntimeService<BoundedRuntime>,
    jobs: JobQueue,
    legacy_polls: Arc<AtomicUsize>,
    wake_slot: Arc<Mutex<Option<EventReadyWake>>>,
    _root: tempfile::TempDir,
}

impl BoundedHarness {
    fn new(script: Option<BoundedScript>) -> Self {
        Self::new_with_accounted(script, None)
    }

    fn new_with_accounted(
        script: Option<BoundedScript>,
        accounted: Option<AccountedScript>,
    ) -> Self {
        let jobs: JobQueue = Arc::new(Mutex::new(VecDeque::new()));
        let legacy_polls = Arc::new(AtomicUsize::new(0));
        let wake_slot = Arc::new(Mutex::new(None));
        let root = tempfile::tempdir().expect("session root");
        let runtime = BoundedRuntime {
            source: script,
            accounted,
            legacy_polls: Arc::clone(&legacy_polls),
            wake_slot: Arc::clone(&wake_slot),
            sends: 0,
        };
        Self {
            service: RuntimeService::with_runtime(
                service_id(),
                runtime,
                WorkerSpawner::queued(Arc::clone(&jobs)),
                root.path().to_path_buf(),
            ),
            jobs,
            legacy_polls,
            wake_slot,
            _root: root,
        }
    }

    fn open(&mut self, id: &str) {
        self.service.open(workspace_key(), summary(id)).unwrap();
    }

    /// Opens and attaches the deterministic generation served by the local
    /// adapter. No start worker is scheduled: bounded tests own poll timing.
    fn attach(&mut self, id: &str) -> SessionId {
        self.open(id);
        let id = SessionId::new(id);
        self.service
            .sessions
            .get_mut(&id)
            .expect("opened")
            .generation = Some(1);
        id
    }

    fn enable(&mut self, capacity: usize) -> Result<(), BackendError> {
        self.service
            .enable_bounded_poll(NonZeroUsize::new(capacity).unwrap())
    }

    fn enable_accounted(
        &mut self,
        capacity: usize,
        max_records: usize,
        max_source_bytes: usize,
    ) -> Result<(), BackendError> {
        self.service.enable_accounted_poll(
            NonZeroUsize::new(capacity).unwrap(),
            NonZeroUsize::new(max_records).unwrap(),
            NonZeroUsize::new(max_source_bytes).unwrap(),
        )
    }

    fn request(&mut self) -> bool {
        self.service.request_poll()
    }

    fn run_jobs(&mut self) -> usize {
        let mut count = 0;
        while let Some(job) = self.jobs.lock().expect("worker queue").pop_front() {
            job();
            count += 1;
        }
        count
    }

    fn claim(&mut self) -> Option<bool> {
        self.service.receive_poll_batch()
    }

    fn drain(&mut self) -> DrainResult {
        self.service.drain(Duration::from_millis(20))
    }

    fn trigger_wake(&self) {
        let wake = self
            .wake_slot
            .lock()
            .expect("wake slot")
            .clone()
            .expect("installed event wake");
        wake();
    }

    fn quiet_true_empty(&mut self) {
        assert!(self.request());
        assert_eq!(self.run_jobs(), 1);
        assert_eq!(self.claim(), Some(false));
        assert!(!self.service.bounded_poll_ready());
        let drained = self.drain();
        assert!(!drained.needs_frame);
    }
}

fn script(multiplier: usize, statuses: Vec<BoundedPollBatch>) -> BoundedScript {
    BoundedScript::new(multiplier, statuses)
}

fn status(envelopes: Vec<RuntimeEvent>, drained: bool) -> BoundedPollBatch {
    BoundedPollBatch { envelopes, drained }
}

fn accounted_script(multiplier: usize, batches: Vec<AccountedPollBatch>) -> AccountedScript {
    AccountedScript::new(multiplier, batches)
}

fn accounted(
    envelopes: Vec<RuntimeEvent>,
    examined_records: usize,
    examined_source_bytes: usize,
    drained: bool,
) -> AccountedPollBatch {
    accounted_with_refused_head(
        envelopes,
        examined_records,
        examined_source_bytes,
        drained,
        None,
    )
}

fn accounted_with_refused_head(
    envelopes: Vec<RuntimeEvent>,
    examined_records: usize,
    examined_source_bytes: usize,
    drained: bool,
    refused_head_source_bytes: Option<usize>,
) -> AccountedPollBatch {
    AccountedPollBatch {
        envelopes,
        examined_records,
        examined_source_bytes,
        drained,
        contract_violation: false,
        refused_head_source_bytes,
    }
}

fn marked(
    envelopes: Vec<RuntimeEvent>,
    examined_records: usize,
    examined_source_bytes: usize,
    drained: bool,
) -> AccountedPollBatch {
    AccountedPollBatch {
        contract_violation: true,
        ..accounted(envelopes, examined_records, examined_source_bytes, drained)
    }
}

fn event(tag: &str) -> RuntimeEvent {
    RuntimeEvent {
        observation: octarium_agent_protocol::AgentObservation::synthetic(),
        session_id: SessionId::new("bounded-session"),
        generation: 1,
        kind: RuntimeEventKind::Unknown {
            origin: tag.to_owned(),
            raw: serde_json::json!({ "tag": tag }),
        },
    }
}

fn payloads(events: &[RuntimeEvent]) -> Vec<String> {
    events
        .iter()
        .map(|event| match &event.kind {
            RuntimeEventKind::Unknown { origin, .. } => origin.clone(),
            other => panic!("expected synthetic payload, got {other:?}"),
        })
        .collect()
}

fn failure(h: &mut BoundedHarness) -> BoundedPollFailure {
    h.service
        .bounded_poll_failure()
        .cloned()
        .expect("typed failure recorded")
}

fn bounded_state(h: &BoundedHarness) -> Option<(usize, bool, Option<BoundedPollFailure>)> {
    h.service.bounded_poll.as_ref().map(|state| {
        (
            state.limits.capacity(),
            state.unresolved,
            state.failure.clone(),
        )
    })
}

/// Delivers a real start outcome through the same child-private channel the
/// start worker uses, then claims it through the public lifecycle path.
fn deliver_start_ack(
    h: &mut BoundedHarness,
    id: &SessionId,
    token: u64,
    result: Result<AgentStartResult, String>,
) {
    let mut producer = h.service.producer().expect("lifecycle producer token");
    h.service
        .start_tx
        .send(ProducerResult {
            id: producer.id,
            value: StartDelivery {
                phase: "adoption",
                reason: "test",
                exit_reason: None,
                outcome: StartOutcome {
                    session_id: id.clone(),
                    token,
                    result,
                },
            },
        })
        .expect("start delivery channel");
    producer.submitted = true;
    drop(producer);
    assert!(h.service.receive_lifecycle(Duration::from_millis(20)));
}

fn snapshot(h: &BoundedHarness) -> (bool, bool, usize, usize, Option<u64>, u64, u64, bool) {
    (
        h.service.bounded_poll.is_none(),
        h.service.poll_in_flight,
        h.service.poll_batch.len(),
        h.service.events.len(),
        h.service.poll_maintenance,
        h.service.drained_event_epoch,
        h.service.event_wake_epoch.load(Ordering::SeqCst),
        h.service.retiring,
    )
}

fn assert_gates_blocked(h: &mut BoundedHarness, id: &SessionId) {
    let lease = h.service.lease(id).expect("attached generation");
    let now = Instant::now();
    h.service.sessions.get_mut(id).unwrap().host.idle_since = Some(now - Duration::from_secs(30));
    assert!(
        h.service
            .try_release_settled(&lease, now, Duration::from_secs(1))
            .expect("valid lease")
            .is_none(),
        "idle release must be deferred"
    );
    assert!(
        !h.service.retirement_ready().expect("accounting"),
        "retirement must be deferred"
    );
    assert!(
        h.service.queue_drain_accounting_guard().is_none(),
        "consumer drain must be deferred"
    );
}

#[test]
fn legacy_default_is_unchanged_and_every_rejected_configuration_is_inert() {
    let mut h = BoundedHarness::new(Some(script(
        2,
        vec![status(Vec::new(), true), status(Vec::new(), true)],
    )));
    h.open("legacy-default");
    assert_eq!(
        h.service.bounded_poll_failure(),
        None,
        "mode starts disabled"
    );
    assert!(h.request());
    assert_eq!(h.run_jobs(), 1);
    assert_eq!(h.legacy_polls.load(Ordering::SeqCst), 1);
    assert_eq!(
        h.service
            .runtime_for_test()
            .lock()
            .unwrap()
            .source
            .as_ref()
            .map(|source| source.status_calls),
        Some(0)
    );

    // Every refusal leaves the disabled mode and all ownership fields exactly
    // where they were.
    type RefusalSetup = Box<dyn Fn(&mut BoundedHarness)>;
    let cases: Vec<RefusalSetup> = vec![
        Box::new(|h| h.service.poll_in_flight = true),
        Box::new(|h| {
            h.service.poll_batch.push_back(event("retained"));
        }),
        Box::new(|h| {
            h.service.events.push_back(event("queued"));
        }),
        Box::new(|h| h.service.poll_maintenance = Some(7)),
        Box::new(|h| h.service.producers.lock().unwrap().broken = true),
        Box::new(|h| h.service.begin_retirement()),
    ];
    for mutate in cases {
        let mut h = BoundedHarness::new(Some(script(2, Vec::new())));
        mutate(&mut h);
        let expected = snapshot(&h);
        let error = h.enable(5).expect_err("configuration refused");
        assert!(
            matches!(
                error.code,
                ErrorCode::Busy | ErrorCode::WorkerFailed | ErrorCode::Stopping
            ),
            "{error:?}"
        );
        assert_eq!(snapshot(&h), expected, "refusal changed state");
        assert!(expected.0);
    }

    let mut h = BoundedHarness::new(Some(script(2, Vec::new())));
    let producer = h.service.producer().expect("producer token");
    let before = snapshot(&h);
    assert_eq!(h.enable(5).unwrap_err().code, ErrorCode::Busy);
    assert_eq!(snapshot(&h), before);
    drop(producer);
}

#[test]
fn enabling_is_not_a_runtime_action_and_multiplier_sets_the_observed_quota() {
    let mut h = BoundedHarness::new(Some(script(
        2,
        vec![status(vec![event("a"), event("b")], false)],
    )));
    h.enable(5).expect("enabled");
    assert_eq!(h.legacy_polls.load(Ordering::SeqCst), 0);
    assert_eq!(
        h.service
            .runtime_for_test()
            .lock()
            .unwrap()
            .source
            .as_ref()
            .map(|source| source.status_calls),
        Some(0)
    );
    assert!(h.jobs.lock().unwrap().is_empty());

    assert!(h.request());
    assert_eq!(h.run_jobs(), 1);
    {
        let runtime = h.service.runtime_for_test().lock().unwrap();
        let source = runtime.source.as_ref().unwrap();
        assert_eq!(source.observed_quotas, vec![2]);
    }
    assert_eq!(h.legacy_polls.load(Ordering::SeqCst), 0);
    assert_eq!(h.claim(), Some(false));
    assert_eq!(payloads(h.service.poll_batch.make_contiguous()), ["a", "b"]);
    assert!(!h.request(), "retained output owns the next slot");
    let moved_batch = h.drain();
    assert_eq!(moved_batch.deferred, 0);
    assert_eq!(moved_batch.processed, 2);
    let moved = h.service.take_events();
    assert_eq!(payloads(&moved), ["a", "b"]);
    let maintenance = h.drain();
    assert!(
        maintenance.needs_frame,
        "unresolved source needs a follow-up"
    );
    assert_eq!(h.run_jobs(), 0, "maintenance never schedules a job");
}

#[test]
fn non_positive_or_oversized_multiplier_is_a_typed_refusal_and_zero_legacy_calls() {
    for multiplier in [0, 6] {
        let mut h = BoundedHarness::new(Some(script(multiplier, Vec::new())));
        h.enable(5).unwrap();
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
        assert!(h.service.poll_batch.is_empty());
        assert_eq!(h.service.drained_event_epoch, 0);
        assert_eq!(h.legacy_polls.load(Ordering::SeqCst), 0);
        assert!(
            !h.request(),
            "typed failure stops automatic and explicit polls"
        );
        assert!(!h.drain().needs_frame);
        assert!(!h.drain().needs_frame, "failure alone is not perpetual");
        assert!(h.jobs.lock().unwrap().is_empty());
    }
}

#[test]
fn unsupported_and_poisoned_results_are_typed_and_re_enable_retries() {
    let mut h = BoundedHarness::new(None);
    h.enable(5).unwrap();
    assert!(h.request());
    assert_eq!(h.run_jobs(), 1);
    assert!(h.claim().is_some());
    assert_eq!(failure(&mut h), BoundedPollFailure::Unsupported);
    assert_eq!(h.service.drained_event_epoch, 0);
    assert_eq!(h.legacy_polls.load(Ordering::SeqCst), 0);
    assert!(!h.request());
    assert!(!h.drain().needs_frame);
    assert!(!h.drain().needs_frame);
    assert!(h.jobs.lock().unwrap().is_empty());
    h.enable(5).expect("explicit re-enable retries the refusal");
    assert_eq!(h.service.bounded_poll_failure(), None);
    assert!(h.request(), "re-enabled mode polls again");

    let mut h = BoundedHarness::new(Some(script(2, Vec::new())));
    h.enable(5).unwrap();
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = h.service.runtime_for_test().lock().unwrap();
        panic!("poison the bounded runtime");
    }));
    assert!(h.request());
    assert_eq!(h.run_jobs(), 1);
    assert!(h.claim().is_some());
    assert_eq!(failure(&mut h), BoundedPollFailure::RuntimePoisoned);
    assert!(
        h.service
            .enable_bounded_poll(NonZeroUsize::new(5).unwrap())
            .is_err()
    );
    assert_eq!(h.service.drained_event_epoch, 0);
}

#[test]
fn an_empty_false_drain_stays_unresolved_and_a_valid_tail_polls_after_maintenance() {
    let mut h = BoundedHarness::new(Some(script(
        2,
        vec![
            status(Vec::new(), false),
            status(vec![event("tail-a"), event("tail-b")], true),
        ],
    )));
    h.enable(4).unwrap();
    assert!(h.request());
    assert_eq!(h.run_jobs(), 1);
    assert_eq!(h.claim(), Some(false));
    assert!(h.service.bounded_poll_ready());
    assert!(h.service.poll_batch.is_empty());
    assert_eq!(h.service.drained_event_epoch, 0);

    let maintenance = h.drain();
    assert!(maintenance.needs_frame);
    assert_eq!(h.run_jobs(), 0, "maintenance never starts the next poll");
    let follow_up = h.drain();
    assert!(follow_up.poll_scheduled);
    assert_eq!(h.run_jobs(), 1);
    assert_eq!(h.claim(), Some(false));
    assert!(!h.service.bounded_poll_ready());
    assert_eq!(
        payloads(h.service.poll_batch.make_contiguous()),
        ["tail-a", "tail-b"]
    );
    let moved_batch = h.drain();
    assert_eq!(moved_batch.processed, 2);
    let moved = h.service.take_events();
    assert_eq!(payloads(&moved), ["tail-a", "tail-b"]);
    assert!(!h.drain().needs_frame);
    assert!(!h.request());
}

#[test]
fn a_newer_wake_survives_a_true_drain_and_waits_for_maintenance() {
    let mut h = BoundedHarness::new(Some(script(
        2,
        vec![status(vec![event("first")], true), status(Vec::new(), true)],
    )));
    h.service.set_worker_wake(Arc::new(|| {}));
    h.enable(4).unwrap();
    assert!(h.request());
    assert_eq!(h.run_jobs(), 1);
    h.trigger_wake();
    let epoch = h.service.event_wake_epoch.load(Ordering::SeqCst);
    assert_eq!(epoch, 1);
    assert_eq!(h.claim(), Some(true));
    assert!(h.service.bounded_poll_ready());
    assert_eq!(
        h.service.drained_event_epoch, 0,
        "polled epoch, not newer wake"
    );
    assert_ne!(
        h.service.event_wake_epoch.load(Ordering::SeqCst),
        h.service.drained_event_epoch
    );

    let moved_batch = h.drain();
    assert_eq!(moved_batch.processed, 1);
    let moved = h.service.take_events();
    assert_eq!(payloads(&moved), ["first"]);
    assert_eq!(h.service.event_wake_epoch.load(Ordering::SeqCst), epoch);
    let maintenance = h.drain();
    assert!(maintenance.needs_frame);
    assert_eq!(h.run_jobs(), 0);
    let follow_up = h.drain();
    assert!(follow_up.poll_scheduled);
    assert_eq!(h.run_jobs(), 1);
    assert_eq!(h.claim(), Some(false));
    assert!(!h.service.bounded_poll_ready());
    assert_eq!(h.service.drained_event_epoch, 1);
    assert!(!h.drain().needs_frame);
    assert!(h.jobs.lock().unwrap().is_empty());
}

#[test]
fn a_direct_request_cannot_skip_the_bounded_maintenance_turn() {
    for drained in [true, false] {
        let mut h = BoundedHarness::new(Some(script(
            2,
            vec![status(Vec::new(), drained), status(Vec::new(), true)],
        )));
        h.service.set_worker_wake(Arc::new(|| {}));
        h.enable(4).unwrap();
        assert!(h.request());
        assert_eq!(h.run_jobs(), 1);
        h.trigger_wake();
        assert_eq!(h.claim(), Some(true), "the wake outruns the claim");
        assert!(h.service.poll_maintenance.is_some());
        assert!(
            !h.request(),
            "the finished producer still owns the maintenance turn"
        );
        assert!(h.jobs.lock().unwrap().is_empty());

        let maintenance = h.drain();
        assert!(maintenance.needs_frame);
        assert_eq!(h.run_jobs(), 0, "maintenance never schedules a job");
        assert!(
            h.request(),
            "after maintenance an explicit request may own the next turn"
        );
        assert_eq!(h.run_jobs(), 1);
        assert_eq!(h.claim(), Some(false));
        assert!(!h.service.bounded_poll_ready());
        assert!(!h.drain().needs_frame);
        assert!(h.jobs.lock().unwrap().is_empty());
    }
}

#[test]
fn readiness_marked_before_claim_survives_the_older_true_result() {
    let mut h = BoundedHarness::new(Some(script(
        2,
        vec![status(Vec::new(), true), status(Vec::new(), true)],
    )));
    let id = h.attach("extension-in-flight");
    h.enable(4).unwrap();
    let lease = h.service.lease(&id).expect("attached generation");
    assert!(h.request());
    assert_eq!(h.run_jobs(), 1);
    h.service
        .deliver_extension_response(
            &lease,
            typed_extension_reply().into(),
            Some(Instant::now() + Duration::from_secs(30)),
        )
        .unwrap();
    assert!(h.service.sessions[&id].host.pending.is_empty());
    assert_eq!(h.claim(), Some(false));
    assert!(h.service.bounded_poll_ready());
    assert_gates_blocked(&mut h, &id);
    assert!(!h.request(), "maintenance still owns the next turn");

    let maintenance = h.drain();
    assert!(maintenance.needs_frame);
    assert_eq!(h.run_jobs(), 0);
    assert!(h.service.bounded_poll_ready(), "readiness must survive");
    let follow_up = h.drain();
    assert!(follow_up.poll_scheduled);
    assert_eq!(h.run_jobs(), 1);
    assert_eq!(h.claim(), Some(false));
    assert!(!h.service.bounded_poll_ready());
    assert!(!h.drain().needs_frame);
}

#[test]
fn retirement_marked_before_claim_still_owes_a_cleanup_poll() {
    let mut h = BoundedHarness::new(Some(script(
        2,
        vec![status(Vec::new(), true), status(Vec::new(), true)],
    )));
    h.attach("retirement-in-flight");
    h.enable(4).unwrap();
    assert!(h.request());
    assert_eq!(h.run_jobs(), 1);
    h.service.begin_retirement();
    assert_eq!(h.claim(), Some(false));
    assert!(h.service.bounded_poll_ready());
    assert!(h.service.bounded_drain_gate());
    assert!(!h.service.retirement_ready().unwrap());
    assert!(!h.request(), "the cleanup turn starts with maintenance");

    let maintenance = h.drain();
    assert!(maintenance.needs_frame);
    assert_eq!(h.run_jobs(), 0);
    assert!(!h.service.retirement_ready().unwrap(), "cleanup still owed");
    let cleanup = h.drain();
    assert!(cleanup.poll_scheduled);
    assert_eq!(h.run_jobs(), 1);
    assert_eq!(h.claim(), Some(false));
    assert!(!h.drain().needs_frame);
    assert!(!h.service.bounded_drain_gate());
    assert!(h.service.retirement_ready().unwrap());
}

#[test]
fn overproduction_retains_every_original_envelope_and_never_accepts_its_drain() {
    let all = vec![
        event("p0"),
        event("p1"),
        event("p2"),
        event("p3"),
        event("p4"),
    ];
    let expected = all.clone();
    let mut h = BoundedHarness::new(Some(script(2, vec![status(all, true)])));
    h.enable(5).unwrap();
    assert!(h.request());
    assert_eq!(h.run_jobs(), 1);
    assert!(h.claim().is_some());
    assert_eq!(
        failure(&mut h),
        BoundedPollFailure::Overproduced {
            reserved: 4,
            actual: 5,
        }
    );
    assert_eq!(
        payloads(h.service.poll_batch.make_contiguous()),
        ["p0", "p1", "p2", "p3", "p4"]
    );
    assert_eq!(h.service.drained_event_epoch, 0, "drained verdict rejected");
    assert!(
        !h.service.bounded_poll_ready(),
        "failure does not authorize polls"
    );
    assert!(h.service.bounded_drain_gate());
    assert!(!h.request());
    assert!(h.enable(5).is_err(), "retained batch blocks re-enable");
    let moved_batch = h.drain();
    assert_eq!(moved_batch.processed, 5);
    assert!(h.enable(5).is_err(), "queued output still blocks re-enable");
    let moved = h.service.take_events();
    assert_eq!(
        moved, expected,
        "retained output is the original envelope stream"
    );
    assert_eq!(payloads(&moved), ["p0", "p1", "p2", "p3", "p4"]);
    h.drain();
    h.enable(5)
        .expect("re-enable after output and maintenance consumed");
    assert_eq!(h.service.bounded_poll_failure(), None);
    assert!(h.request(), "re-enable starts an unresolved discovery poll");
}

#[test]
fn partial_and_failed_modes_hold_the_idle_retirement_and_consumer_gates() {
    let mut h = BoundedHarness::new(Some(script(2, vec![status(Vec::new(), false)])));
    let id = h.attach("gated-partial");
    h.enable(4).unwrap();
    assert!(h.request());
    assert_eq!(h.run_jobs(), 1);
    assert_eq!(h.claim(), Some(false));
    assert!(h.service.bounded_poll_ready());
    assert_gates_blocked(&mut h, &id);
    let _ = h.drain();
    assert!(h.service.bounded_drain_gate(), "unresolved holds the gate");
    assert!(!h.drain().needs_frame);

    let mut h = BoundedHarness::new(None);
    let id = h.attach("gated-failed");
    h.enable(4).unwrap();
    assert!(h.request());
    assert_eq!(h.run_jobs(), 1);
    assert!(h.claim().is_some());
    assert_eq!(failure(&mut h), BoundedPollFailure::Unsupported);
    assert_gates_blocked(&mut h, &id);
    assert!(!h.service.receive_lifecycle(Duration::from_millis(1)));
    h.drain();
    assert!(h.service.bounded_drain_gate(), "failure holds the gate");
    assert!(!h.drain().needs_frame);
}

#[test]
fn pending_extension_and_outcome_hooks_reactivate_a_quiet_bounded_source() {
    let statuses = vec![
        status(Vec::new(), true),
        status(Vec::new(), true),
        status(Vec::new(), true),
        status(Vec::new(), true),
        status(Vec::new(), true),
        status(Vec::new(), true),
    ];
    let mut h = BoundedHarness::new(Some(script(2, statuses)));
    let id = h.attach("reactivation");
    h.enable(4).unwrap();
    h.quiet_true_empty();

    h.service
        .send_command(
            &id,
            crate::pi::agent::commands::intent_from_command(
                serde_json::json!({"type":"get_state"}),
            )
            .unwrap(),
        )
        .unwrap();
    assert!(!h.service.sessions[&id].host.pending.is_empty());
    assert!(h.drain().poll_scheduled || h.service.poll_in_flight);
    assert_eq!(h.run_jobs(), 1);
    assert!(h.claim().is_some());
    h.service
        .sessions
        .get_mut(&id)
        .unwrap()
        .host
        .pending
        .clear();
    assert!(!h.drain().needs_frame);
    assert!(!h.request());

    let lease = h.service.lease(&id).unwrap();
    h.service
        .deliver_extension_response(
            &lease,
            typed_extension_reply().into(),
            Some(Instant::now() + Duration::from_secs(30)),
        )
        .unwrap();
    assert!(h.request());
    assert_eq!(h.run_jobs(), 1);
    assert!(h.claim().is_some());
    assert!(!h.drain().needs_frame);

    let expired = Instant::now() - Duration::from_secs(1);
    assert_eq!(
        h.service
            .deliver_extension_response(&lease, typed_extension_reply().into(), Some(expired))
            .unwrap_err()
            .code,
        ErrorCode::DeadlineExceeded
    );
    assert!(!h.service.bounded_poll_ready());
    assert!(!h.request(), "failed delivery does not activate");
    let stale = RuntimeLease {
        generation: lease.generation + 1,
        ..lease.clone()
    };
    assert!(
        h.service
            .deliver_extension_response(
                &stale,
                typed_extension_reply().into(),
                Some(Instant::now() + Duration::from_secs(30)),
            )
            .is_err()
    );
    assert!(!h.request(), "stale lease does not activate");

    h.service.apply_start_outcome(StartOutcome {
        session_id: id.clone(),
        token: 99,
        result: Err("late failure".into()),
    });
    assert!(h.request());
    assert_eq!(h.run_jobs(), 1);
    assert!(h.claim().is_some());
    assert!(!h.drain().needs_frame);

    assert!(
        !h.service
            .apply_stop_outcome(RuntimeStopOutcome::NotRunning {
                session_id: id.clone(),
            })
    );
    assert!(h.request());
    assert_eq!(h.run_jobs(), 1);
    assert!(h.claim().is_some());
    assert!(!h.drain().needs_frame);
}

#[test]
fn retirement_marks_ready_and_needs_one_cleanup_poll_before_ready_proof() {
    let mut h = BoundedHarness::new(Some(script(
        2,
        vec![status(Vec::new(), true), status(Vec::new(), true)],
    )));
    let id = h.attach("retirement-cleanup");
    h.enable(4).unwrap();
    h.quiet_true_empty();
    assert!(!h.service.bounded_poll_ready());

    h.service.begin_retirement();
    assert!(h.service.bounded_poll_ready());
    assert!(h.service.bounded_drain_gate());
    assert!(!h.service.retirement_ready().unwrap());
    assert!(h.request(), "retiring cleanup may poll bounded work");
    assert_eq!(h.run_jobs(), 1);
    assert!(h.claim().is_some());
    assert!(!h.drain().needs_frame);
    assert!(!h.service.bounded_drain_gate());
    assert!(
        h.service.retirement_ready().unwrap(),
        "quiet true drain, maintenance consumed and no receipts left"
    );
    assert!(!h.request());
    assert!(h.jobs.lock().unwrap().is_empty());
    assert!(h.service.lease(&id).is_some());

    // A session-level receipt seam remains usable while the bounded gate is
    // closed; this is not a claim that the failed source was overridden.
    let _ = SessionKey {
        workspace: workspace_key(),
        session: id,
    };
}

#[test]
fn bounded_failure_is_observable_without_destroying_the_legacy_path() {
    let mut h = BoundedHarness::new(None);
    h.enable(1).unwrap();
    assert!(h.request());
    h.run_jobs();
    h.claim();
    assert_eq!(
        h.service.bounded_poll_failure(),
        Some(&BoundedPollFailure::Unsupported)
    );
    assert_eq!(
        h.service.bounded_poll.as_ref().unwrap().limits.capacity(),
        1
    );
    assert!(h.service.bounded_poll.as_ref().unwrap().unresolved);
}

#[test]
fn lifecycle_acknowledgements_apply_while_a_failed_source_keeps_the_gate() {
    let mut h = BoundedHarness::new(None);
    h.attach("failed-source");
    h.enable(4).unwrap();
    assert!(h.request());
    assert_eq!(h.run_jobs(), 1);
    assert!(h.claim().is_some());
    assert_eq!(failure(&mut h), BoundedPollFailure::Unsupported);
    assert_eq!(h.legacy_polls.load(Ordering::SeqCst), 0);

    h.open("lifecycle-ack");
    let ack = SessionId::new("lifecycle-ack");
    h.service.sessions.get_mut(&ack).unwrap().host.start_token = Some(41);
    deliver_start_ack(&mut h, &ack, 41, Err("late failure".to_owned()));
    assert_eq!(
        h.service.sessions[&ack].host.start_token, None,
        "a matching start acknowledgement is still applied"
    );
    assert_eq!(
        h.service.last_feedback(&ack),
        Some(&ExecutionFeedback::StartFailed("late failure".to_owned()))
    );
    assert_eq!(failure(&mut h), BoundedPollFailure::Unsupported);
    assert!(!h.service.bounded_poll_ready());
    assert!(!h.request());
    assert_eq!(h.run_jobs(), 0);
    assert!(h.jobs.lock().unwrap().is_empty());
    let maintenance = h.drain();
    assert!(!maintenance.needs_frame);
    assert_eq!(h.service.queued_events(), 0);
    assert_eq!(h.legacy_polls.load(Ordering::SeqCst), 0);

    let expected = vec![
        event("kept-0"),
        event("kept-1"),
        event("kept-2"),
        event("kept-3"),
        event("kept-4"),
    ];
    let mut h = BoundedHarness::new(Some(script(2, vec![status(expected.clone(), true)])));
    h.attach("failed-with-output");
    h.enable(5).unwrap();
    assert!(h.request());
    assert_eq!(h.run_jobs(), 1);
    assert!(h.claim().is_some());
    assert_eq!(
        failure(&mut h),
        BoundedPollFailure::Overproduced {
            reserved: 4,
            actual: 5,
        }
    );
    h.open("lifecycle-ack-output");
    let ack = SessionId::new("lifecycle-ack-output");
    h.service.sessions.get_mut(&ack).unwrap().host.start_token = Some(42);
    deliver_start_ack(
        &mut h,
        &ack,
        42,
        Err("failed while retaining output".to_owned()),
    );
    assert_eq!(h.service.sessions[&ack].host.start_token, None);
    assert_eq!(
        h.service.last_feedback(&ack),
        Some(&ExecutionFeedback::StartFailed(
            "failed while retaining output".to_owned()
        ))
    );
    assert_eq!(
        failure(&mut h),
        BoundedPollFailure::Overproduced {
            reserved: 4,
            actual: 5,
        }
    );
    assert!(!h.service.bounded_poll_ready());
    assert!(!h.request());
    assert_eq!(h.run_jobs(), 0);
    assert_eq!(h.drain().processed, 5);
    assert_eq!(
        h.service.take_events(),
        expected,
        "acknowledgement lost no event"
    );
    assert_eq!(h.legacy_polls.load(Ordering::SeqCst), 0);
    assert!(h.jobs.lock().unwrap().is_empty());
}

#[test]
fn enabled_configuration_refusals_leave_capacity_readiness_and_failure_unchanged() {
    let mut h = BoundedHarness::new(Some(script(2, vec![status(Vec::new(), true)])));
    h.enable(5).unwrap();
    assert!(h.request());
    assert_eq!(h.run_jobs(), 1);
    assert_eq!(h.claim(), Some(false));
    let quiet = bounded_state(&h);
    assert_eq!(quiet, Some((5, false, None)));
    assert_eq!(h.enable(9).unwrap_err().code, ErrorCode::Busy);
    assert_eq!(bounded_state(&h), quiet);
    h.drain();

    let producer = h.service.producer().expect("unclaimed producer");
    let before = bounded_state(&h);
    assert_eq!(h.enable(9).unwrap_err().code, ErrorCode::Busy);
    assert_eq!(
        bounded_state(&h),
        before,
        "unclaimed producer blocks config"
    );
    drop(producer);

    let mut h = BoundedHarness::new(None);
    h.enable(3).unwrap();
    let unresolved = bounded_state(&h);
    assert_eq!(unresolved, Some((3, true, None)));
    h.service.event_wake_exhausted.store(true, Ordering::SeqCst);
    assert_eq!(h.enable(4).unwrap_err().code, ErrorCode::WorkerFailed);
    assert_eq!(bounded_state(&h), unresolved);
    h.service
        .event_wake_exhausted
        .store(false, Ordering::SeqCst);
    assert!(h.request());
    assert_eq!(h.run_jobs(), 1);
    assert!(h.claim().is_some());
    assert_eq!(failure(&mut h), BoundedPollFailure::Unsupported);
    h.drain();
    let failed = bounded_state(&h);
    assert_eq!(
        failed,
        Some((3, true, Some(BoundedPollFailure::Unsupported)))
    );
    h.service.event_wake_exhausted.store(true, Ordering::SeqCst);
    assert_eq!(h.enable(4).unwrap_err().code, ErrorCode::WorkerFailed);
    assert_eq!(
        bounded_state(&h),
        failed,
        "changing config clears no failure"
    );
}
