//! Visibility-scoped observation and display cache for Git status.
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::Arc,
    task::Waker,
    time::{Duration, Instant},
};

use octarium_api::{ServiceId, WorkspaceKey, observe::resources::GitOverview};
use octarium_ui_core::ipc::{
    control_lane::ControlLane,
    request::{RequestError, Requests},
};

use crate::{
    ipc::overview::Overview,
    reader::{GitReader, OverviewDemand, WorkspaceGitSummary},
};

#[derive(PartialEq, Eq)]
pub struct OverviewKey {
    pub service: ServiceId,
    pub workspace: WorkspaceKey,
    pub root: PathBuf,
}

pub struct WorkspaceRegistration<'a> {
    requests: &'a Arc<Requests>,
    lane: &'a ControlLane,
    service: ServiceId,
    workspace: &'a WorkspaceKey,
}

pub fn register_workspace<'a>(
    requests: &'a Arc<Requests>,
    lane: &'a ControlLane,
    service: ServiceId,
    workspace: &'a WorkspaceKey,
) -> WorkspaceRegistration<'a> {
    WorkspaceRegistration {
        requests,
        lane,
        service,
        workspace,
    }
}

impl WorkspaceRegistration<'_> {
    pub(crate) fn open(self) -> Result<Overview, RequestError> {
        Overview::open(
            self.requests.clone(),
            self.lane,
            &self.service,
            self.workspace.clone(),
        )
    }

    pub fn prewarm(self, key: OverviewKey) -> Prewarm {
        Prewarm(self.open().ok().map(|stream| (key, stream)))
    }
}

/// A speculative stream can supply one cached baseline without granting intent authority.
pub struct Prewarm(Option<(OverviewKey, Overview)>);

impl Prewarm {
    pub fn is_settled(&self) -> bool {
        self.0.is_none()
    }

    pub fn cancel(&mut self) {
        self.0 = None;
    }

    pub fn poll(&mut self, cache: &mut OverviewCache, waker: &Waker) {
        let Some((key, mut stream)) = self.0.take() else {
            return;
        };
        match stream.poll_woken(waker) {
            Ok(Some(overview)) => {
                if matches!(overview, GitOverview::Repository { repository, .. } if repository.workspace_root == key.root)
                {
                    cache.replace(key, Some(Arc::new(overview.clone())));
                }
            }
            Err(_) => {}
            Ok(None) => self.0 = Some((key, stream)),
        }
    }
}

#[derive(Default)]
pub struct OverviewCache(VecDeque<(OverviewKey, Arc<GitOverview>, usize)>);

fn status_entries(overview: &GitOverview) -> usize {
    overview
        .status()
        .map_or(1, |status| status.paths.len().max(1))
}

impl OverviewCache {
    fn replace(&mut self, key: OverviewKey, value: Option<Arc<GitOverview>>) {
        const MAX_WORKSPACES: usize = 16;
        const MAX_TOTAL_STATUS_ENTRIES: usize = 50_000;
        self.replace_within(key, value, MAX_WORKSPACES, MAX_TOTAL_STATUS_ENTRIES);
    }

    fn replace_within(
        &mut self,
        key: OverviewKey,
        value: Option<Arc<GitOverview>>,
        max_workspaces: usize,
        max_total_entries: usize,
    ) {
        self.0.retain(|(saved, _, _)| saved != &key);
        if let Some(value) = value {
            let entries = status_entries(&value);
            self.0.push_back((key, value, entries));
            let mut total: usize = self.0.iter().map(|(_, _, n)| *n).sum();
            while (self.0.len() > max_workspaces || total > max_total_entries) && self.0.len() > 1 {
                if let Some((_, _, removed)) = self.0.pop_front() {
                    total = total.saturating_sub(removed);
                }
            }
        }
    }

    pub fn reveal(&self, key: &OverviewKey, reader: &mut GitReader) {
        reader.view.cached_overview = self
            .0
            .iter()
            .find(|(saved, _, _)| saved == key)
            .map(|(_, value, _)| value.clone());
        reader.view.overview_pending = reader.view.cached_overview.is_some();
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

pub(crate) fn is_recoverable_overview_error(error: &RequestError) -> bool {
    use octarium_api::ErrorCode;
    match error {
        RequestError::Closed(_) | RequestError::Timeout | RequestError::PendingFull { .. } => true,
        RequestError::Operation(backend) => matches!(
            backend.code,
            ErrorCode::Busy
                | ErrorCode::Backpressure
                | ErrorCode::QueueFull
                | ErrorCode::DeadlineExceeded
                | ErrorCode::Closed
        ),
        RequestError::Write(_) | RequestError::Decode(_) | RequestError::Unsupported(_) => false,
    }
}

#[derive(Default)]
pub struct Observation {
    generation: Option<u64>,
    stream: Option<Overview>,
    retry_at: Option<Instant>,
    failures: u32,
    reopen_requested: bool,
}

/// Facts from the host's captured workspace lane and foreground selection.
pub struct ObservationTurn<'a> {
    pub key: OverviewKey,
    pub request: u64,
    pub current_request: &'a dyn Fn() -> u64,
    pub waker: &'a Waker,
}

impl ObservationTurn<'_> {
    fn wanted(&self, demand: &OverviewDemand) -> Option<u64> {
        ((self.current_request)() == self.request)
            .then(|| demand.wanted(self.request, &self.key.service))
            .flatten()
    }
}

impl Observation {
    pub fn admits(&self, demand: &OverviewDemand, request: u64, service: &ServiceId) -> bool {
        let wanted = demand.wanted(request, service);
        wanted.is_some() && wanted == self.generation
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        self.stream.is_none().then_some(self.retry_at).flatten()
    }

    pub fn request_reopen(&mut self) {
        self.reopen_requested = true;
        self.retry_at = None;
    }

    fn schedule_retry(&mut self, now: Instant) {
        let delay = Duration::from_millis((250u64 << self.failures.min(4)).min(4_000));
        self.failures = self.failures.saturating_add(1);
        self.retry_at = Some(now + delay);
    }

    pub(crate) fn poll(
        &mut self,
        turn: ObservationTurn<'_>,
        demand: &OverviewDemand,
        open: impl FnOnce() -> Result<Overview, RequestError>,
        reader: &mut GitReader,
        cache: &mut OverviewCache,
        summaries: &mut HashMap<WorkspaceKey, WorkspaceGitSummary>,
    ) {
        let wanted = turn.wanted(demand);
        let now = Instant::now();
        let mut opened = false;
        let mut reopened = false;
        let mut failure = None;
        if self.generation != wanted {
            self.stream = None;
            self.generation = wanted;
            self.retry_at = None;
            self.failures = 0;
            self.reopen_requested = false;
            reader.hide();
            if wanted.is_some() {
                match open() {
                    Ok(stream) => {
                        self.stream = Some(stream);
                        opened = true;
                    }
                    Err(error) => failure = Some(error),
                }
            }
        } else if wanted.is_some()
            && (self.reopen_requested
                || (self.stream.is_none() && self.retry_at.is_some_and(|at| now >= at)))
        {
            self.reopen_requested = false;
            self.retry_at = None;
            self.stream = None;
            reopened = true;
            if let Some(overview) = reader.view.overview.clone() {
                reader.view.cached_overview = Some(overview);
            }
            reader.view.overview_pending = true;
            match open() {
                Ok(stream) => {
                    self.stream = Some(stream);
                }
                Err(error) => failure = Some(error),
            }
        }
        // Register on open and on each wake. Check demand again before publishing
        // even an open failure: hide/show can race a poll on the same service.
        let polled = self
            .stream
            .as_mut()
            .map(|stream| stream.poll_woken(turn.waker));
        if wanted.is_none() || wanted != turn.wanted(demand) {
            return;
        }
        if opened {
            cache.reveal(&turn.key, reader);
            reader.view.overview_pending = true;
        } else if reopened {
            reader.view.overview_pending = true;
        }
        match (failure, polled) {
            (Some(error), _) | (_, Some(Err(error))) => {
                if is_recoverable_overview_error(&error) {
                    if let Some(overview) = reader.view.overview.clone() {
                        reader.view.cached_overview = Some(overview);
                    }
                    reader.view.overview_pending = true;
                    self.stream = None;
                    self.schedule_retry(now);
                } else {
                    self.stream = None;
                    self.retry_at = None;
                    self.failures = 0;
                    summaries.remove(&turn.key.workspace);
                    cache.replace(turn.key, None);
                    reader.fail_overview(&error.to_string());
                }
            }
            (_, Some(Ok(Some(overview)))) => {
                self.failures = 0;
                self.retry_at = None;
                if let Some(summary) = reader.accept_overview(overview, &turn.key.root) {
                    summaries.insert(turn.key.workspace.clone(), summary);
                } else {
                    summaries.remove(&turn.key.workspace);
                }
                cache.replace(turn.key, reader.view.overview.clone());
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use octarium_api::BackendId;
    use octarium_domain::workspace::WorkspaceId;

    use super::*;
    use crate::reader::GitPresence;

    #[test]
    fn open_failure_after_hide_and_show_is_not_published() {
        let service = ServiceId {
            backend: BackendId::parse("git-overview").unwrap(),
            epoch: 1,
        };
        let workspace = WorkspaceKey {
            backend: service.backend.clone(),
            workspace: WorkspaceId::new(),
        };
        let demand = OverviewDemand::default();
        demand.set(17, Some(service.clone()));
        let mut observation = Observation::default();
        let mut reader = GitReader::start().unwrap();
        observation.poll(
            ObservationTurn {
                key: OverviewKey {
                    service: service.clone(),
                    workspace,
                    root: "/repo".into(),
                },
                request: 17,
                current_request: &|| 17,
                waker: Waker::noop(),
            },
            &demand,
            || {
                demand.set(17, None);
                demand.set(17, Some(service.clone()));
                Err(RequestError::Closed("old Git overview".into()))
            },
            &mut reader,
            &mut OverviewCache::default(),
            &mut HashMap::default(),
        );
        assert!(!observation.admits(&demand, 17, &service));
        assert_ne!(reader.view.presence, GitPresence::Failed);
        assert!(reader.view.diagnostic.is_none());
    }

    #[test]
    fn overview_cache_replace_within_evicts_oldest_entries_beyond_status_budget() {
        use octarium_api::git::{
            GitChange, GitHead, GitPath, GitPathStatus, GitRepository, GitStatus,
        };

        let backend = BackendId::parse("git-cache").unwrap();
        let service = ServiceId {
            backend: backend.clone(),
            epoch: 1,
        };
        let key_for = |name: &str| OverviewKey {
            service: service.clone(),
            workspace: WorkspaceKey {
                backend: backend.clone(),
                workspace: WorkspaceId::parse(name).unwrap(),
            },
            root: PathBuf::from(format!("/{name}")),
        };
        let make_overview = |name: &str, count: usize| {
            let paths = (0..count)
                .map(|i| GitPathStatus {
                    path: GitPath::new(format!("src/file_{i}.rs").into_bytes()).unwrap(),
                    original_path: None,
                    index: GitChange::Modified,
                    worktree: GitChange::Unchanged,
                    conflicted: false,
                    submodule: None,
                    index_lines: None,
                    worktree_lines: None,
                })
                .collect();
            Arc::new(GitOverview::Repository {
                repository: GitRepository {
                    common_directory: PathBuf::from(format!("/{name}/.git")),
                    git_directory: PathBuf::from(format!("/{name}/.git")),
                    worktree_root: PathBuf::from(format!("/{name}")),
                    workspace_root: PathBuf::from(format!("/{name}")),
                },
                status: GitStatus {
                    head: GitHead::default(),
                    paths,
                },
            })
        };

        let mut cache = OverviewCache::default();
        let w1 = key_for("w1");
        let w2 = key_for("w2");
        let w3 = key_for("w3");
        let w4 = key_for("w4");

        cache.replace_within(key_for("w1"), Some(make_overview("w1", 6)), 16, 10);
        cache.replace_within(key_for("w2"), Some(make_overview("w2", 4)), 16, 10);
        assert_eq!(cache.0.len(), 2);

        cache.replace_within(key_for("w3"), Some(make_overview("w3", 5)), 16, 10);
        assert_eq!(cache.0.len(), 2);
        assert!(!cache.0.iter().any(|(k, _, _)| k == &w1));
        assert!(cache.0.iter().any(|(k, _, _)| k == &w2));
        assert!(cache.0.iter().any(|(k, _, _)| k == &w3));

        cache.replace_within(key_for("w4"), Some(make_overview("w4", 25)), 16, 10);
        assert_eq!(cache.0.len(), 1);
        assert!(cache.0.iter().any(|(k, _, _)| k == &w4));
    }

    #[test]
    fn recoverable_overview_error_retains_cached_view_and_schedules_retry() {
        use octarium_api::git::{GitHead, GitRepository, GitStatus};

        let service = ServiceId {
            backend: BackendId::parse("git-retry").unwrap(),
            epoch: 1,
        };
        let workspace = WorkspaceKey {
            backend: service.backend.clone(),
            workspace: WorkspaceId::new(),
        };
        let root = PathBuf::from("/repo");
        let demand = OverviewDemand::default();
        demand.set(9, Some(service.clone()));
        let mut observation = Observation::default();
        let mut reader = GitReader::start().unwrap();
        let mut cache = OverviewCache::default();
        let mut summaries = HashMap::default();
        let overview = GitOverview::Repository {
            repository: GitRepository {
                common_directory: PathBuf::from("/repo/.git"),
                git_directory: PathBuf::from("/repo/.git"),
                worktree_root: root.clone(),
                workspace_root: root.clone(),
            },
            status: GitStatus {
                head: GitHead::default(),
                paths: Vec::new(),
            },
        };
        reader.accept_overview(&overview, &root);
        observation.generation = Some(demand.wanted(9, &service).unwrap());

        observation.request_reopen();
        observation.poll(
            ObservationTurn {
                key: OverviewKey {
                    service: service.clone(),
                    workspace: workspace.clone(),
                    root: root.clone(),
                },
                request: 9,
                current_request: &|| 9,
                waker: Waker::noop(),
            },
            &demand,
            || Err(RequestError::Closed("temporary stream reset".into())),
            &mut reader,
            &mut cache,
            &mut summaries,
        );
        assert!(observation.next_deadline().is_some());
        assert_eq!(observation.failures, 1);
        assert!(reader.view.cached_overview.is_some());
        assert!(reader.view.overview_pending);
        assert_ne!(reader.view.presence, GitPresence::Failed);
    }

    #[test]
    fn recoverable_overview_error_classification_matches_policy() {
        assert!(is_recoverable_overview_error(&RequestError::Closed(
            "reset".into()
        )));
        assert!(is_recoverable_overview_error(&RequestError::Timeout));
        assert!(is_recoverable_overview_error(&RequestError::Operation(
            octarium_api::BackendError::new(octarium_api::ErrorCode::Busy, "busy")
        )));
        assert!(!is_recoverable_overview_error(&RequestError::Operation(
            octarium_api::BackendError::new(octarium_api::ErrorCode::Denied, "denied")
        )));
        assert!(!is_recoverable_overview_error(&RequestError::Unsupported(
            "unsupported".into()
        )));
    }
}
