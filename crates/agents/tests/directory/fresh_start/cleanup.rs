//! The real directory retains a failed generation while its child drains.
use std::sync::atomic::{AtomicBool, AtomicUsize};

use super::*;

#[derive(Default)]
struct State {
    stopped: AtomicBool,
    drained: AtomicBool,
    pins: AtomicUsize,
    stops: AtomicUsize,
}
struct Product {
    fake: Arc<Fake>,
    state: Arc<State>,
}
impl AgentFactory for Product {
    fn host(&self) -> Box<dyn AgentRuntimeHost> {
        Box::new(Controlled {
            inner: self.fake.host(),
            state: self.state.clone(),
            generation: None,
        })
    }
}
struct Controlled {
    inner: Box<dyn AgentRuntimeHost>,
    state: Arc<State>,
    generation: Option<u64>,
}
impl AgentRuntimeHost for Controlled {
    fn status(&self, id: &SessionId) -> AgentStatus {
        if self.generation.is_some() && self.state.stopped.load(Ordering::SeqCst) {
            AgentStatus::NotRunning
        } else {
            self.inner.status(id)
        }
    }
    fn start(&mut self, request: AgentLaunchRequest) -> Result<AgentStartResult, AgentStartError> {
        let result = self.inner.start(request)?;
        self.generation = Some(result.generation);
        Ok(result)
    }
    fn send(
        &mut self,
        id: &SessionId,
        intent: SessionIntent,
    ) -> Result<Receipt, AgentCommandError> {
        self.inner.send(id, intent)
    }
    fn extension_response_typed(
        &mut self,
        id: &SessionId,
        reply: ExtensionReply,
    ) -> Result<(), AgentCommandError> {
        self.inner.extension_response_typed(id, reply)
    }
    fn stop(&mut self, id: &SessionId, _: Duration) -> AgentStopOutcome {
        self.state.stops.fetch_add(1, Ordering::SeqCst);
        AgentStopOutcome::TimedOut {
            session_id: id.clone(),
            generation: self.generation.unwrap(),
        }
    }
    fn poll(&mut self) -> Vec<AgentEnvelope> {
        self.inner.poll()
    }
    fn bounded_poll(&mut self) -> Option<&mut dyn BoundedPoll> {
        Some(self)
    }
    fn queue_custody(&mut self) -> Option<&mut dyn QueueCustody> {
        Some(self)
    }
}
impl BoundedPoll for Controlled {
    fn max_envelopes_per_record(&self) -> usize {
        1
    }
    fn poll(&mut self, _: usize) -> Vec<AgentEnvelope> {
        Vec::new()
    }
    fn poll_with_status(&mut self, _: usize) -> BoundedPollBatch {
        BoundedPollBatch {
            envelopes: Vec::new(),
            drained: true,
        }
    }
}
impl QueueCustody for Controlled {
    fn reserve(&mut self, _: &SessionId, generation: u64) -> bool {
        if self.generation != Some(generation) {
            return false;
        }
        self.state.pins.fetch_add(1, Ordering::SeqCst);
        true
    }
    fn drained(&mut self, _: &SessionId, generation: u64) -> bool {
        self.generation == Some(generation)
            && self.state.pins.load(Ordering::SeqCst) > 0
            && self.state.drained.load(Ordering::SeqCst)
    }
    fn release(&mut self, _: &SessionId, generation: u64) {
        assert_eq!(self.generation, Some(generation));
        assert!(self.state.pins.fetch_sub(1, Ordering::SeqCst) > 0);
    }
}

#[test]
fn failed_fresh_confirmation_retains_custody_until_stopped_and_drained() {
    for bounded in [false, true] {
        let f = fixture();
        let trace = Arc::new(Trace::default());
        let state = Arc::new(State::default());
        let fake = Arc::new(Fake {
            key: "pi",
            saved: Vec::new(),
            trace: trace.clone(),
        });
        let mut registry = AgentRegistry::new();
        registry
            .register(
                AgentRegistration::new(
                    fake.clone(),
                    Arc::new(Product {
                        fake: fake.clone(),
                        state: state.clone(),
                    }),
                )
                .with_catalog(fake),
            )
            .unwrap();
        let directory = AgentDirectory::new(registry, AgentKey::new("pi"))
            .unwrap()
            .scoped(f.registry.clone(), f.workspace.clone());
        let id = SessionId::new("failed-fresh-generation");
        let (_, epoch) = f
            .registry
            .bind_session_launch(&f.workspace.workspace, id.clone(), Some("pi"), "pi")
            .unwrap();
        let native = NativeSessionIdentity::new(
            SessionId::new("competing"),
            NativeSessionRef::opaque("pi", "competing"),
        );
        let binding = SessionBinding::new(
            id.clone(),
            f.workspace.workspace.clone(),
            AgentKey::new("pi"),
            native,
        );
        let expected = binding.clone();
        let store = f.registry.clone();
        *trace.before_ready.lock().unwrap() = Some(Box::new(move || {
            store.confirm_session_launch(binding, epoch).unwrap()
        }));
        let mut host = directory.host();
        let mut request = AgentLaunchRequest::new(id.clone(), &f.root);
        request.fresh_membership_epoch = Some(epoch);
        assert!(host.start(request).is_err());
        assert_eq!(state.pins.load(Ordering::SeqCst), 1);
        assert_eq!(state.stops.load(Ordering::SeqCst), 1);
        // A failed start never returned a generation to an external owner.
        // Its private pin cannot be borrowed or released through that port.
        {
            let custody = host.queue_custody().unwrap();
            assert!(!custody.reserve(&id, 1));
            custody.release(&id, 1);
            assert!(!custody.drained(&id, 1));
        }
        assert_eq!(state.pins.load(Ordering::SeqCst), 1);
        let poll = |host: &mut Box<dyn AgentRuntimeHost>| {
            if bounded {
                host.bounded_poll().unwrap().poll_with_status(1);
            } else {
                host.poll();
            }
        };
        poll(&mut host);
        assert!(matches!(
            host.status(&id),
            AgentStatus::Stopping { generation: 1 }
        ));
        state.stopped.store(true, Ordering::SeqCst);
        poll(&mut host);
        assert!(matches!(
            host.status(&id),
            AgentStatus::Stopping { generation: 1 }
        ));
        assert_eq!(
            state.pins.load(Ordering::SeqCst),
            1,
            "NotRunning is not output drain"
        );
        state.drained.store(true, Ordering::SeqCst);
        host.bounded_poll().unwrap().poll_with_status(0);
        assert!(
            matches!(host.status(&id), AgentStatus::Stopping { generation: 1 }),
            "zero-budget polling is a strict no-op"
        );
        poll(&mut host);
        assert!(matches!(host.status(&id), AgentStatus::NotRunning));
        assert_eq!(state.pins.load(Ordering::SeqCst), 0);
        assert_eq!(
            state.stops.load(Ordering::SeqCst),
            1,
            "poll must never issue blocking stop"
        );
        assert_eq!(f.registry.session_binding(&id), Some(expected));
    }
}
