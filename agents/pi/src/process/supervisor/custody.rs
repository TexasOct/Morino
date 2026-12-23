use octarium_agent_protocol::QueueCustody;
use octarium_domain::SessionId;

use super::{MAX_RUNTIME_SLOTS, RuntimeSupervisor};

impl QueueCustody for RuntimeSupervisor {
    fn reserve(&mut self, id: &SessionId, generation: u64) -> bool {
        let key = (id.clone(), generation);
        if self.queue_response_custody.contains_key(&key) {
            let mut pins = self
                .event_tx
                .queue_response_pins
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let count = pins.entry(key).or_default();
            let Some(next) = count.checked_add(1) else {
                return false;
            };
            *count = next;
            return true;
        }
        if self.queue_response_custody.len() >= MAX_RUNTIME_SLOTS
            || self
                .runtimes
                .get(id)
                .is_none_or(|h| h.generation != generation)
        {
            return false;
        }
        self.event_tx
            .queue_response_pins
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(key.clone(), 1);
        self.queue_response_custody.insert(key, false);
        true
    }

    fn drained(&mut self, id: &SessionId, generation: u64) -> bool {
        self.queue_response_custody.get(&(id.clone(), generation)) == Some(&true)
    }

    fn release(&mut self, id: &SessionId, generation: u64) {
        let key = (id.clone(), generation);
        let mut pins = self
            .event_tx
            .queue_response_pins
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if let Some(count) = pins.get_mut(&key) {
            *count -= 1;
            if *count == 0 {
                pins.remove(&key);
                self.queue_response_custody.remove(&key);
            }
        }
    }
}
