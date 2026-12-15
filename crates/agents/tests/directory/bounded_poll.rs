//! Bounded and accounted forwarding across lazily started child hosts.
//!
//! Every child is a deterministic in-memory queue. Child record groups are
//! atomic, so quota accounting can be asserted exactly without a provider.
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use octarium_agent_protocol::{
    AccountedPoll, AccountedPollBatch, AgentCapabilities, AgentCatalog, AgentCatalogError,
    AgentEnvelope, AgentEvent, AgentFactory, AgentIdentity, AgentKey, AgentLaunchRequest,
    AgentProfile, AgentRegistration, AgentRuntimeHost, AgentStartError, AgentStartResult,
    AgentStatus, AgentStopOutcome, BoundedPoll, BoundedPollBatch, CapturedHistory, ExtensionReply,
    ModelCatalog, NativeSessionIdentity, NativeSessionRef, ObservationOrigin, Receipt,
    SavedOpening, SavedSession, SessionIntent, observation::ObservationProducer,
};
use octarium_domain::SessionId;

use octarium_agents::AgentDirectory;

use crate::test_support::{Fixture, fixture};

#[derive(Clone)]
struct Record {
    envelopes: Vec<AgentEnvelope>,
    charge: usize,
}

/// Scripted deviation for one child accounted poll. `None` fields use the
/// deterministic queue result.
#[derive(Default)]
struct AccountedReply {
    drained: Option<bool>,
    examined_source_bytes: Option<usize>,
    contract_violation: bool,
}

#[derive(Default)]
struct Trace {
    factories: AtomicUsize,
    bounded: Mutex<Vec<(String, usize)>>,
    accounted: Mutex<Vec<(String, usize, usize)>>,
    statuses: Mutex<VecDeque<bool>>,
    ordinary: Mutex<Vec<String>>,
    accounted_unsupported: Mutex<HashSet<&'static str>>,
    accounted_multipliers: Mutex<HashMap<&'static str, usize>>,
    accounted_replies: Mutex<HashMap<&'static str, VecDeque<AccountedReply>>>,
}

#[derive(Clone)]
struct FakeAgent {
    key: &'static str,
    supported: bool,
    multiplier: usize,
    records: Vec<Record>,
    trace: Arc<Trace>,
}

impl AgentProfile for FakeAgent {
    fn identity(&self) -> AgentIdentity {
        AgentIdentity {
            key: AgentKey::new(self.key),
            display_name: self.key.into(),
            version: Default::default(),
        }
    }

    fn capabilities(&self) -> AgentCapabilities {
        AgentCapabilities::none()
    }
}

impl AgentFactory for FakeAgent {
    fn host(&self) -> Box<dyn AgentRuntimeHost> {
        self.trace.factories.fetch_add(1, Ordering::SeqCst);
        Box::new(ScriptedHost {
            key: self.key,
            supported: self.supported,
            multiplier: self.multiplier,
            records: self.records.iter().cloned().collect(),
            trace: self.trace.clone(),
        })
    }
}

impl AgentCatalog for FakeAgent {
    fn storage_root(&self, workspace: &Path) -> Result<PathBuf, AgentCatalogError> {
        Ok(workspace.join(self.key))
    }

    fn saved_sessions(&self, _: &Path, _: &Path) -> Result<Vec<SavedSession>, AgentCatalogError> {
        Ok(Vec::new())
    }

    fn open_saved(
        &self,
        _: &Path,
        _: &SessionId,
        _: &NativeSessionRef,
    ) -> Result<SavedOpening, AgentCatalogError> {
        Err(AgentCatalogError::Unsupported)
    }

    fn model_catalog(&self, _: &Path) -> Result<ModelCatalog, AgentCatalogError> {
        Ok(ModelCatalog::default())
    }

    fn read_captured(
        &self,
        _: &Path,
        _: &SessionId,
        _: &NativeSessionRef,
        _: &[u8],
    ) -> Result<CapturedHistory, AgentCatalogError> {
        Err(AgentCatalogError::Unsupported)
    }
}

struct ScriptedHost {
    key: &'static str,
    supported: bool,
    multiplier: usize,
    records: VecDeque<Record>,
    trace: Arc<Trace>,
}

impl AgentRuntimeHost for ScriptedHost {
    fn status(&self, _: &SessionId) -> AgentStatus {
        AgentStatus::NotRunning
    }

    fn start(&mut self, request: AgentLaunchRequest) -> Result<AgentStartResult, AgentStartError> {
        Ok(AgentStartResult::new(
            1,
            NativeSessionIdentity::new(
                request.session.clone(),
                NativeSessionRef::opaque(self.key, &request.session.0),
            ),
        ))
    }

    fn send(
        &mut self,
        _: &SessionId,
        _: SessionIntent,
    ) -> Result<Receipt, octarium_agent_protocol::AgentCommandError> {
        Ok(Receipt::new(self.key))
    }

    fn extension_response_typed(
        &mut self,
        _: &SessionId,
        _: ExtensionReply,
    ) -> Result<(), octarium_agent_protocol::AgentCommandError> {
        Ok(())
    }

    fn stop(&mut self, id: &SessionId, _: std::time::Duration) -> AgentStopOutcome {
        AgentStopOutcome::NotRunning {
            session_id: id.clone(),
        }
    }

    fn poll(&mut self) -> Vec<AgentEnvelope> {
        self.trace.ordinary.lock().unwrap().push(self.key.into());
        self.records
            .drain(..)
            .flat_map(|record| record.envelopes)
            .collect()
    }

    fn bounded_poll(&mut self) -> Option<&mut dyn BoundedPoll> {
        if self.supported { Some(self) } else { None }
    }
    fn accounted_poll(&mut self) -> Option<&mut dyn AccountedPoll> {
        if self
            .trace
            .accounted_unsupported
            .lock()
            .unwrap()
            .contains(self.key)
        {
            return None;
        }
        Some(self)
    }
}

impl ScriptedHost {
    fn drain_records(&mut self, max_records: usize) -> Vec<AgentEnvelope> {
        let mut envelopes = Vec::new();
        for _ in 0..max_records {
            let Some(record) = self.records.pop_front() else {
                break;
            };
            envelopes.extend(record.envelopes);
        }
        envelopes
    }
}

impl BoundedPoll for ScriptedHost {
    fn max_envelopes_per_record(&self) -> usize {
        self.multiplier
    }

    fn poll(&mut self, max_records: usize) -> Vec<AgentEnvelope> {
        self.trace
            .bounded
            .lock()
            .unwrap()
            .push((self.key.into(), max_records));
        self.drain_records(max_records)
    }

    fn poll_with_status(&mut self, max_records: usize) -> BoundedPollBatch {
        if max_records == 0 {
            return BoundedPollBatch::default();
        }
        self.trace
            .bounded
            .lock()
            .unwrap()
            .push((self.key.into(), max_records));
        let explicit = self.trace.statuses.lock().unwrap().pop_front();
        let envelopes = self.drain_records(max_records);
        BoundedPollBatch {
            envelopes,
            drained: explicit.unwrap_or(self.records.is_empty()),
        }
    }
}

impl AccountedPoll for ScriptedHost {
    fn max_envelopes_per_record(&self) -> usize {
        self.trace
            .accounted_multipliers
            .lock()
            .unwrap()
            .get(self.key)
            .copied()
            .unwrap_or(self.multiplier)
    }

    fn poll_accounted(
        &mut self,
        max_records: usize,
        max_source_bytes: usize,
    ) -> AccountedPollBatch {
        if max_records == 0 || max_source_bytes == 0 {
            return AccountedPollBatch::default();
        }
        self.trace
            .accounted
            .lock()
            .unwrap()
            .push((self.key.into(), max_records, max_source_bytes));
        let reply = self
            .trace
            .accounted_replies
            .lock()
            .unwrap()
            .get_mut(self.key)
            .and_then(VecDeque::pop_front)
            .unwrap_or_default();
        let mut examined_records = 0usize;
        let mut examined_source_bytes = 0usize;
        let mut envelopes = Vec::new();
        let mut refused_head_source_bytes = None;
        for _ in 0..max_records {
            let Some(head) = self.records.front() else {
                break;
            };
            if examined_source_bytes.saturating_add(head.charge) > max_source_bytes {
                refused_head_source_bytes = Some(head.charge);
                break;
            }
            let record = self.records.pop_front().expect("front was present");
            examined_source_bytes = examined_source_bytes.saturating_add(record.charge);
            examined_records += 1;
            envelopes.extend(record.envelopes);
        }
        AccountedPollBatch {
            envelopes,
            examined_records,
            examined_source_bytes: reply.examined_source_bytes.unwrap_or(examined_source_bytes),
            drained: reply.drained.unwrap_or(self.records.is_empty()),
            contract_violation: reply.contract_violation,
            refused_head_source_bytes,
        }
    }
}

fn registry(agents: Vec<FakeAgent>) -> octarium_agent_protocol::AgentRegistry {
    let mut registry = octarium_agent_protocol::AgentRegistry::new();
    for agent in agents {
        let agent = Arc::new(agent);
        registry
            .register(AgentRegistration::new(agent.clone(), agent.clone()).with_catalog(agent))
            .unwrap();
    }
    registry
}

fn build_directory(f: &Fixture, agents: Vec<FakeAgent>) -> AgentDirectory {
    AgentDirectory::new(registry(agents), AgentKey::new("alpha"))
        .unwrap()
        .scoped(f.registry.clone(), f.workspace.clone())
}

fn single(
    producer: &ObservationProducer,
    session: &SessionId,
    generation: u64,
    text: &str,
) -> (Record, AgentEnvelope) {
    let envelope = AgentEnvelope {
        session_id: session.clone(),
        generation,
        observation: producer.observe(ObservationOrigin::Synthetic),
        kind: AgentEvent::Stderr(text.into()),
    };
    (
        Record {
            envelopes: vec![envelope.clone()],
            charge: 1,
        },
        envelope,
    )
}

fn pair(
    producer: &ObservationProducer,
    session: &SessionId,
    generation: u64,
    first: &str,
    second: &str,
) -> (Record, [AgentEnvelope; 2]) {
    let observation = producer.observe(ObservationOrigin::Synthetic);
    let first = AgentEnvelope {
        session_id: session.clone(),
        generation,
        observation: observation.clone(),
        kind: AgentEvent::Stderr(first.into()),
    };
    let second = AgentEnvelope {
        session_id: session.clone(),
        generation,
        observation,
        kind: AgentEvent::Stderr(second.into()),
    };
    (
        Record {
            envelopes: vec![first.clone(), second.clone()],
            charge: 2,
        },
        [first, second],
    )
}

fn charged(mut record: Record, charge: usize) -> Record {
    record.charge = charge;
    record
}

fn start(
    host: &mut Box<dyn AgentRuntimeHost>,
    directory: &AgentDirectory,
    f: &Fixture,
    session: &SessionId,
    key: &str,
) {
    directory.bind_selected(session, Some(key)).unwrap();
    host.start(AgentLaunchRequest::new(session.clone(), f.root.clone()))
        .unwrap();
}

fn bounded(host: &mut Box<dyn AgentRuntimeHost>, quota: usize) -> Vec<AgentEnvelope> {
    host.bounded_poll()
        .expect("supported bounded port")
        .poll(quota)
}

fn bounded_calls(trace: &Trace) -> Vec<(String, usize)> {
    trace.bounded.lock().unwrap().clone()
}

fn accounted(
    host: &mut Box<dyn AgentRuntimeHost>,
    max_records: usize,
    max_source_bytes: usize,
) -> AccountedPollBatch {
    host.accounted_poll()
        .expect("supported accounted port")
        .poll_accounted(max_records, max_source_bytes)
}

fn accounted_calls(trace: &Trace) -> Vec<(String, usize, usize)> {
    trace.accounted.lock().unwrap().clone()
}

fn ordinary_calls(trace: &Trace) -> Vec<String> {
    trace.ordinary.lock().unwrap().clone()
}

#[test]
fn empty_directory_supports_default_multiplier_without_constructing_hosts() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    let directory = build_directory(
        &f,
        vec![FakeAgent {
            key: "alpha",
            supported: false,
            multiplier: 1,
            records: Vec::new(),
            trace: trace.clone(),
        }],
    );
    let mut host = directory.host();
    {
        let port = host.bounded_poll().expect("empty directory is supported");
        assert_eq!(port.max_envelopes_per_record(), 1);
        assert!(port.poll(0).is_empty());
        assert!(port.poll(4).is_empty());
    }
    assert_eq!(trace.factories.load(Ordering::SeqCst), 0);
    assert!(bounded_calls(&trace).is_empty());
    assert!(ordinary_calls(&trace).is_empty());

    let producer = ObservationProducer::default();
    let session = SessionId::new("alpha-session");
    let (record, envelope) = single(&producer, &session, 3, "alpha-1");
    let directory = build_directory(
        &f,
        vec![FakeAgent {
            key: "alpha",
            supported: false,
            multiplier: 1,
            records: vec![record],
            trace: trace.clone(),
        }],
    );
    let mut host = directory.host();
    start(&mut host, &directory, &f, &session, "alpha");
    assert_eq!(trace.factories.load(Ordering::SeqCst), 1);
    assert!(
        host.bounded_poll().is_none(),
        "an unsupported child makes the multiplexer unsupported"
    );
    assert!(bounded_calls(&trace).is_empty());
    assert!(
        ordinary_calls(&trace).is_empty(),
        "probing for bounded support must not drain the legacy poll"
    );
    assert_eq!(host.poll(), vec![envelope]);
}

#[test]
fn quotas_rotate_across_children_without_splitting_groups_or_redistributing() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    let producer = ObservationProducer::default();
    let alpha_session = SessionId::new("alpha-session");
    let beta_session = SessionId::new("beta-session");

    let mut alpha_expected = Vec::new();
    let mut alpha_records = Vec::new();
    for (index, _) in (1..=5).enumerate() {
        let (record, envelope) = single(
            &producer,
            &alpha_session,
            7,
            &format!("alpha-{}", index + 1),
        );
        alpha_records.push(record);
        alpha_expected.push(envelope);
    }
    let (group, group_envelopes) = pair(&producer, &beta_session, 9, "beta-1a", "beta-1b");
    let mut beta_records = vec![group];
    let mut beta_expected = group_envelopes.to_vec();
    for index in 2..=5 {
        let (record, envelope) = single(&producer, &beta_session, 9, &format!("beta-{index}"));
        beta_records.push(record);
        beta_expected.push(envelope);
    }

    let directory = build_directory(
        &f,
        vec![
            FakeAgent {
                key: "alpha",
                supported: true,
                multiplier: 1,
                records: alpha_records,
                trace: trace.clone(),
            },
            FakeAgent {
                key: "beta",
                supported: true,
                multiplier: 2,
                records: beta_records,
                trace: trace.clone(),
            },
        ],
    );
    let mut host = directory.host();
    start(&mut host, &directory, &f, &alpha_session, "alpha");
    start(&mut host, &directory, &f, &beta_session, "beta");
    assert_eq!(
        host.bounded_poll()
            .expect("both children support bounded polling")
            .max_envelopes_per_record(),
        2,
        "the bound is the conservative maximum across children"
    );

    let first = bounded(&mut host, 1);
    assert_eq!(first, vec![alpha_expected[0].clone()]);
    let second = bounded(&mut host, 1);
    assert_eq!(
        second,
        group_envelopes.to_vec(),
        "the two-envelope group is returned whole"
    );
    let third = bounded(&mut host, 1);
    assert_eq!(third, vec![alpha_expected[1].clone()]);
    let fourth = bounded(&mut host, 1);
    assert_eq!(fourth, vec![beta_expected[2].clone()]);

    let before_zero = bounded_calls(&trace);
    {
        let port = host.bounded_poll().expect("still supported");
        assert!(port.poll(0).is_empty());
    }
    assert_eq!(
        bounded_calls(&trace),
        before_zero,
        "poll(0) reaches no child"
    );
    assert!(ordinary_calls(&trace).is_empty());

    let fifth = bounded(&mut host, 3);
    assert_eq!(
        fifth,
        vec![
            alpha_expected[2].clone(),
            alpha_expected[3].clone(),
            beta_expected[3].clone(),
        ]
    );
    assert!(fifth.len() <= 3 * 2);
    let sixth = bounded(&mut host, 3);
    assert_eq!(
        sixth,
        vec![
            beta_expected[4].clone(),
            beta_expected[5].clone(),
            alpha_expected[4].clone(),
        ],
        "the next call gives the extra quota to the opposite child"
    );
    assert!(sixth.len() <= 3 * 2);

    assert_eq!(
        bounded_calls(&trace),
        vec![
            ("alpha".into(), 1),
            ("beta".into(), 1),
            ("alpha".into(), 1),
            ("beta".into(), 1),
            ("alpha".into(), 2),
            ("beta".into(), 1),
            ("beta".into(), 2),
            ("alpha".into(), 1),
        ],
        "positive quotas are predetermined and exact"
    );
    let delivered: Vec<_> = [first, second, third, fourth, fifth, sixth]
        .into_iter()
        .flatten()
        .collect();
    assert_eq!(
        delivered,
        vec![
            alpha_expected[0].clone(),
            group_envelopes[0].clone(),
            group_envelopes[1].clone(),
            alpha_expected[1].clone(),
            beta_expected[2].clone(),
            alpha_expected[2].clone(),
            alpha_expected[3].clone(),
            beta_expected[3].clone(),
            beta_expected[4].clone(),
            beta_expected[5].clone(),
            alpha_expected[4].clone(),
        ],
        "each child stays FIFO and every envelope is delivered exactly once"
    );
}

#[test]
fn stale_only_allowance_consumes_quota_without_polling_the_next_child() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    let producer = ObservationProducer::default();
    let alpha_session = SessionId::new("alpha-session");
    let beta_session = SessionId::new("beta-session");
    let (second, second_envelope) = single(&producer, &alpha_session, 4, "alpha-2");
    let (other, other_envelope) = single(&producer, &beta_session, 4, "beta-1");
    let directory = build_directory(
        &f,
        vec![
            FakeAgent {
                key: "alpha",
                supported: true,
                multiplier: 1,
                records: vec![
                    Record {
                        envelopes: Vec::new(),
                        charge: 0,
                    },
                    second,
                ],
                trace: trace.clone(),
            },
            FakeAgent {
                key: "beta",
                supported: true,
                multiplier: 1,
                records: vec![other],
                trace: trace.clone(),
            },
        ],
    );
    let mut host = directory.host();
    start(&mut host, &directory, &f, &alpha_session, "alpha");
    start(&mut host, &directory, &f, &beta_session, "beta");

    assert!(
        bounded(&mut host, 1).is_empty(),
        "a stale record consumes the whole allowance"
    );
    assert_eq!(
        bounded_calls(&trace),
        vec![("alpha".into(), 1)],
        "the unused envelope budget is never redistributed to beta"
    );

    assert_eq!(bounded(&mut host, 1), vec![other_envelope]);
    assert_eq!(
        bounded_calls(&trace),
        vec![("alpha".into(), 1), ("beta".into(), 1)],
        "the cursor reaches the other child on the next call"
    );

    assert_eq!(
        bounded(&mut host, 1),
        vec![second_envelope],
        "the stale allowance is not refunded or replayed"
    );
    assert!(ordinary_calls(&trace).is_empty());
}

fn assert_drained_by_session(
    drained: &[AgentEnvelope],
    session: &SessionId,
    expected: &[AgentEnvelope],
) {
    let actual: Vec<_> = drained
        .iter()
        .filter(|envelope| &envelope.session_id == session)
        .cloned()
        .collect();
    assert_eq!(actual, expected);
}

#[test]
fn any_unsupported_child_refuses_before_draining_any_child() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    let producer = ObservationProducer::default();
    let alpha_session = SessionId::new("alpha-session");
    let beta_session = SessionId::new("beta-session");
    let (alpha_record, alpha_envelope) = single(&producer, &alpha_session, 2, "alpha-1");
    let (beta_first, beta_first_envelope) = single(&producer, &beta_session, 2, "beta-1");
    let (beta_second, beta_second_envelope) = single(&producer, &beta_session, 2, "beta-2");
    let directory = build_directory(
        &f,
        vec![
            FakeAgent {
                key: "alpha",
                supported: true,
                multiplier: 1,
                records: vec![alpha_record],
                trace: trace.clone(),
            },
            FakeAgent {
                key: "beta",
                supported: false,
                multiplier: 1,
                records: vec![beta_first, beta_second],
                trace: trace.clone(),
            },
        ],
    );
    let mut host = directory.host();
    start(&mut host, &directory, &f, &alpha_session, "alpha");
    start(&mut host, &directory, &f, &beta_session, "beta");

    assert!(host.bounded_poll().is_none());
    assert!(bounded_calls(&trace).is_empty());
    assert!(
        ordinary_calls(&trace).is_empty(),
        "refusal happens before either bounded or legacy drain"
    );

    let drained = host.poll();
    assert_drained_by_session(&drained, &alpha_session, &[alpha_envelope]);
    assert_drained_by_session(
        &drained,
        &beta_session,
        &[beta_first_envelope, beta_second_envelope],
    );
}

#[test]
fn zero_child_multiplier_is_unsupported_before_any_drain() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    let producer = ObservationProducer::default();
    let alpha_session = SessionId::new("alpha-session");
    let gamma_session = SessionId::new("gamma-session");
    let (alpha_record, alpha_envelope) = single(&producer, &alpha_session, 5, "alpha-1");
    let (gamma_record, gamma_envelope) = single(&producer, &gamma_session, 5, "gamma-1");
    let directory = build_directory(
        &f,
        vec![
            FakeAgent {
                key: "alpha",
                supported: true,
                multiplier: 1,
                records: vec![alpha_record],
                trace: trace.clone(),
            },
            FakeAgent {
                key: "gamma",
                supported: true,
                multiplier: 0,
                records: vec![gamma_record],
                trace: trace.clone(),
            },
        ],
    );
    let mut host = directory.host();
    start(&mut host, &directory, &f, &alpha_session, "alpha");
    start(&mut host, &directory, &f, &gamma_session, "gamma");

    assert!(
        host.bounded_poll().is_none(),
        "a zero envelope bound cannot forward a positive source quota"
    );
    assert!(bounded_calls(&trace).is_empty());
    assert!(ordinary_calls(&trace).is_empty());

    let drained = host.poll();
    assert_drained_by_session(&drained, &alpha_session, &[alpha_envelope]);
    assert_drained_by_session(&drained, &gamma_session, &[gamma_envelope]);
}

#[test]
fn accessors_recapture_multiplier_and_availability_without_factory_effects() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    let alpha_session = SessionId::new("alpha-session");
    let beta_session = SessionId::new("beta-session");
    let gamma_session = SessionId::new("gamma-session");
    let directory = build_directory(
        &f,
        vec![
            FakeAgent {
                key: "alpha",
                supported: true,
                multiplier: 1,
                records: Vec::new(),
                trace: trace.clone(),
            },
            FakeAgent {
                key: "beta",
                supported: true,
                multiplier: 2,
                records: Vec::new(),
                trace: trace.clone(),
            },
            FakeAgent {
                key: "gamma",
                supported: false,
                multiplier: 1,
                records: Vec::new(),
                trace: trace.clone(),
            },
        ],
    );
    let mut host = directory.host();
    start(&mut host, &directory, &f, &alpha_session, "alpha");
    {
        let port = host.bounded_poll().expect("one supported child");
        assert_eq!(port.max_envelopes_per_record(), 1);
        assert!(port.poll(0).is_empty());
    }
    assert_eq!(trace.factories.load(Ordering::SeqCst), 1);

    start(&mut host, &directory, &f, &beta_session, "beta");
    {
        let port = host.bounded_poll().expect("two supported children");
        assert_eq!(
            port.max_envelopes_per_record(),
            2,
            "a lifecycle addition changes the captured maximum"
        );
    }
    assert_eq!(trace.factories.load(Ordering::SeqCst), 2);

    start(&mut host, &directory, &f, &gamma_session, "gamma");
    assert!(
        host.bounded_poll().is_none(),
        "starting an unsupported child invalidates the available port"
    );
    assert_eq!(
        trace.factories.load(Ordering::SeqCst),
        3,
        "only lifecycle starts construct hosts"
    );
    assert!(bounded_calls(&trace).is_empty());
    assert!(ordinary_calls(&trace).is_empty());
}

#[test]
fn bounded_prefix_and_ordinary_drain_preserve_per_child_record_order() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    let producer = ObservationProducer::default();
    let alpha_session = SessionId::new("alpha-session");
    let beta_session = SessionId::new("beta-session");

    let (alpha_first, alpha_first_envelope) = single(&producer, &alpha_session, 6, "alpha-1");
    let (alpha_second, alpha_second_envelope) = single(&producer, &alpha_session, 6, "alpha-2");
    let (alpha_third, alpha_third_envelope) = single(&producer, &alpha_session, 6, "alpha-3");
    let (beta_first, beta_first_envelope) = single(&producer, &beta_session, 6, "beta-1");
    let (beta_group, beta_group_envelopes) =
        pair(&producer, &beta_session, 6, "beta-2a", "beta-2b");
    let (beta_third, beta_third_envelope) = single(&producer, &beta_session, 6, "beta-3");
    let directory = build_directory(
        &f,
        vec![
            FakeAgent {
                key: "alpha",
                supported: true,
                multiplier: 1,
                records: vec![alpha_first, alpha_second, alpha_third],
                trace: trace.clone(),
            },
            FakeAgent {
                key: "beta",
                supported: true,
                multiplier: 2,
                records: vec![beta_first, beta_group, beta_third],
                trace: trace.clone(),
            },
        ],
    );
    let mut host = directory.host();
    start(&mut host, &directory, &f, &alpha_session, "alpha");
    start(&mut host, &directory, &f, &beta_session, "beta");

    let prefix = bounded(&mut host, 1);
    assert_eq!(prefix, vec![alpha_first_envelope.clone()]);
    let drained = host.poll();

    assert_drained_by_session(
        &[prefix.clone(), drained.clone()].concat(),
        &alpha_session,
        &[
            alpha_first_envelope,
            alpha_second_envelope,
            alpha_third_envelope,
        ],
    );
    let mut beta_expected = vec![beta_first_envelope];
    beta_expected.extend(beta_group_envelopes);
    beta_expected.push(beta_third_envelope);
    assert_drained_by_session(&drained, &beta_session, &beta_expected);
}

fn status(host: &mut Box<dyn AgentRuntimeHost>, quota: usize) -> BoundedPollBatch {
    host.bounded_poll()
        .expect("supported bounded port")
        .poll_with_status(quota)
}

#[test]
fn status_requires_every_positive_child_to_observe_exhaustion() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    let alpha_session = SessionId::new("alpha-status");
    let beta_session = SessionId::new("beta-status");
    let directory = build_directory(
        &f,
        vec![
            FakeAgent {
                key: "alpha",
                supported: true,
                multiplier: 1,
                records: Vec::new(),
                trace: trace.clone(),
            },
            FakeAgent {
                key: "beta",
                supported: true,
                multiplier: 1,
                records: Vec::new(),
                trace: trace.clone(),
            },
        ],
    );
    let mut host = directory.host();
    start(&mut host, &directory, &f, &alpha_session, "alpha");
    start(&mut host, &directory, &f, &beta_session, "beta");

    let zero = status(&mut host, 0);
    assert!(zero.envelopes.is_empty());
    assert!(!zero.drained);
    assert!(bounded_calls(&trace).is_empty(), "zero reaches no child");

    assert!(
        status(&mut host, 2).drained,
        "both positive children drained"
    );
    trace.statuses.lock().unwrap().push_back(false);
    let explicit_false = status(&mut host, 2);
    assert!(explicit_false.envelopes.is_empty());
    assert!(
        !explicit_false.drained,
        "one child's explicit false wins even with empty output"
    );
}

#[test]
fn status_rejects_unqueried_children_and_does_not_cache_prior_proof() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    let alpha_session = SessionId::new("alpha-quota");
    let beta_session = SessionId::new("beta-quota");
    let directory = build_directory(
        &f,
        vec![
            FakeAgent {
                key: "alpha",
                supported: true,
                multiplier: 1,
                records: Vec::new(),
                trace: trace.clone(),
            },
            FakeAgent {
                key: "beta",
                supported: true,
                multiplier: 1,
                records: Vec::new(),
                trace: trace.clone(),
            },
        ],
    );
    let mut host = directory.host();
    start(&mut host, &directory, &f, &alpha_session, "alpha");
    start(&mut host, &directory, &f, &beta_session, "beta");

    assert!(
        !status(&mut host, 1).drained,
        "an allowance that leaves a child unqueried cannot prove exhaustion"
    );
    assert!(
        status(&mut host, 2).drained,
        "the proof comes from this call, not the previous one"
    );
}

#[test]
fn status_positive_empty_directory_proves_exhaustion_without_hosts() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    let directory = build_directory(
        &f,
        vec![FakeAgent {
            key: "alpha",
            supported: false,
            multiplier: 1,
            records: Vec::new(),
            trace: trace.clone(),
        }],
    );
    let mut host = directory.host();
    assert!(status(&mut host, 3).drained);
    let zero = status(&mut host, 0);
    assert!(zero.envelopes.is_empty());
    assert!(!zero.drained);
    assert_eq!(trace.factories.load(Ordering::SeqCst), 0);
    assert!(bounded_calls(&trace).is_empty());
    assert!(ordinary_calls(&trace).is_empty());
}

#[test]
fn accounted_empty_directory_supports_default_multiplier_without_hosts() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    let directory = build_directory(
        &f,
        vec![FakeAgent {
            key: "alpha",
            supported: false,
            multiplier: 1,
            records: Vec::new(),
            trace: trace.clone(),
        }],
    );
    let mut host = directory.host();
    {
        let port = host.accounted_poll().expect("empty directory is supported");
        assert_eq!(port.max_envelopes_per_record(), 1);
        for batch in [port.poll_accounted(0, 10), port.poll_accounted(10, 0)] {
            assert!(batch.envelopes.is_empty());
            assert_eq!(batch.examined_records, 0);
            assert_eq!(batch.examined_source_bytes, 0);
            assert!(!batch.drained);
            assert!(!batch.contract_violation);
        }
        let batch = port.poll_accounted(3, 10);
        assert!(batch.envelopes.is_empty());
        assert_eq!(batch.examined_records, 0);
        assert_eq!(batch.examined_source_bytes, 0);
        assert!(batch.drained);
        assert!(!batch.contract_violation);
    }
    assert_eq!(trace.factories.load(Ordering::SeqCst), 0);
    assert!(accounted_calls(&trace).is_empty());
}

#[test]
fn accounted_pair_delivery_records_exact_allowances_and_usage() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    trace
        .accounted_multipliers
        .lock()
        .unwrap()
        .insert("beta", 2);
    let producer = ObservationProducer::default();
    let alpha_session = SessionId::new("alpha-session");
    let beta_session = SessionId::new("beta-session");
    let (pair_record, pair_envelopes) = pair(&producer, &beta_session, 2, "beta-1a", "beta-1b");
    let directory = build_directory(
        &f,
        vec![
            FakeAgent {
                key: "alpha",
                supported: true,
                multiplier: 1,
                records: Vec::new(),
                trace: trace.clone(),
            },
            FakeAgent {
                key: "beta",
                supported: true,
                multiplier: 1,
                records: vec![charged(pair_record, 4)],
                trace: trace.clone(),
            },
        ],
    );
    let mut host = directory.host();
    start(&mut host, &directory, &f, &alpha_session, "alpha");
    start(&mut host, &directory, &f, &beta_session, "beta");
    assert_eq!(
        host.accounted_poll()
            .expect("both children support accounted polling")
            .max_envelopes_per_record(),
        2,
        "the bound is the conservative maximum across children"
    );

    let batch = accounted(&mut host, 3, 10);
    assert_eq!(
        batch.envelopes,
        pair_envelopes.to_vec(),
        "the pair is delivered whole and in order"
    );
    assert_eq!(batch.examined_records, 1);
    assert_eq!(batch.examined_source_bytes, 4);
    assert!(batch.drained);
    assert!(!batch.contract_violation);
    assert!(batch.respects_limits(3, 10, 2));
    assert_eq!(
        accounted_calls(&trace),
        vec![("alpha".into(), 2, 10), ("beta".into(), 1, 10)],
        "each positive share receives the whole remaining byte allowance"
    );

    assert!(
        accounted(&mut host, 3, 10).drained,
        "the next positive call observes exhausted children"
    );
}

#[test]
fn accounted_zero_allowances_return_defaults_without_advancing_or_polling() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    let producer = ObservationProducer::default();
    let alpha_session = SessionId::new("alpha-session");
    let beta_session = SessionId::new("beta-session");
    let (alpha_record, alpha_envelope) = single(&producer, &alpha_session, 3, "alpha-1");
    let (beta_record, _) = single(&producer, &beta_session, 3, "beta-1");
    let directory = build_directory(
        &f,
        vec![
            FakeAgent {
                key: "alpha",
                supported: true,
                multiplier: 1,
                records: vec![alpha_record],
                trace: trace.clone(),
            },
            FakeAgent {
                key: "beta",
                supported: true,
                multiplier: 1,
                records: vec![beta_record],
                trace: trace.clone(),
            },
        ],
    );
    let mut host = directory.host();
    start(&mut host, &directory, &f, &alpha_session, "alpha");
    start(&mut host, &directory, &f, &beta_session, "beta");

    for batch in [accounted(&mut host, 0, 50), accounted(&mut host, 50, 0)] {
        assert!(batch.envelopes.is_empty());
        assert_eq!(batch.examined_records, 0);
        assert_eq!(batch.examined_source_bytes, 0);
        assert!(!batch.drained);
        assert!(!batch.contract_violation);
    }
    assert!(
        accounted_calls(&trace).is_empty(),
        "zero allowances reach no child"
    );

    let first = accounted(&mut host, 1, 50);
    assert_eq!(first.envelopes, vec![alpha_envelope]);
    assert!(!first.drained, "beta was not queried");
    assert_eq!(
        accounted_calls(&trace),
        vec![("alpha".into(), 1, 50)],
        "a zero call does not advance the cursor"
    );
}

#[test]
fn accounted_unsupported_instantiated_child_refuses_before_any_poll() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    trace.accounted_unsupported.lock().unwrap().insert("beta");
    let producer = ObservationProducer::default();
    let alpha_session = SessionId::new("alpha-session");
    let beta_session = SessionId::new("beta-session");
    let (alpha_record, _) = single(&producer, &alpha_session, 1, "alpha-1");
    let (beta_record, _) = single(&producer, &beta_session, 1, "beta-1");
    let directory = build_directory(
        &f,
        vec![
            FakeAgent {
                key: "alpha",
                supported: true,
                multiplier: 1,
                records: vec![alpha_record],
                trace: trace.clone(),
            },
            FakeAgent {
                key: "beta",
                supported: true,
                multiplier: 1,
                records: vec![beta_record],
                trace: trace.clone(),
            },
        ],
    );
    let mut host = directory.host();
    start(&mut host, &directory, &f, &alpha_session, "alpha");
    start(&mut host, &directory, &f, &beta_session, "beta");

    assert!(
        host.bounded_poll().is_some(),
        "count-only availability stays independent"
    );
    assert!(
        host.accounted_poll().is_none(),
        "an unsupported instantiated child refuses the multiplexer"
    );
    assert!(accounted_calls(&trace).is_empty());
    assert!(ordinary_calls(&trace).is_empty());
    assert_eq!(host.poll().len(), 2, "the legacy port stays available");
}

#[test]
fn accounted_zero_child_multiplier_is_unsupported_before_any_poll() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    let producer = ObservationProducer::default();
    let alpha_session = SessionId::new("alpha-session");
    let beta_session = SessionId::new("beta-session");
    let (alpha_record, _) = single(&producer, &alpha_session, 1, "alpha-1");
    let (beta_record, _) = single(&producer, &beta_session, 1, "beta-1");
    let directory = build_directory(
        &f,
        vec![
            FakeAgent {
                key: "alpha",
                supported: true,
                multiplier: 1,
                records: vec![alpha_record],
                trace: trace.clone(),
            },
            FakeAgent {
                key: "beta",
                supported: true,
                multiplier: 0,
                records: vec![beta_record],
                trace: trace.clone(),
            },
        ],
    );
    let mut host = directory.host();
    start(&mut host, &directory, &f, &alpha_session, "alpha");
    start(&mut host, &directory, &f, &beta_session, "beta");

    assert!(host.accounted_poll().is_none());
    assert!(accounted_calls(&trace).is_empty());
}

#[test]
fn accounted_shared_byte_budget_residual_rotates_without_redistribution() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    let producer = ObservationProducer::default();
    let alpha_session = SessionId::new("alpha-session");
    let beta_session = SessionId::new("beta-session");
    let (alpha_record, alpha_envelope) = single(&producer, &alpha_session, 4, "alpha-1");
    let (beta_record, beta_envelope) = single(&producer, &beta_session, 4, "beta-1");
    let directory = build_directory(
        &f,
        vec![
            FakeAgent {
                key: "alpha",
                supported: true,
                multiplier: 1,
                records: vec![charged(alpha_record, 9)],
                trace: trace.clone(),
            },
            FakeAgent {
                key: "beta",
                supported: true,
                multiplier: 1,
                records: vec![charged(beta_record, 9)],
                trace: trace.clone(),
            },
        ],
    );
    let mut host = directory.host();
    start(&mut host, &directory, &f, &alpha_session, "alpha");
    start(&mut host, &directory, &f, &beta_session, "beta");

    let first = accounted(&mut host, 2, 9);
    assert_eq!(first.envelopes, vec![alpha_envelope]);
    assert_eq!(first.examined_records, 1);
    assert_eq!(first.examined_source_bytes, 9);
    assert!(!first.drained, "beta had no remaining byte budget");
    assert_eq!(
        first.refused_head_source_bytes, None,
        "a skipped child is not a byte refusal witness"
    );
    assert_eq!(accounted_calls(&trace), vec![("alpha".into(), 1, 9)]);

    let second = accounted(&mut host, 2, 9);
    assert_eq!(
        second.envelopes,
        vec![beta_envelope],
        "the rotated child receives the whole byte budget again"
    );
    assert_eq!(second.examined_records, 1);
    assert_eq!(second.examined_source_bytes, 9);
    assert!(!second.drained, "alpha was not queried");
    assert_eq!(
        second.refused_head_source_bytes, None,
        "a skipped child is not a byte refusal witness"
    );
    assert_eq!(
        accounted_calls(&trace),
        vec![("alpha".into(), 1, 9), ("beta".into(), 1, 9)]
    );
}

#[test]
fn accounted_refusal_witness_uses_the_remaining_budget_and_moves_with_the_head() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    let producer = ObservationProducer::default();
    let alpha_session = SessionId::new("alpha-session");
    let beta_session = SessionId::new("beta-session");
    let (alpha_record, alpha_envelope) = single(&producer, &alpha_session, 1, "alpha-1");
    let (beta_record, beta_envelope) = single(&producer, &beta_session, 1, "beta-1");
    let directory = build_directory(
        &f,
        vec![
            FakeAgent {
                key: "alpha",
                supported: true,
                multiplier: 1,
                records: vec![charged(alpha_record, 4)],
                trace: trace.clone(),
            },
            FakeAgent {
                key: "beta",
                supported: true,
                multiplier: 1,
                records: vec![charged(beta_record, 8)],
                trace: trace.clone(),
            },
        ],
    );
    let mut host = directory.host();
    start(&mut host, &directory, &f, &alpha_session, "alpha");
    start(&mut host, &directory, &f, &beta_session, "beta");

    let first = accounted(&mut host, 2, 10);
    assert_eq!(first.envelopes, vec![alpha_envelope]);
    assert_eq!(first.examined_records, 1);
    assert_eq!(first.examined_source_bytes, 4);
    assert_eq!(
        first.refused_head_source_bytes,
        Some(8),
        "beta's whole head did not fit the six-byte residual"
    );
    assert!(!first.drained);
    assert!(!first.contract_violation);
    assert!(first.respects_limits(2, 10, 1));
    assert_eq!(
        accounted_calls(&trace),
        vec![("alpha".into(), 1, 10), ("beta".into(), 1, 6)]
    );

    let second = accounted(&mut host, 2, 10);
    assert_eq!(second.envelopes, vec![beta_envelope]);
    assert_eq!(second.examined_records, 1);
    assert_eq!(second.examined_source_bytes, 8);
    assert_eq!(
        second.refused_head_source_bytes, None,
        "the rotated first child admitted its eight-byte head"
    );
    assert!(second.drained);
    assert_eq!(
        accounted_calls(&trace),
        vec![
            ("alpha".into(), 1, 10),
            ("beta".into(), 1, 6),
            ("beta".into(), 1, 10),
            ("alpha".into(), 1, 2),
        ]
    );
}

#[test]
fn accounted_child_refusal_witnesses_keep_the_larger_charge() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    let producer = ObservationProducer::default();
    let alpha_session = SessionId::new("alpha-session");
    let beta_session = SessionId::new("beta-session");
    let gamma_session = SessionId::new("gamma-session");
    let (alpha_prefix, alpha_envelope) = single(&producer, &alpha_session, 1, "alpha-1");
    let (alpha_head, _) = single(&producer, &alpha_session, 1, "alpha-2");
    let (beta_record, _) = single(&producer, &beta_session, 1, "beta-1");
    let directory = build_directory(
        &f,
        vec![
            FakeAgent {
                key: "alpha",
                supported: true,
                multiplier: 1,
                records: vec![charged(alpha_prefix, 12), charged(alpha_head, 10)],
                trace: trace.clone(),
            },
            FakeAgent {
                key: "beta",
                supported: true,
                multiplier: 1,
                records: vec![charged(beta_record, 9)],
                trace: trace.clone(),
            },
            FakeAgent {
                key: "gamma",
                supported: true,
                multiplier: 1,
                records: Vec::new(),
                trace: trace.clone(),
            },
        ],
    );
    let mut host = directory.host();
    start(&mut host, &directory, &f, &alpha_session, "alpha");
    start(&mut host, &directory, &f, &beta_session, "beta");
    start(&mut host, &directory, &f, &gamma_session, "gamma");

    let batch = accounted(&mut host, 6, 20);
    assert_eq!(batch.envelopes, vec![alpha_envelope]);
    assert_eq!(batch.examined_records, 1);
    assert_eq!(batch.examined_source_bytes, 12);
    assert_eq!(
        batch.refused_head_source_bytes,
        Some(10),
        "the larger first refusal wins over beta's later nine-byte refusal"
    );
    assert!(!batch.drained);
    assert!(!batch.contract_violation);
    assert!(batch.respects_limits(6, 20, 1));
    assert_eq!(
        accounted_calls(&trace),
        vec![
            ("alpha".into(), 2, 20),
            ("beta".into(), 2, 8),
            ("gamma".into(), 2, 8),
        ]
    );
}

#[test]
fn accounted_marked_child_witness_is_not_trusted_and_keeps_originals() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    trace
        .accounted_replies
        .lock()
        .unwrap()
        .entry("beta")
        .or_default()
        .push_back(AccountedReply {
            contract_violation: true,
            ..AccountedReply::default()
        });
    let producer = ObservationProducer::default();
    let alpha_session = SessionId::new("alpha-session");
    let beta_session = SessionId::new("beta-session");
    let gamma_session = SessionId::new("gamma-session");
    let (alpha_prefix, alpha_envelope) = single(&producer, &alpha_session, 1, "alpha-1");
    let (alpha_head, _) = single(&producer, &alpha_session, 1, "alpha-2");
    let (beta_prefix, beta_envelope) = single(&producer, &beta_session, 1, "beta-1");
    let (beta_head, _) = single(&producer, &beta_session, 1, "beta-2");
    let directory = build_directory(
        &f,
        vec![
            FakeAgent {
                key: "alpha",
                supported: true,
                multiplier: 1,
                records: vec![charged(alpha_prefix, 12), charged(alpha_head, 10)],
                trace: trace.clone(),
            },
            FakeAgent {
                key: "beta",
                supported: true,
                multiplier: 1,
                records: vec![charged(beta_prefix, 2), charged(beta_head, 9)],
                trace: trace.clone(),
            },
            FakeAgent {
                key: "gamma",
                supported: true,
                multiplier: 1,
                records: Vec::new(),
                trace: trace.clone(),
            },
        ],
    );
    let mut host = directory.host();
    start(&mut host, &directory, &f, &alpha_session, "alpha");
    start(&mut host, &directory, &f, &beta_session, "beta");
    start(&mut host, &directory, &f, &gamma_session, "gamma");

    let batch = accounted(&mut host, 6, 20);
    assert_eq!(
        batch.envelopes,
        vec![alpha_envelope, beta_envelope],
        "the accepted prefix and the marked child's originals stay in order"
    );
    assert_eq!(batch.examined_records, 2);
    assert_eq!(batch.examined_source_bytes, 14);
    assert_eq!(
        batch.refused_head_source_bytes, None,
        "a marked child's refusal witness is untrusted"
    );
    assert!(batch.contract_violation);
    assert!(!batch.drained);
    assert!(!batch.respects_limits(6, 20, 1));
    assert_eq!(
        accounted_calls(&trace),
        vec![("alpha".into(), 2, 20), ("beta".into(), 2, 8)],
        "the marked child stops the round before gamma"
    );
}

#[test]
fn accounted_child_over_its_record_share_marks_violation_and_stops_after_prefix() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    let producer = ObservationProducer::default();
    let alpha_session = SessionId::new("alpha-session");
    let beta_session = SessionId::new("beta-session");
    let (pair_record, pair_envelopes) = pair(&producer, &alpha_session, 5, "alpha-1a", "alpha-1b");
    let (beta_record, beta_envelope) = single(&producer, &beta_session, 5, "beta-1");
    let directory = build_directory(
        &f,
        vec![
            FakeAgent {
                key: "alpha",
                supported: true,
                multiplier: 1,
                records: vec![pair_record],
                trace: trace.clone(),
            },
            FakeAgent {
                key: "beta",
                supported: true,
                multiplier: 1,
                records: vec![beta_record],
                trace: trace.clone(),
            },
        ],
    );
    let mut host = directory.host();
    start(&mut host, &directory, &f, &alpha_session, "alpha");
    start(&mut host, &directory, &f, &beta_session, "beta");

    let batch = accounted(&mut host, 2, 100);
    assert_eq!(
        batch.envelopes,
        pair_envelopes.to_vec(),
        "an invalid suffix stays whole and ordered"
    );
    assert_eq!(batch.examined_records, 1);
    assert_eq!(batch.examined_source_bytes, 2);
    assert!(batch.contract_violation);
    assert!(!batch.drained);
    assert!(!batch.respects_limits(2, 100, 1));
    assert_eq!(
        accounted_calls(&trace),
        vec![("alpha".into(), 1, 100)],
        "a child over its own record share stops the call"
    );

    let next = accounted(&mut host, 2, 100);
    assert_eq!(next.envelopes, vec![beta_envelope]);
    assert!(!next.contract_violation);
    assert_eq!(
        accounted_calls(&trace),
        vec![
            ("alpha".into(), 1, 100),
            ("beta".into(), 1, 100),
            ("alpha".into(), 1, 99)
        ]
    );
}

#[test]
fn accounted_already_marked_child_batch_keeps_ordered_prefix_and_stops() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    trace
        .accounted_replies
        .lock()
        .unwrap()
        .entry("beta")
        .or_default()
        .push_back(AccountedReply {
            contract_violation: true,
            ..AccountedReply::default()
        });
    let producer = ObservationProducer::default();
    let alpha_session = SessionId::new("alpha-session");
    let beta_session = SessionId::new("beta-session");
    let gamma_session = SessionId::new("gamma-session");
    let (alpha_record, alpha_envelope) = single(&producer, &alpha_session, 6, "alpha-1");
    let (beta_record, beta_envelope) = single(&producer, &beta_session, 6, "beta-1");
    let (gamma_record, gamma_envelope) = single(&producer, &gamma_session, 6, "gamma-1");
    let directory = build_directory(
        &f,
        vec![
            FakeAgent {
                key: "alpha",
                supported: true,
                multiplier: 1,
                records: vec![alpha_record],
                trace: trace.clone(),
            },
            FakeAgent {
                key: "beta",
                supported: true,
                multiplier: 1,
                records: vec![beta_record],
                trace: trace.clone(),
            },
            FakeAgent {
                key: "gamma",
                supported: true,
                multiplier: 1,
                records: vec![gamma_record],
                trace: trace.clone(),
            },
        ],
    );
    let mut host = directory.host();
    start(&mut host, &directory, &f, &alpha_session, "alpha");
    start(&mut host, &directory, &f, &beta_session, "beta");
    start(&mut host, &directory, &f, &gamma_session, "gamma");

    let batch = accounted(&mut host, 3, 100);
    assert_eq!(
        batch.envelopes,
        vec![alpha_envelope, beta_envelope],
        "the valid prefix and the marked suffix stay in order"
    );
    assert_eq!(batch.examined_records, 2);
    assert_eq!(batch.examined_source_bytes, 2);
    assert!(batch.contract_violation);
    assert!(!batch.drained);
    assert_eq!(
        accounted_calls(&trace),
        vec![("alpha".into(), 1, 100), ("beta".into(), 1, 99)],
        "gamma is not polled after the marked batch"
    );

    let next = accounted(&mut host, 3, 100);
    assert_eq!(
        next.envelopes,
        vec![gamma_envelope],
        "the cursor advanced exactly one child"
    );
    assert!(!next.contract_violation);
}

#[test]
fn accounted_positive_charge_without_records_marks_and_stops_after_prefix() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    trace
        .accounted_replies
        .lock()
        .unwrap()
        .entry("beta")
        .or_default()
        .push_back(AccountedReply {
            examined_source_bytes: Some(1),
            ..AccountedReply::default()
        });
    let producer = ObservationProducer::default();
    let alpha_session = SessionId::new("alpha-session");
    let beta_session = SessionId::new("beta-session");
    let gamma_session = SessionId::new("gamma-session");
    let (alpha_record, alpha_envelope) = single(&producer, &alpha_session, 7, "alpha-1");
    let directory = build_directory(
        &f,
        vec![
            FakeAgent {
                key: "alpha",
                supported: true,
                multiplier: 1,
                records: vec![alpha_record],
                trace: trace.clone(),
            },
            FakeAgent {
                key: "beta",
                supported: true,
                multiplier: 1,
                records: Vec::new(),
                trace: trace.clone(),
            },
            FakeAgent {
                key: "gamma",
                supported: true,
                multiplier: 1,
                records: vec![single(&producer, &gamma_session, 7, "gamma-1").0],
                trace: trace.clone(),
            },
        ],
    );
    let mut host = directory.host();
    start(&mut host, &directory, &f, &alpha_session, "alpha");
    start(&mut host, &directory, &f, &beta_session, "beta");
    start(&mut host, &directory, &f, &gamma_session, "gamma");

    let batch = accounted(&mut host, 3, 100);
    assert_eq!(
        batch.envelopes,
        vec![alpha_envelope],
        "the queried child's output survives the marked child"
    );
    assert_eq!(batch.examined_records, 1);
    assert_eq!(batch.examined_source_bytes, 2);
    assert!(batch.contract_violation);
    assert!(!batch.drained);
    assert!(!batch.respects_limits(3, 100, 1));
    assert_eq!(
        accounted_calls(&trace),
        vec![("alpha".into(), 1, 100), ("beta".into(), 1, 99)],
        "a charged batch without an examined record stops before gamma"
    );
}

#[test]
fn accounted_invalid_child_saturates_reported_source_bytes() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    trace
        .accounted_replies
        .lock()
        .unwrap()
        .entry("beta")
        .or_default()
        .push_back(AccountedReply {
            examined_source_bytes: Some(usize::MAX),
            ..AccountedReply::default()
        });
    let producer = ObservationProducer::default();
    let alpha_session = SessionId::new("alpha-session");
    let beta_session = SessionId::new("beta-session");
    let (alpha_record, alpha_envelope) = single(&producer, &alpha_session, 8, "alpha-1");
    let directory = build_directory(
        &f,
        vec![
            FakeAgent {
                key: "alpha",
                supported: true,
                multiplier: 1,
                records: vec![alpha_record],
                trace: trace.clone(),
            },
            FakeAgent {
                key: "beta",
                supported: true,
                multiplier: 1,
                records: Vec::new(),
                trace: trace.clone(),
            },
        ],
    );
    let mut host = directory.host();
    start(&mut host, &directory, &f, &alpha_session, "alpha");
    start(&mut host, &directory, &f, &beta_session, "beta");

    let batch = accounted(&mut host, 2, usize::MAX);
    assert_eq!(batch.envelopes, vec![alpha_envelope]);
    assert_eq!(batch.examined_records, 1);
    assert_eq!(batch.examined_source_bytes, usize::MAX);
    assert!(batch.contract_violation);
    assert!(!batch.drained);
    assert_eq!(
        accounted_calls(&trace),
        vec![
            ("alpha".into(), 1, usize::MAX),
            ("beta".into(), 1, usize::MAX - 1)
        ]
    );
}
