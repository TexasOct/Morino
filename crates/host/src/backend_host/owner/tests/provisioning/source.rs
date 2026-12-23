//! A synchronous, closeable fixture source. Every publisher takes `state`;
//! exact stop closes that capability before a later poll can certify drain.
//! This proves this in-memory source only, not OS/native process drain.

use std::collections::HashMap;

use octarium_agent_protocol::{
    AgentLaunchRequest, AgentStartError, AgentStartResult, ExtensionReply, QueueCustody, Receipt,
    SessionIntent,
};

use super::*;
use crate::runtime::AgentEnvelope;

type Key = (SessionId, u64);

#[derive(Default)]
struct Generation {
    closed: bool,
    polled_after_close: bool,
    pins: usize,
}

#[derive(Clone, Default)]
pub(super) struct Source(Arc<Mutex<HashMap<Key, Generation>>>);

impl Source {
    pub(super) fn publish(&self, trace: &Mutex<Trace>, event: octarium_pi::process::RuntimeEvent) {
        let state = self.0.lock().unwrap();
        let key = (event.session_id.clone(), event.generation);
        assert!(
            state.get(&key).is_some_and(|generation| !generation.closed),
            "an original source cannot publish after close"
        );
        trace.lock().unwrap().events.push_back(event);
    }
}

pub(super) struct RuntimeSource {
    pub(super) runtime: Runtime,
    pub(super) source: Source,
}

impl QueueCustody for RuntimeSource {
    fn reserve(&mut self, id: &SessionId, generation: u64) -> bool {
        let mut state = self.source.0.lock().unwrap();
        let Some(source) = state.get_mut(&(id.clone(), generation)) else {
            return false;
        };
        if source.closed {
            return false;
        }
        source.pins += 1;
        true
    }

    fn drained(&mut self, id: &SessionId, generation: u64) -> bool {
        self.source
            .0
            .lock()
            .unwrap()
            .get(&(id.clone(), generation))
            .is_some_and(|source| source.pins > 0 && source.closed && source.polled_after_close)
    }

    fn release(&mut self, id: &SessionId, generation: u64) {
        let mut state = self.source.0.lock().unwrap();
        let source = state.get_mut(&(id.clone(), generation)).unwrap();
        source.pins = source.pins.checked_sub(1).expect("balanced source pin");
    }
}

impl AgentRuntimeHost for RuntimeSource {
    fn queue_custody(&mut self) -> Option<&mut dyn QueueCustody> {
        Some(self)
    }

    fn status(&self, id: &SessionId) -> AgentStatus {
        self.runtime.status(id)
    }

    fn start(&mut self, request: AgentLaunchRequest) -> Result<AgentStartResult, AgentStartError> {
        let id = request.session.clone();
        let mut state = self.source.0.lock().unwrap();
        let result = self.runtime.start(request)?;
        let AgentStatus::Running { generation } = self.runtime.status(&id) else {
            panic!("fixture start must attach its exact source");
        };
        assert!(
            state
                .insert((id, generation), Generation::default())
                .is_none()
        );
        Ok(result)
    }

    fn send(
        &mut self,
        id: &SessionId,
        command: SessionIntent,
    ) -> Result<Receipt, AgentCommandError> {
        let state = self.source.0.lock().unwrap();
        let AgentStatus::Running { generation } = self.runtime.status(id) else {
            panic!("fixture send requires its live source");
        };
        assert!(!state[&(id.clone(), generation)].closed);
        // Runtime::send publishes synchronously; no independent producer can
        // outlive this lock or enqueue output after stop has closed the source.
        self.runtime.send(id, command)
    }

    fn extension_response_typed(
        &mut self,
        id: &SessionId,
        reply: ExtensionReply,
    ) -> Result<(), AgentCommandError> {
        self.runtime.extension_response_typed(id, reply)
    }

    fn stop(&mut self, id: &SessionId, timeout: Duration) -> AgentStopOutcome {
        let mut state = self.source.0.lock().unwrap();
        let outcome = self.runtime.stop(id, timeout);
        if let AgentStopOutcome::Stopped {
            session_id,
            generation,
            ..
        } = &outcome
        {
            assert_eq!(session_id, id);
            let source = state.get_mut(&(session_id.clone(), *generation)).unwrap();
            source.closed = true;
            source.polled_after_close = false;
        }
        outcome
    }

    fn poll(&mut self) -> Vec<AgentEnvelope> {
        let mut state = self.source.0.lock().unwrap();
        let events = self.runtime.poll();
        let trace = self.runtime.trace.lock().unwrap();
        for ((id, generation), source) in state.iter_mut() {
            if source.closed {
                // Preserve and return original frames; held frames still block
                // a drain proof even when they are not returned in this batch.
                source.polled_after_close = !trace
                    .events
                    .iter()
                    .chain(&trace.held_history)
                    .any(|event| event.session_id == *id && event.generation == *generation);
            }
        }
        events
    }
}
