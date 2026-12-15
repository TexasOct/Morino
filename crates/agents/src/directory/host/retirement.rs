//! Failed startup keeps its original child and generation until physical drain.
//!
//! A failed native confirmation cannot turn a created process into an unowned
//! error. Stop is initiated once by the blocking startup worker, never by poll.
use std::time::Duration;

use octarium_agent_protocol::{AgentKey, AgentStatus};
use octarium_domain::SessionId;

use super::DirectoryHost;

pub(super) const MAX_FAILED_STARTS: usize = 256;

pub(super) struct FailedStart {
    pub agent: AgentKey,
    pub generation: u64,
    pub custody: bool,
}

impl DirectoryHost {
    pub(super) fn retire_failed_start(
        &mut self,
        id: SessionId,
        agent: AgentKey,
        generation: u64,
        custody: bool,
    ) {
        // Install ownership before the fallible physical stop. Neither a
        // timeout nor an absent custody port permits forgetting this process.
        self.failed_starts.insert(
            id.clone(),
            FailedStart {
                agent: agent.clone(),
                generation,
                custody,
            },
        );
        if let Some(host) = self.hosts.get_mut(&agent) {
            let _ = host.stop(&id, Duration::from_secs(1));
        }
    }

    pub(super) fn reap_failed_starts(&mut self) {
        self.failed_starts.retain(|id, failed| {
            let Some(host) = self.hosts.get_mut(&failed.agent) else {
                return true;
            };
            if !failed.custody || !matches!(host.status(id), AgentStatus::NotRunning) {
                return true;
            }
            let Some(port) = host.queue_custody() else {
                return true;
            };
            if !port.drained(id, failed.generation) {
                return true;
            }
            port.release(id, failed.generation);
            false
        });
    }
}
