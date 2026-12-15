use std::collections::{HashMap, VecDeque};

use octarium_api::{identity::RequestId, requests::RetainedOutcome};

use crate::OUTCOME_CAPACITY;

/// Bounded retained request outcomes. Absent outcomes are reported as expired.
pub(in crate::backend) struct OutcomesState {
    pub(in crate::backend) outcomes: HashMap<RequestId, RetainedOutcome>,
    pub(in crate::backend) order: VecDeque<RequestId>,
}

impl OutcomesState {
    pub(in crate::backend) fn retain(&mut self, id: RequestId, outcome: RetainedOutcome) {
        if self.outcomes.insert(id.clone(), outcome).is_none() {
            self.order.push_back(id);
        }
        while self.order.len() > OUTCOME_CAPACITY {
            if let Some(evicted) = self.order.pop_front() {
                self.outcomes.remove(&evicted);
            }
        }
    }

    pub(in crate::backend) fn remove(&mut self, id: &RequestId) {
        self.outcomes.remove(id);
        self.order.retain(|known| known != id);
    }

    pub(in crate::backend) fn get(&self, id: &RequestId) -> Option<&RetainedOutcome> {
        self.outcomes.get(id)
    }
}
