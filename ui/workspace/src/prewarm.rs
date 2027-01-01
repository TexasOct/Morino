//! Owns background workspace opens and their handoff to foreground selection.
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet, VecDeque},
    time::{Duration, Instant},
};

use morino_api::{BackendId, ServiceId, WorkspaceKey};
use morino_ui_core::runtime::{
    scope::PrewarmTarget,
    worker::{WorkerEvent, WorkerHost},
};

use crate::{
    registry::{ProjectRow, WorkspaceRow},
    selection::{Opening, SelectionRequest},
    workers::WorkspaceWorkers,
};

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
    candidates.sort_by_key(|(row, _, _)| Reverse(running(&row.key)));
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

    pub fn evict_workspace(&mut self, key: &WorkspaceKey) -> (bool, Option<O>) {
        self.attempted.remove(key);
        let had_acquiring = self.acquiring.remove(key).is_some();
        let evicted = self
            .ready
            .iter()
            .position(|entry| &entry.key == key)
            .and_then(|index| self.ready.remove(index))
            .map(|entry| entry.observation);
        (had_acquiring, evicted)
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
mod tests {
    use std::path::Path;

    use morino_domain::workspace::{ProjectId, WorkspaceId};

    use super::*;

    #[test]
    fn candidates_preserve_first_row_eligibility_and_order_equal_activity() {
        let row = |backend: &str, workspace: &str, root: &str| WorkspaceRow {
            key: WorkspaceKey {
                backend: BackendId::parse(backend).unwrap(),
                workspace: WorkspaceId::parse(workspace).unwrap(),
            },
            title: workspace.into(),
            project: root.into(),
            project_id: ProjectId::from_persisted_path(Path::new(root)).unwrap(),
            checkout: None,
            naming: None,
        };
        let archived = row("local", "duplicate", "/tmp/archived");
        let duplicate = row("local", "duplicate", "/tmp/active");
        let idle = row("local", "shared", "/tmp/active");
        let remote = row("remote", "shared", "/tmp/active");
        let tied = row("local", "active", "/tmp/active");
        let wrong_route = row("foreign", "active", "/tmp/active");
        let projects = [ProjectRow {
            id: archived.project_id.clone(),
            title: "Archived".into(),
            archived: true,
            version: None,
        }];
        let picked = candidates(
            [&archived, &duplicate, &idle, &remote, &tied, &wrong_route],
            |_| &projects,
            |backend| {
                let (lane, epoch, owner) = if backend == &remote.key.backend {
                    ("remote", 9, &remote.key.backend)
                } else {
                    ("local", 7, &idle.key.backend)
                };
                Some((
                    lane,
                    ServiceId {
                        backend: owner.clone(),
                        epoch,
                    },
                ))
            },
            |key| usize::from(key != &idle.key),
        );
        let actual: Vec<_> = picked
            .iter()
            .map(|(row, lane, daemon)| (&row.key, *lane, daemon.epoch))
            .collect();
        assert_eq!(
            actual,
            [
                (&remote.key, "remote", 9),
                (&tied.key, "local", 7),
                (&idle.key, "local", 7)
            ]
        );
    }

    fn source(epoch: u128) -> (WorkspaceKey, ServiceId) {
        let backend = morino_api::BackendId::parse("prewarm-test").unwrap();
        let key = WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::parse("target").unwrap(),
        };
        (key, ServiceId { backend, epoch })
    }

    fn selection(key: &WorkspaceKey, request: u64) -> SelectionRequest {
        SelectionRequest {
            key: key.clone(),
            request,
            hints: vec![],
        }
    }

    fn opening(key: &WorkspaceKey, request: u64) -> Opening<'_> {
        Opening {
            admitted_request: request,
            worker_request: request,
            target: Some(key),
        }
    }

    #[test]
    fn clicking_an_acquiring_workspace_transfers_the_existing_task() {
        let (key, daemon) = source(1);
        let mut prewarm = Prewarm::<()>::default();
        let ticket = prewarm.admit(&key, &daemon, None).unwrap();
        assert!(matches!(
            prewarm.claim(selection(&key, 4), &daemon, |_| true),
            Claim::Pending
        ));
        assert!(matches!(
            prewarm.complete(&key, &daemon, ticket, opening(&key, 4), Some(&daemon)),
            Completion::Foreground(SelectionRequest { request: 4, .. })
        ));
    }

    #[test]
    fn old_completion_cannot_claim_a_replacement_acquire() {
        let (key, old) = source(1);
        let (_, current) = source(2);
        let mut prewarm = Prewarm::<()>::default();
        let first = prewarm.admit(&key, &old, None).unwrap();
        assert!(matches!(
            prewarm.complete(&key, &old, first, opening(&key, 4), Some(&current)),
            Completion::Discard
        ));
        prewarm.poll_ready(|_, daemon| daemon == &current, |_| Some(true), |_| false);
        let second = prewarm.admit(&key, &current, None).unwrap();
        assert!(matches!(
            prewarm.claim(selection(&key, 4), &old, |_| true),
            Claim::Miss(_)
        ));
        assert!(matches!(
            prewarm.claim(selection(&key, 5), &current, |_| true),
            Claim::Pending
        ));
        assert!(matches!(
            prewarm.complete(&key, &old, first, opening(&key, 4), Some(&current)),
            Completion::Discard
        ));
        assert!(matches!(
            prewarm.complete(&key, &current, second, opening(&key, 5), Some(&current)),
            Completion::Foreground(SelectionRequest { request: 5, .. })
        ));
    }

    #[test]
    fn same_key_new_request_cannot_inherit_an_unclaimed_prewarm_completion() {
        let (key, daemon) = source(1);
        let mut prewarm = Prewarm::<()>::default();
        let ticket = prewarm.admit(&key, &daemon, None).unwrap();
        assert!(matches!(
            prewarm.claim(selection(&key, 1), &daemon, |_| true),
            Claim::Pending
        ));
        assert!(matches!(
            prewarm.complete(&key, &daemon, ticket, opening(&key, 3), Some(&daemon)),
            Completion::Background
        ));
    }

    #[test]
    fn reconnect_reclaims_cancelled_slots_and_preserves_queued_completions() {
        let (key, daemon) = source(1);
        let other = WorkspaceKey {
            workspace: WorkspaceId::parse("other").unwrap(),
            ..key.clone()
        };
        let mut prewarm = Prewarm::<()>::default();
        let cancelled = prewarm.admit(&key, &daemon, None).unwrap();
        let queued = prewarm.admit(&other, &daemon, None).unwrap();
        prewarm.cancel_pending(|key, ticket| key == &other && ticket == queued);
        let replacement = prewarm.admit(&key, &daemon, None).unwrap();
        assert_ne!(replacement, cancelled);
        assert!(matches!(
            prewarm.complete(&key, &daemon, cancelled, opening(&key, 3), Some(&daemon)),
            Completion::Discard
        ));
        assert!(matches!(
            prewarm.complete(&other, &daemon, queued, opening(&key, 3), Some(&daemon)),
            Completion::Background
        ));
    }

    #[test]
    fn prewarm_resources_settles_and_cancels_at_deadline() {
        use std::sync::Arc;

        use morino_ui_core::runtime::{
            tasks::{FeatureTasks, TaskRunner},
            worker::WorkerPlugin,
        };
        use tokio::sync::Notify;

        #[derive(Default)]
        struct TestWorker {
            polls_remaining: usize,
        }

        impl WorkerPlugin for TestWorker {
            fn id(&self) -> &'static str {
                "prewarm-test-worker"
            }

            fn event(&mut self, _event: WorkerEvent<'_>, _host: &mut dyn WorkerHost) {}

            fn poll(&mut self, _host: &mut dyn WorkerHost) -> bool {
                if self.polls_remaining > 0 {
                    self.polls_remaining -= 1;
                    true
                } else {
                    false
                }
            }
        }

        struct DummyHost {
            tasks: TaskRunner,
        }

        impl DummyHost {
            fn new() -> Self {
                Self {
                    tasks: TaskRunner::new(Arc::new(Notify::new())),
                }
            }
        }

        impl WorkerHost for DummyHost {
            fn request(&self) -> u64 {
                1
            }

            fn stopping(&self) -> bool {
                false
            }

            fn tasks(&mut self) -> &mut dyn FeatureTasks {
                &mut self.tasks
            }

            fn wake_ui(&self) {}

            fn advance(
                &mut self,
                _next: u64,
                commit: &mut dyn FnMut() -> Result<(), String>,
            ) -> Result<(), String> {
                commit()
            }
        }

        let (key, daemon) = source(1);
        let mut host = DummyHost::new();
        let mut workers = WorkspaceWorkers::default();
        workers.register(Box::new(TestWorker { polls_remaining: 1 }));

        let mut resources = PrewarmResources {
            features_settled: false,
            deadline: Instant::now() + PREWARM_SETTLE_TIMEOUT,
        };
        assert!(!resources.settled());
        assert!(!resources.poll(&key, &daemon, &mut workers, &mut host));
        assert!(!resources.settled());
        assert!(resources.poll(&key, &daemon, &mut workers, &mut host));
        assert!(resources.settled());

        resources.deadline = Instant::now() - Duration::from_millis(1);
        resources.features_settled = false;
        assert!(resources.poll(&key, &daemon, &mut workers, &mut host));
        assert!(resources.settled());
    }

    #[test]
    fn poll_ready_returns_invalidated_and_closed_entries_in_evicted_and_caps_settled() {
        let backend = morino_api::BackendId::parse("prewarm-evict").unwrap();
        let ws = |name: &str| WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::parse(name).unwrap(),
        };
        let service = ServiceId {
            backend: backend.clone(),
            epoch: 1,
        };
        let mut prewarm = Prewarm::<&'static str>::default();
        for (name, tag) in [
            ("ws-invalid", "invalid"),
            ("ws-closed", "closed"),
            ("ws-1", "s1"),
            ("ws-2", "s2"),
            ("ws-3", "s3"),
        ] {
            prewarm.retain(ws(name), service.clone(), tag);
        }

        let evicted = prewarm.poll_ready(
            |key, _| key.workspace.as_str() != "ws-invalid",
            |obs| if *obs == "closed" { None } else { Some(true) },
            |_| false,
        );
        assert_eq!(evicted, vec!["invalid", "closed", "s1"]);
    }

    #[test]
    fn evict_workspace_removes_ready_acquiring_and_attempted_entries() {
        let (ready_key, daemon) = source(1);
        let mut acquiring_key = ready_key.clone();
        acquiring_key.workspace = WorkspaceId::parse("acquiring").unwrap();
        let mut prewarm = Prewarm::<&'static str>::default();

        // Retain a ready workspace and record it in `attempted`.
        let ready_ticket = prewarm.admit(&ready_key, &daemon, None).unwrap();
        assert!(matches!(
            prewarm.complete(
                &ready_key,
                &daemon,
                ready_ticket,
                opening(&ready_key, 1),
                Some(&daemon)
            ),
            Completion::Background
        ));
        prewarm.retain(ready_key.clone(), daemon.clone(), "ready-obs");
        let (had_acquiring, evicted) = prewarm.evict_workspace(&ready_key);
        assert!(!had_acquiring);
        assert_eq!(evicted, Some("ready-obs"));
        assert!(!prewarm.attempted.contains_key(&ready_key));
        assert!(prewarm.ready.is_empty());

        // Admit an in-flight acquiring workspace and evict it before completion.
        let acquiring_ticket = prewarm.admit(&acquiring_key, &daemon, None).unwrap();
        let (had_acquiring, evicted) = prewarm.evict_workspace(&acquiring_key);
        assert!(had_acquiring);
        assert_eq!(evicted, None);
        assert!(!prewarm.attempted.contains_key(&acquiring_key));
        assert!(!prewarm.acquiring.contains_key(&acquiring_key));
        assert!(matches!(
            prewarm.complete(
                &acquiring_key,
                &daemon,
                acquiring_ticket,
                opening(&acquiring_key, 2),
                Some(&daemon)
            ),
            Completion::Discard
        ));
    }
}
