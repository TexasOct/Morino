//! Owns background workspace opens and their handoff to foreground selection.
use std::{
    collections::{HashMap, HashSet, VecDeque},
    time::{Duration, Instant},
};

use octarium_api::{BackendId, ServiceId, WorkspaceKey};
use octarium_ui_core::runtime::{
    scope::PrewarmTarget,
    worker::{WorkerEvent, WorkerHost},
};

use crate::registry::{ProjectRow, WorkspaceRow};
use crate::selection::{Opening, SelectionRequest};
use crate::workers::WorkspaceWorkers;

const CONCURRENT: usize = 2;
const RETAINED: usize = 2;
pub const PREWARM_SETTLE_TIMEOUT: Duration = Duration::from_secs(2);

pub struct PrewarmResources {
    features_settled: bool,
    deadline: Instant,
}

impl PrewarmResources {
    pub fn start(
        target: &PrewarmTarget<'_>,
        workers: &mut WorkspaceWorkers,
        host: &mut dyn WorkerHost,
    ) -> Self {
        workers.event(WorkerEvent::PrewarmStart { target }, host);
        Self {
            features_settled: false,
            deadline: Instant::now() + PREWARM_SETTLE_TIMEOUT,
        }
    }

    pub fn settled(&self) -> bool {
        self.features_settled
    }

    pub fn poll(
        &mut self,
        workspace: &WorkspaceKey,
        service: &ServiceId,
        workers: &mut WorkspaceWorkers,
        host: &mut dyn WorkerHost,
    ) -> bool {
        if Instant::now() >= self.deadline {
            self.cancel(workspace, service, workers, host);
            return true;
        }
        workers.event(WorkerEvent::PrewarmPoll { workspace, service }, host);
        self.features_settled = !workers.poll(host);
        self.features_settled
    }

    pub fn cancel(
        &mut self,
        workspace: &WorkspaceKey,
        service: &ServiceId,
        workers: &mut WorkspaceWorkers,
        host: &mut dyn WorkerHost,
    ) {
        workers.event(WorkerEvent::PrewarmCancel { workspace, service }, host);
        self.features_settled = true;
    }
}

/// Rank reachable workspaces by activity, preserving registry order on ties.
/// The first row for a workspace key determines eligibility.
pub fn candidates<'a, C>(
    rows: impl IntoIterator<Item = &'a WorkspaceRow>,
    projects: impl Fn(&BackendId) -> &'a [ProjectRow],
    mut route: impl FnMut(&BackendId) -> Option<(C, ServiceId)>,
    running: impl Fn(&WorkspaceKey) -> usize,
) -> Vec<(&'a WorkspaceRow, C, ServiceId)> {
    let mut seen = HashSet::new();
    let mut candidates: Vec<_> = rows
        .into_iter()
        .filter_map(|row| {
            if !seen.insert(&row.key)
                || projects(&row.key.backend)
                    .iter()
                    .any(|project| project.id == row.project_id && project.archived)
            {
                return None;
            }
            let (control, daemon) = route(&row.key.backend)?;
            (daemon.backend == row.key.backend).then_some((row, control, daemon))
        })
        .collect();
    candidates.sort_by_key(|(row, _, _)| std::cmp::Reverse(running(&row.key)));
    candidates
}

pub struct Prewarm<O> {
    next: u64,
    attempted: HashMap<WorkspaceKey, ServiceId>,
    acquiring: HashMap<WorkspaceKey, Acquire>,
    ready: VecDeque<Ready<O>>,
}

impl<O> Default for Prewarm<O> {
    fn default() -> Self {
        Self {
            next: 0,
            attempted: HashMap::new(),
            acquiring: HashMap::new(),
            ready: VecDeque::new(),
        }
    }
}

struct Ready<O> {
    key: WorkspaceKey,
    daemon: ServiceId,
    observation: O,
    settled: bool,
}

struct Acquire {
    ticket: u64,
    selection: Option<SelectionRequest>,
}

pub enum Claim<O> {
    Miss(SelectionRequest),
    Pending,
    Ready(SelectionRequest, O),
}

pub enum Completion {
    Discard,
    Foreground(SelectionRequest),
    Background,
}

impl<O> Prewarm<O> {
    pub fn admit(
        &mut self,
        key: &WorkspaceKey,
        daemon: &ServiceId,
        selected: Option<&WorkspaceKey>,
    ) -> Option<u64> {
        if selected == Some(key)
            || self.attempted.contains_key(key)
            || self.acquiring.len() + self.ready.iter().filter(|ready| !ready.settled).count()
                >= CONCURRENT
        {
            return None;
        }
        self.next += 1;
        self.attempted.insert(key.clone(), daemon.clone());
        self.acquiring.insert(
            key.clone(),
            Acquire {
                ticket: self.next,
                selection: None,
            },
        );
        Some(self.next)
    }

    pub fn claim(
        &mut self,
        selection: SelectionRequest,
        daemon: &ServiceId,
        live: impl FnOnce(&O) -> bool,
    ) -> Claim<O> {
        let key = &selection.key;
        if self.attempted.get(key) != Some(daemon) {
            return Claim::Miss(selection);
        }
        if let Some(acquire) = self.acquiring.get_mut(key) {
            acquire.selection = Some(selection);
            return Claim::Pending;
        }
        if let Some(index) = self
            .ready
            .iter()
            .position(|candidate| &candidate.key == key)
            && let Some(ready) = self.ready.remove(index)
            && live(&ready.observation)
        {
            return Claim::Ready(selection, ready.observation);
        }
        Claim::Miss(selection)
    }

    /// A reconnect aborts the executor tasks. Results already queued still own
    /// their observation and must pass the usual completion checks.
    pub fn cancel_pending(&mut self, queued: impl Fn(&WorkspaceKey, u64) -> bool) {
        self.acquiring.retain(|key, acquisition| {
            if queued(key, acquisition.ticket) {
                true
            } else {
                self.attempted.remove(key);
                false
            }
        });
    }

    pub fn complete(
        &mut self,
        key: &WorkspaceKey,
        daemon: &ServiceId,
        ticket: u64,
        opening: Opening<'_>,
        current_daemon: Option<&ServiceId>,
    ) -> Completion {
        if self.attempted.get(key) != Some(daemon)
            || self
                .acquiring
                .get(key)
                .is_none_or(|entry| entry.ticket != ticket)
        {
            return Completion::Discard;
        }
        let entry = self
            .acquiring
            .remove(key)
            .expect("matched acquisition ticket");
        if let Some(selection) = entry
            .selection
            .filter(|selection| opening.accepts(selection))
        {
            return Completion::Foreground(selection);
        }
        if current_daemon == Some(daemon) {
            Completion::Background
        } else {
            Completion::Discard
        }
    }

    pub fn retain(&mut self, key: WorkspaceKey, daemon: ServiceId, observation: O) {
        self.ready.push_back(Ready {
            key,
            daemon,
            observation,
            settled: false,
        });
    }

    /// Poll the host's feature warmups with their original observation. Stale,
    /// closed (`None`), and overflow settled observations are all returned in
    /// `evicted` so the caller can broadcast `WorkerEvent::PrewarmCancel`.
    pub fn poll_ready(
        &mut self,
        current: impl Fn(&WorkspaceKey, &ServiceId) -> bool,
        mut poll: impl FnMut(&mut O) -> Option<bool>,
        running: impl Fn(&WorkspaceKey) -> bool,
    ) -> Vec<O> {
        let mut evicted = Vec::new();
        let previous = std::mem::take(&mut self.ready);
        for mut ready in previous {
            if !current(&ready.key, &ready.daemon) {
                evicted.push(ready.observation);
                continue;
            }
            let Some(settled) = poll(&mut ready.observation) else {
                evicted.push(ready.observation);
                continue;
            };
            ready.settled = settled;
            self.ready.push_back(ready);
        }
        self.attempted
            .retain(|key, daemon| self.acquiring.contains_key(key) || current(key, daemon));
        while self.ready.iter().filter(|ready| ready.settled).count() > RETAINED {
            let (index, _) = self
                .ready
                .iter()
                .enumerate()
                .filter(|(_, ready)| ready.settled)
                .min_by_key(|(_, ready)| running(&ready.key))
                .expect("settled observation");
            evicted.push(
                self.ready
                    .remove(index)
                    .expect("matched observation")
                    .observation,
            );
        }
        evicted
    }
}

#[cfg(test)]
mod tests;
