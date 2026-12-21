//! Presentation coordination over the already acquired Git lane: one latest
//! read, plus the explicit onboarding intents that create a repository or
//! commit into it.
//!
//! Reads are prepared on the caller's thread through [`GitService`] (memory
//! only) and run on this reader's one executor. The client adapts its Git lane
//! to the service; this reader validates every result against the scope,
//! repository authority and revision it was asked for.
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

use octarium_api::{
    BackendError, ErrorCode, ServiceId, WorkspaceKey,
    git::{
        GitBranchTopology, GitChange, GitCommit, GitCommitChanges, GitCommitDiff, GitCommitFile,
        GitCommitTarget, GitDiffSide, GitGraphFilter, GitGraphPage, GitGraphQuery, GitInitRequest,
        GitMutation, GitObservation, GitOperation, GitOperationResult, GitPath, GitProbe,
        GitRepository, GitRepositoryState, GitSnapshot, GitStatus, GitTool, GitUnusable,
        GitWorktreeDiff, GitWorktreeDiffRequest,
    },
    observe::resources::GitOverview,
};
use octarium_sync::PoisonExt;

use crate::{
    port::{GitCancel, GitCompletion, GitJobResult, GitService, PreparedGit},
    setup::{GitSetup, SetupStep},
};

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct GitScope {
    pub workspace: WorkspaceKey,
    pub request: u64,
    pub incarnation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceGitSummary {
    pub branch: Option<String>,
    pub worktree: std::path::PathBuf,
    pub linked_worktree: bool,
}

/// Coalesce visibility changes and fence an observation across hide/show,
/// even when the workspace request and daemon service haven't changed.
#[derive(Clone, Default)]
pub struct OverviewDemand(Arc<Mutex<Demand>>);

#[derive(Default)]
struct Demand {
    wanted: Option<(u64, ServiceId)>,
    generation: u64,
}

impl OverviewDemand {
    /// The host supplies the live request, or `None` after stopping.
    pub fn update(&self, live: Option<u64>, request: u64, service: Option<ServiceId>) -> bool {
        live == Some(request) && self.set(request, service)
    }

    pub fn set(&self, request: u64, service: Option<ServiceId>) -> bool {
        let wanted = service.map(|service| (request, service));
        let mut state = self.0.lock_or_recover();
        if state.wanted == wanted {
            return false;
        }
        state.wanted = wanted;
        state.generation = state.generation.wrapping_add(1);
        true
    }

    pub fn wanted(&self, request: u64, service: &ServiceId) -> Option<u64> {
        let state = self.0.lock_or_recover();
        state.wanted.as_ref().and_then(|(wanted, origin)| {
            (*wanted == request && origin == service).then_some(state.generation)
        })
    }
}

pub const LOG_PAGE: usize = 100;
pub const LOG_WINDOW_MAX: usize = 400;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub enum GitLogPage {
    /// Replace window from HEAD (`skip = 0`). Unlike `Observe`, keeps the
    /// selected commit if it remains in the window.
    Latest(usize),
    /// Load `count` older commits starting at `skip` and append to the window.
    Older { skip: usize, count: usize },
    /// Load `count` newer commits starting at `skip` and prepend to the window.
    Newer { skip: usize, count: usize },
}

#[derive(Clone, serde::Serialize)]
pub enum GitAction {
    Observe,
    /// Paged observation over commit history. Unlike `Observe`, it keeps the
    /// selected commit while scrolling or refreshing.
    Log(GitLogPage),
    Graph(GitGraphQuery),
    /// First-parent timeline page for one branch, stored beside the topology
    /// rather than replacing the commit graph.
    Timeline(GitGraphQuery),
    /// Presence facts; answers successfully for a root without a repository.
    Probe,
    /// Creates the repository and returns its first observation.
    Init(GitInitRequest),
    /// One explicit local mutation on the open repository.
    Mutate(GitMutation),
    /// Surface a host refusal for the current setup step in the pane.
    ReportSetupRefusal(String),
    /// Dismiss the optional step. Handled locally: it writes no repository
    /// state and needs no daemon job.
    DismissSetup(SetupStep),
    /// Stage every listed changed path, then commit the index. Two controller
    /// operations, one user action: the reader sequences them so the panel
    /// submits exactly one intent.
    FirstCommit {
        paths: Vec<GitPath>,
        message: String,
    },
    Changes(GitCommitTarget),
    Diff(GitCommitTarget, GitCommitFile, bool),
    WorktreeDiff(GitWorktreeDiffRequest),
}

/// Whether this root can be used as a repository at all. Absence is a rendered
/// state with an onboarding path, not a failure.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum GitPresence {
    #[default]
    Unknown,
    Repository,
    Absent,
    Unusable(GitUnusable),
    ToolMissing,
    ToolTooOld {
        version: String,
        requirement: String,
    },
    /// A real failure: transport, daemon or an unreadable root.
    Failed,
}

impl GitAction {
    pub fn request_kind(&self) -> octarium_ui_surface::plugin::RequestKind {
        use octarium_ui_surface::plugin::RequestKind;
        match self {
            Self::Observe | Self::Probe | Self::Log(_) | Self::Graph(_) | Self::Timeline(_) => {
                RequestKind::BackgroundRead
            }
            Self::Changes(_) | Self::Diff(..) | Self::WorktreeDiff(_) => {
                RequestKind::InteractiveRead
            }
            Self::Init(_)
            | Self::Mutate(_)
            | Self::ReportSetupRefusal(_)
            | Self::DismissSetup(_)
            | Self::FirstCommit { .. } => RequestKind::Mutation,
        }
    }
}

#[derive(Clone, serde::Serialize)]
pub struct GitIntent {
    pub scope: GitScope,
    pub generation: u64,
    pub action: GitAction,
}

#[derive(Clone, Default, PartialEq)]
pub struct GitView {
    pub scope: Option<GitScope>,
    pub generation: u64,
    pub loading: bool,
    /// Non-presence read failures (history, commit inspection).
    pub error: Option<String>,
    pub presence: GitPresence,
    /// Raw backend detail for the collapsed row; never the primary copy.
    pub diagnostic: Option<String>,
    pub probe: Option<Arc<GitProbe>>,
    pub setup: GitSetup,
    /// Live status for a repository; `None` for every other presence.
    pub overview: Option<Arc<GitOverview>>,
    /// Last accepted status for display while the current stream opens.
    pub cached_overview: Option<Arc<GitOverview>>,
    /// The status stream is waiting for its first value, independently of history reads.
    pub overview_pending: bool,
    pub snapshot: Option<Arc<GitObservation<GitSnapshot>>>,
    /// Zero-based index from HEAD of `snapshot.value.log[0]`.
    pub log_offset: usize,
    /// Whether older commits may exist past `log_offset + snapshot.value.log.len()`.
    pub log_has_older: bool,
    pub graph: Option<Arc<GitObservation<GitGraphPage>>>,
    pub topology: Option<Arc<GitObservation<GitBranchTopology>>>,
    pub topology_error: Option<String>,
    /// Paged linear ancestry for the topology detail.
    pub timeline: Option<Arc<GitObservation<GitGraphPage>>>,
    pub timeline_branch: Option<String>,
    pub timeline_error: Option<String>,
    pub graph_filter: Option<GitGraphFilter>,
    pub graph_error: Option<String>,
    pub target: Option<GitCommitTarget>,
    pub changes: Option<Arc<GitCommitChanges>>,
    pub diff: Option<Arc<GitCommitDiff>>,
    pub diff_ignores_whitespace: bool,
    /// Accepted read-only worktree comparison for the current status version.
    pub worktree_diff: Option<Arc<GitWorktreeDiff>>,
}

fn valid_parents(changes: &GitCommitChanges) -> bool {
    let mut seen = std::collections::HashSet::new();
    changes.parent_commits.len() <= 16
        && changes
            .parent_commits
            .iter()
            .all(|parent| changes.commit.parents.contains(&parent.oid) && seen.insert(&parent.oid))
}

impl GitView {
    pub fn knows_commit(&self, target: &GitCommitTarget) -> bool {
        self.observed_commit(target)
            || (target.range_base.is_none()
                && (self.target.as_ref() == Some(target)
                    || self.target.as_ref().zip(self.changes.as_ref()).is_some_and(
                        |(child, changes)| {
                            child.workspace == target.workspace
                                && child.service == target.service
                                && child.repository == target.repository
                                && changes.commit == child.commit
                                && changes.parent_commits.contains(&target.commit)
                        },
                    )))
    }

    // A selected commit cannot serve as its own authority when a history
    // window is replaced. Range authority still requires the exact topology.
    fn observed_commit(&self, target: &GitCommitTarget) -> bool {
        fn matches<T>(source: &GitObservation<T>, target: &GitCommitTarget) -> bool {
            source.workspace == target.workspace
                && source.service == target.service
                && source.repository == target.repository
        }
        if let Some(base) = &target.range_base {
            return self.topology.as_ref().is_some_and(|s| {
                matches(s, target)
                    && s.value.nodes.iter().any(|n| {
                        n.tip == target.commit && n.base.as_ref().is_some_and(|b| &b.oid == base)
                    })
            });
        }
        self.topology.as_ref().is_some_and(|s| {
            matches(s, target)
                && s.value.nodes.iter().any(|n| {
                    n.tip == target.commit
                        || n.base.as_ref() == Some(&target.commit)
                        || n.commits.contains(&target.commit)
                })
        }) || self
            .snapshot
            .as_ref()
            .is_some_and(|s| matches(s, target) && s.value.log.contains(&target.commit))
            || self
                .graph
                .as_ref()
                .is_some_and(|s| matches(s, target) && s.value.commits.contains(&target.commit))
    }

    pub fn status(&self) -> Option<&GitStatus> {
        self.overview
            .as_ref()
            .and_then(|overview| overview.status())
    }

    /// The repository this view observed, from any accepted record.
    pub fn observed_repository(&self) -> Option<&GitRepository> {
        self.overview
            .as_deref()
            .and_then(GitOverview::repository)
            .or_else(|| {
                self.cached_overview
                    .as_deref()
                    .and_then(GitOverview::repository)
            })
            .or_else(|| self.snapshot.as_ref().map(|s| &s.repository))
            .or_else(|| self.graph.as_ref().map(|s| &s.repository))
            .or_else(|| self.topology.as_ref().map(|s| &s.repository))
    }

    /// Whether a retained commit selection belongs to this view's current
    /// workspace, service and repository. A workspace request change keeps the
    /// selection; a different repository or service lifetime does not.
    pub fn target_authority_matches(&self, target: &GitCommitTarget) -> bool {
        let Some(scope) = &self.scope else {
            return false;
        };
        if scope.workspace != target.workspace || scope.workspace.backend != target.service.backend
        {
            return false;
        }
        if let Some(repository) = self.observed_repository()
            && repository != &target.repository
        {
            return false;
        }
        for service in [
            self.snapshot.as_ref().map(|s| &s.service),
            self.graph.as_ref().map(|s| &s.service),
            self.topology.as_ref().map(|s| &s.service),
        ]
        .into_iter()
        .flatten()
        {
            if service != &target.service {
                return false;
            }
        }
        true
    }

    /// Return the sidebar summary for the currently observed workspace repository when authenticated.
    pub fn observed_summary(
        &self,
        connected: bool,
        request: u64,
        registry_request: Option<u64>,
        selected: Option<&WorkspaceKey>,
        registry_service: Option<&ServiceId>,
    ) -> Option<(&WorkspaceKey, WorkspaceGitSummary)> {
        let scope = self.scope.as_ref()?;
        if !matches!(self.presence, GitPresence::Repository) {
            return None;
        }
        let overview = self.overview.as_ref()?;
        let repository = overview.repository()?;
        let status = overview.status()?;
        let service = registry_service?;
        if !connected
            || scope.request != request
            || registry_request != Some(request)
            || selected != Some(&scope.workspace)
            || scope.workspace.backend != service.backend
        {
            return None;
        }
        Some((
            &scope.workspace,
            WorkspaceGitSummary {
                branch: status.head.branch.clone(),
                worktree: repository.worktree_root.clone(),
                linked_worktree: repository.git_directory != repository.common_directory,
            },
        ))
    }

    pub fn displayed_status(&self) -> Option<&GitStatus> {
        self.status().or_else(|| {
            self.cached_overview
                .as_deref()
                .and_then(GitOverview::status)
        })
    }

    /// Whether the pane should render repository chrome. During a warm reveal
    /// (`Unknown` + cached repository overview), this stays true so the header
    /// matches `displayed_status()` instead of flashing the non-repository chrome.
    pub fn displayed_repository(&self) -> bool {
        matches!(self.presence, GitPresence::Repository)
            || (matches!(self.presence, GitPresence::Unknown)
                && self
                    .cached_overview
                    .as_deref()
                    .is_some_and(|overview| overview.repository().is_some()))
    }

    /// A repository with no commit yet. The last observation stands in until
    /// the live overview for the new repository arrives.
    pub fn unborn(&self) -> bool {
        self.status()
            .map(|status| status.head.oid.is_none())
            .or_else(|| {
                self.snapshot
                    .as_ref()
                    .map(|snapshot| snapshot.value.status.head.oid.is_none())
            })
            .unwrap_or(false)
    }

    /// Which onboarding card this workspace needs, derived from observed facts.
    /// `None` means the panel shows its normal status and history.
    pub fn setup_step(&self) -> Option<SetupStep> {
        match &self.presence {
            GitPresence::Unknown | GitPresence::Failed => None,
            GitPresence::ToolMissing => Some(SetupStep::Tool),
            GitPresence::ToolTooOld { .. } => Some(SetupStep::Tool),
            GitPresence::Unusable(_) => None,
            GitPresence::Absent => Some(SetupStep::Init),
            GitPresence::Repository => {
                // An unborn branch is the only repository state that needs a
                // card, and it is a fact rather than a session flag: closing
                // and reopening the pane keeps the guidance.
                if self.unborn() {
                    if self
                        .probe
                        .as_deref()
                        .is_some_and(|probe| probe.identity.is_none())
                    {
                        return Some(SetupStep::Identity);
                    }
                    return Some(SetupStep::FirstCommit);
                }
                // Optional last step: a linked worktree exists exactly when the
                // flow is done, so the card disappears by fact, not by a flag.
                if !self.setup.initialized {
                    return None;
                }
                let snapshot = self.snapshot.as_deref();
                let has_linked =
                    snapshot.is_some_and(|s| s.value.worktrees.iter().any(|t| !t.main));
                if !has_linked && !self.setup.dismissed_worktree {
                    return Some(SetupStep::Worktree);
                }
                let no_remote = snapshot.is_some_and(|s| s.value.remotes.is_empty());
                if no_remote && !self.setup.dismissed_remote {
                    return Some(SetupStep::Remote);
                }
                None
            }
        }
    }
}

/// One admitted read's cancellation: the local flag the executor checks and
/// the service's own cancel, dispatched at most once.
#[derive(Clone)]
struct Cancel {
    cancelled: Arc<AtomicBool>,
    service: GitCancel,
}
impl Cancel {
    fn new(service: GitCancel) -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
            service,
        }
    }
    /// Memory-only; the service's cancel must not wait or perform I/O.
    fn cancel(&self) {
        if !self.cancelled.swap(true, Ordering::AcqRel) {
            (self.service)();
        }
    }
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

enum Outcome {
    Snapshot(GitCompletion),
    Probe(Result<GitProbe, BackendError>),
    Graph(Result<GitObservation<GitGraphPage>, BackendError>),
    Changes(Result<GitObservation<GitCommitChanges>, BackendError>),
    Diff(Result<GitObservation<GitCommitDiff>, BackendError>),
    WorktreeDiff(Result<GitObservation<GitWorktreeDiff>, BackendError>),
}

impl Outcome {
    fn from_result(action: &GitAction, result: GitJobResult) -> Self {
        use GitOperationResult as Reply;
        fn checked<T>(
            result: GitJobResult,
            decode: impl FnOnce(GitOperationResult) -> Option<T>,
        ) -> Result<T, BackendError> {
            let reply = result?;
            decode(reply).ok_or_else(|| {
                BackendError::new(
                    ErrorCode::InvalidInput,
                    "Unexpected Git read result refused",
                )
            })
        }
        match action {
            GitAction::Probe => Self::Probe(checked(result, |reply| match reply {
                Reply::Probe(probe) => Some(probe),
                _ => None,
            })),
            GitAction::Graph(_) | GitAction::Timeline(_) => {
                Self::Graph(checked(result, |reply| match reply {
                    Reply::Graph(page) => Some(page),
                    _ => None,
                }))
            }
            GitAction::Changes(_) => Self::Changes(checked(result, |reply| match reply {
                Reply::CommitChanges(changes) => Some(changes),
                _ => None,
            })),
            GitAction::Diff(..) => Self::Diff(checked(result, |reply| match reply {
                Reply::CommitDiff(diff) => Some(diff),
                _ => None,
            })),
            GitAction::WorktreeDiff(_) => {
                Self::WorktreeDiff(checked(result, |reply| match reply {
                    Reply::WorktreeDiff(diff) => Some(diff),
                    _ => None,
                }))
            }
            GitAction::Init(_) => Self::Snapshot(GitCompletion {
                mutation: None,
                observation: checked(result, |reply| match reply {
                    Reply::Initialized(observation) => Some(observation),
                    _ => None,
                }),
            }),
            _ => Self::Snapshot(
                match checked(result, |reply| match reply {
                    Reply::Snapshot {
                        mutation,
                        observation,
                    } => Some(GitCompletion {
                        mutation,
                        observation,
                    }),
                    _ => None,
                }) {
                    Ok(completion) => completion,
                    Err(error) => GitCompletion {
                        mutation: None,
                        observation: Err(error),
                    },
                },
            ),
        }
    }
}

struct Job {
    scope: GitScope,
    generation: u64,
    work: PreparedGit,
    action: GitAction,
    cancel: Cancel,
}
struct Completed {
    scope: GitScope,
    generation: u64,
    action: GitAction,
    result: Outcome,
}

/// Recently visited Git projects keep their last accepted reads so a returning
/// pane paints before its refresh lands. The service lifetime is part of the
/// key: a restarted daemon never lends its predecessor's commits or revisions.
const WARM_PROJECTS: usize = 8;

#[derive(Clone, PartialEq, Eq)]
struct WarmKey {
    service: ServiceId,
    workspace: WorkspaceKey,
    root: PathBuf,
}

struct WarmProject {
    key: WarmKey,
    repository: GitRepository,
    /// Only an unfiltered first page is kept: a filtered page would outlive the
    /// tile filter that asked for it.
    graph: Option<Arc<GitObservation<GitGraphPage>>>,
    topology: Option<Arc<GitObservation<GitBranchTopology>>>,
}

enum GitExecutor {
    Async {
        handle: tokio::runtime::Handle,
        running: Arc<AtomicBool>,
    },
    Thread(mpsc::SyncSender<()>),
}

/// One executor for the Connection lifetime, with one latest pending read.
/// Withdrawal only cancels interest; neither UI nor Connection joins this thread.
pub struct GitReader {
    pending: Arc<Mutex<Option<Job>>>,
    executor: GitExecutor,
    results: Arc<Mutex<Option<Completed>>>,
    active: Option<Cancel>,
    diff_cache:
        std::collections::VecDeque<(GitCommitTarget, GitCommitFile, bool, Arc<GitCommitDiff>)>,
    warm: VecDeque<WarmProject>,
    /// The current graph came from the warm copy, so a lower live revision
    /// replaces it instead of being refused as stale.
    warm_restored: bool,
    service_id: Option<ServiceId>,
    service: Option<GitService>,
    workspace_root: Option<std::path::PathBuf>,
    pub view: GitView,
}

impl GitReader {
    pub fn start() -> std::io::Result<Self> {
        let pending = Arc::new(Mutex::new(None::<Job>));
        let results = Arc::new(Mutex::new(None));
        let executor = if let Ok(handle) = tokio::runtime::Handle::try_current() {
            GitExecutor::Async {
                handle,
                running: Arc::new(AtomicBool::new(false)),
            }
        } else {
            let worker_pending = pending.clone();
            let (wake, wakes) = mpsc::sync_channel(1);
            let worker_results = results.clone();
            std::thread::Builder::new()
                .name("octarium-git-reads".into())
                .spawn(move || {
                    while wakes.recv().is_ok() {
                        run_pending_git_job(&worker_pending, &worker_results);
                    }
                })?;
            GitExecutor::Thread(wake)
        };
        Ok(Self {
            pending,
            executor,
            results,
            active: None,
            diff_cache: Default::default(),
            warm: Default::default(),
            warm_restored: false,
            service_id: None,
            service: None,
            workspace_root: None,
            view: GitView::default(),
        })
    }

    pub fn attach(
        &mut self,
        scope: GitScope,
        service_id: ServiceId,
        service: GitService,
        workspace_root: std::path::PathBuf,
    ) {
        self.withdraw();
        self.service_id = Some(service_id);
        self.service = Some(service);
        self.workspace_root = Some(workspace_root);
        self.view.scope = Some(scope);
    }

    pub fn attach_retaining_view(
        &mut self,
        scope: GitScope,
        service_id: ServiceId,
        service: GitService,
        workspace_root: std::path::PathBuf,
    ) {
        let same_workspace = self
            .view
            .scope
            .as_ref()
            .is_some_and(|previous| previous.workspace == scope.workspace);
        let same_root = self.view.overview.as_ref().is_none_or(|overview| {
            matches!(
                overview.as_ref(),
                GitOverview::Repository { repository, .. }
                    if repository.workspace_root == workspace_root
            )
        });
        if same_workspace && same_root && self.view.presence != GitPresence::Unknown {
            if let Some(cancel) = self.active.take() {
                cancel.cancel();
            }
            self.pending.lock_or_recover().take();
            self.view.generation = self.view.generation.saturating_add(1);
            self.service_id = Some(service_id);
            self.service = Some(service);
            self.workspace_root = Some(workspace_root);
            self.view.scope = Some(scope);
            self.view.loading = false;
            self.view.error = None;
            return;
        }
        self.attach(scope, service_id, service, workspace_root);
    }

    pub fn hide(&mut self) {
        if let Some(cancel) = self.active.take() {
            cancel.cancel();
        }
        self.pending.lock_or_recover().take();
        self.view = GitView {
            scope: self.view.scope.clone(),
            generation: self.view.generation.saturating_add(1),
            graph: self.view.graph.take(),
            graph_filter: self.view.graph_filter.take(),
            topology: self.view.topology.take(),
            timeline: self.view.timeline.take(),
            timeline_branch: self.view.timeline_branch.take(),
            ..GitView::default()
        };
    }

    /// Discard data and pending reads authorized by the previous repository,
    /// without detaching the workspace's service (a new repository may appear).
    pub fn invalidate_repository(&mut self) {
        self.hide();
        self.view.graph = None;
        self.view.graph_filter = None;
        self.view.topology = None;
        self.view.timeline = None;
        self.view.timeline_branch = None;
        self.view.timeline_error = None;
        self.warm_restored = false;
        self.diff_cache.clear();
    }

    pub fn accept_overview(
        &mut self,
        overview: &GitOverview,
        root: &std::path::Path,
    ) -> Option<WorkspaceGitSummary> {
        self.view.cached_overview = None;
        self.view.overview_pending = false;
        self.reconcile_repository(match overview {
            GitOverview::Repository { repository, .. } if repository.workspace_root == root => {
                Some(repository)
            }
            _ => None,
        });
        if let GitOverview::Repository { repository, status } = overview {
            if repository.workspace_root != root {
                self.fail_overview("Foreign Git workspace authority refused");
                return None;
            }
            let prev_head_oid = self.view.status().and_then(|s| s.head.oid.clone());
            self.view.presence = GitPresence::Repository;
            self.view.overview = Some(Arc::new(overview.clone()));
            self.view.diagnostic = None;
            if prev_head_oid.is_some()
                && prev_head_oid != status.head.oid
                && !self.view.loading
                && self.view.snapshot.is_some()
                && let Some(scope) = self.view.scope.clone()
            {
                self.submit(GitIntent {
                    scope,
                    generation: self.view.generation,
                    action: GitAction::Log(GitLogPage::Latest(LOG_PAGE)),
                });
            }
            return Some(WorkspaceGitSummary {
                branch: status.head.branch.clone(),
                worktree: repository.worktree_root.clone(),
                linked_worktree: repository.git_directory != repository.common_directory,
            });
        }
        self.view.overview = None;
        self.view.diagnostic = None;
        self.view.presence = match overview {
            GitOverview::Absent { root: reported } if reported == root => GitPresence::Absent,
            GitOverview::Unusable {
                root: reported,
                reason,
            } if reported == root => GitPresence::Unusable(*reason),
            GitOverview::Unavailable {
                tool: GitTool::Missing,
            } => GitPresence::ToolMissing,
            GitOverview::Unavailable {
                tool:
                    GitTool::TooOld {
                        version,
                        requirement,
                    },
            } => GitPresence::ToolTooOld {
                version: version.clone(),
                requirement: requirement.clone(),
            },
            _ => GitPresence::Failed,
        };
        None
    }

    pub fn fail_overview(&mut self, detail: &str) {
        if self.view.presence != GitPresence::Failed
            || self.view.loading
            || self.view.diagnostic.as_deref() != Some(detail)
        {
            self.invalidate_repository();
        }
        self.view.presence = GitPresence::Failed;
        self.view.diagnostic = Some(detail.to_owned());
    }

    pub fn reconcile_repository(&mut self, repository: Option<&GitRepository>) {
        let view = &self.view;
        let observed = [
            view.overview
                .as_deref()
                .and_then(|overview| match overview {
                    GitOverview::Repository { repository, .. } => Some(repository),
                    _ => None,
                }),
            view.snapshot.as_ref().map(|page| &page.repository),
            view.graph.as_ref().map(|page| &page.repository),
            view.topology.as_ref().map(|page| &page.repository),
            view.timeline.as_ref().map(|page| &page.repository),
            view.target.as_ref().map(|target| &target.repository),
        ];
        if observed
            .into_iter()
            .flatten()
            .any(|seen| Some(seen) != repository)
            || self
                .diff_cache
                .iter()
                .any(|(target, ..)| Some(&target.repository) != repository)
        {
            self.invalidate_repository();
        }
        if let Some(repository) = repository {
            self.restore_warm(repository);
        }
    }

    pub fn withdraw(&mut self) {
        self.invalidate_repository();
        self.service = None;
        self.service_id = None;
        self.workspace_root = None;
        self.warm_restored = false;
        self.view = GitView::default();
    }

    pub fn withdraw_retaining_view(&mut self) {
        if let Some(cancel) = self.active.take() {
            cancel.cancel();
        }
        self.pending.lock_or_recover().take();
        self.view.generation = self.view.generation.saturating_add(1);
        self.service = None;
        self.service_id = None;
        self.workspace_root = None;
        self.warm_restored = false;
    }

    /// Repaint one project from its last accepted reads. Only the exact
    /// repository and service lifetime are reused, and never over data this
    /// attachment already observed; the caller still refreshes on activation.
    fn restore_warm(&mut self, repository: &GitRepository) {
        let (Some(scope), Some(service)) = (self.view.scope.clone(), self.service_id.clone())
        else {
            return;
        };
        let key = WarmKey {
            service,
            workspace: scope.workspace,
            root: repository.workspace_root.clone(),
        };
        let Some(warm) = self.warm.iter().find(|warm| warm.key == key) else {
            return;
        };
        if &warm.repository != repository {
            return;
        }
        if self.view.graph.is_none()
            && let Some(graph) = &warm.graph
        {
            self.view.graph = Some(graph.clone());
            self.view.graph_filter = Some(GitGraphFilter::default());
            self.warm_restored = true;
        }
        if self.view.topology.is_none()
            && let Some(topology) = &warm.topology
        {
            self.view.topology = Some(topology.clone());
        }
    }

    /// Keep what this attachment accepted for the next visit to the project.
    fn record_warm(&mut self, repository: &GitRepository) {
        let (Some(scope), Some(service)) = (self.view.scope.clone(), self.service_id.clone())
        else {
            return;
        };
        let key = WarmKey {
            service,
            workspace: scope.workspace,
            root: repository.workspace_root.clone(),
        };
        let graph = self
            .view
            .graph_filter
            .as_ref()
            .filter(|filter| **filter == GitGraphFilter::default())
            .and(self.view.graph.clone());
        let position = self.warm.iter().position(|warm| warm.key == key);
        let mut warm = position
            .and_then(|index| self.warm.remove(index))
            .unwrap_or(WarmProject {
                key,
                repository: repository.clone(),
                graph: None,
                topology: None,
            });
        warm.repository = repository.clone();
        if let Some(graph) = graph {
            warm.graph = Some(graph);
        }
        if let Some(topology) = self.view.topology.clone() {
            warm.topology = Some(topology);
        }
        self.warm.push_back(warm);
        while self.warm.len() > WARM_PROJECTS {
            self.warm.pop_front();
        }
    }

    pub fn submit(&mut self, intent: GitIntent) {
        if self.view.scope.as_ref() != Some(&intent.scope)
            || intent.generation != self.view.generation
        {
            return;
        }
        if let GitAction::DismissSetup(step) = intent.action {
            match step {
                SetupStep::Worktree => self.view.setup.dismissed_worktree = true,
                SetupStep::Remote => self.view.setup.dismissed_remote = true,
                _ => self.view.setup.dismissed_worktree = true,
            }
            return;
        }
        if let GitAction::ReportSetupRefusal(error) = &intent.action {
            self.view.setup.refusal = Some(error.clone());
            return;
        }
        let Some(service) = self.service.clone() else {
            return;
        };
        let valid_target = |target: &GitCommitTarget| {
            self.view.knows_commit(target) || self.admits_restored_target(target)
        };
        let valid_worktree = |request: &GitWorktreeDiffRequest| {
            if !self
                .view
                .scope
                .as_ref()
                .is_some_and(|scope| scope.workspace == request.workspace)
                || self.workspace_root.as_ref() != Some(&request.repository.workspace_root)
                || self
                    .view
                    .observed_repository()
                    .is_none_or(|repository| repository != &request.repository)
            {
                return false;
            }
            let Some(status) = self.view.displayed_status() else {
                return false;
            };
            status.version() == request.status_version
                && status.paths.iter().any(|entry| {
                    if entry.path != request.path {
                        return false;
                    }
                    let conflicted = entry.conflicted
                        || entry.index == GitChange::Unmerged
                        || entry.worktree == GitChange::Unmerged;
                    conflicted
                        || match request.side {
                            GitDiffSide::Staged => entry.index != GitChange::Unchanged,
                            GitDiffSide::Unstaged => entry.worktree != GitChange::Unchanged,
                            GitDiffSide::Untracked => {
                                entry.worktree == GitChange::Untracked
                                    && entry.index == GitChange::Unchanged
                            }
                        }
                })
        };
        let valid = match &intent.action {
            GitAction::Log(_)
            | GitAction::Observe
            | GitAction::Probe
            | GitAction::Init(_)
            | GitAction::Mutate(_)
            | GitAction::DismissSetup(_)
            | GitAction::ReportSetupRefusal(_)
            | GitAction::FirstCommit { .. } => true,
            GitAction::Graph(query) => query.cursor.as_ref().is_none_or(|cursor| {
                self.view.graph_filter.as_ref() == Some(&query.filter)
                    && self.view.graph.as_ref().and_then(|g| g.value.next.as_ref()) == Some(cursor)
            }),
            GitAction::Timeline(query) => {
                !query.topology
                    && query.filter.branch.is_some()
                    && query.filter.search.is_none()
                    && query.filter.first_parent
                    && match &query.cursor {
                        None => true,
                        Some(cursor) => self.view.timeline.as_ref().is_some_and(|page| {
                            page.value.next.as_ref() == Some(cursor)
                                && cursor.filter == query.filter
                                && page.workspace == intent.scope.workspace
                        }),
                    }
            }
            GitAction::Changes(target) => valid_target(target),
            GitAction::Diff(target, file, _) => {
                valid_target(target)
                    && self.view.target.as_ref() == Some(target)
                    && self
                        .view
                        .changes
                        .as_ref()
                        .is_some_and(|changes| changes.files.contains(file))
            }
            GitAction::WorktreeDiff(request) => valid_worktree(request),
        };
        if !valid {
            return;
        }
        let Some(generation) = self.view.generation.checked_add(1) else {
            self.view.error = Some("Git selection sequence exhausted".into());
            return;
        };
        if let GitAction::Diff(target, file, ignore) = &intent.action
            && let Some(index) = self
                .diff_cache
                .iter()
                .position(|(t, f, i, _)| t == target && f == file && i == ignore)
            && let Some(entry) = self.diff_cache.remove(index)
        {
            if let Some(cancel) = self.active.take() {
                cancel.cancel();
            }
            self.view.generation = generation;
            self.view.loading = false;
            self.view.error = None;
            self.view.diff = Some(entry.3.clone());
            self.view.diff_ignores_whitespace = *ignore;
            self.diff_cache.push_back(entry);
            return;
        }
        let operation = match &intent.action {
            GitAction::Observe => GitOperation::Observe { skip: 0, log: None },
            GitAction::Log(page) => {
                let (skip, count) = match *page {
                    GitLogPage::Latest(count) => (0, count),
                    GitLogPage::Older { skip, count } | GitLogPage::Newer { skip, count } => {
                        (skip, count)
                    }
                };
                GitOperation::Observe {
                    skip,
                    log: Some(count),
                }
            }
            GitAction::Probe => GitOperation::Probe,
            GitAction::Init(request) => GitOperation::Init(request.clone()),
            GitAction::Mutate(mutation) => GitOperation::Mutate(mutation.clone()),
            GitAction::FirstCommit { paths, .. } => GitOperation::Mutate(GitMutation::Stage {
                paths: paths.clone(),
            }),
            GitAction::DismissSetup(_) | GitAction::ReportSetupRefusal(_) => return,
            GitAction::Graph(query) | GitAction::Timeline(query) => {
                GitOperation::Graph(query.clone())
            }
            GitAction::Changes(target) => GitOperation::CommitChanges(target.clone()),
            GitAction::Diff(target, file, ignore) => {
                GitOperation::CommitDiff(target.clone(), file.clone(), *ignore)
            }
            GitAction::WorktreeDiff(request) => GitOperation::WorktreeDiff(request.clone()),
        };
        let work = service.prepare(operation);
        if let Some(cancel) = self.active.take() {
            cancel.cancel();
        }
        self.view.generation = generation;
        self.view.loading = true;
        self.view.error = None;
        self.view.setup.refusal = None;
        self.view.setup.busy = None;
        let busy = match &intent.action {
            GitAction::Mutate(_) | GitAction::FirstCommit { .. } => self.view.setup_step(),
            GitAction::Init(_) => self.view.setup_step(),
            GitAction::DismissSetup(_) | GitAction::ReportSetupRefusal(_) => None,
            _ => None,
        };
        self.view.setup.busy = busy;
        match &intent.action {
            GitAction::Graph(query) if query.topology => self.view.topology_error = None,
            GitAction::Graph(_) => self.view.graph_error = None,
            GitAction::Timeline(_) => self.view.timeline_error = None,
            GitAction::Log(_) | GitAction::Observe => {}
            GitAction::Probe
            | GitAction::Init(_)
            | GitAction::Mutate(_)
            | GitAction::DismissSetup(_)
            | GitAction::ReportSetupRefusal(_)
            | GitAction::FirstCommit { .. } => {
                self.view.target = None;
                self.view.changes = None;
                self.view.diff = None;
            }
            GitAction::Changes(target) => {
                self.view.target = Some(target.clone());
                self.view.changes = None;
                self.view.diff = None;
            }
            GitAction::Diff(_, file, _) => {
                if self
                    .view
                    .diff
                    .as_ref()
                    .is_some_and(|diff| &diff.file != file)
                {
                    self.view.diff = None;
                }
            }
            GitAction::WorktreeDiff(_) => {
                self.view.worktree_diff = None;
            }
        }
        let cancel = Cancel::new(work.cancellation());
        self.active = Some(cancel.clone());
        *self.pending.lock_or_recover() = Some(Job {
            scope: intent.scope,
            generation,
            work,
            action: intent.action,
            cancel,
        });
        match &self.executor {
            GitExecutor::Thread(wake) => {
                let _ = wake.try_send(());
            }
            GitExecutor::Async { handle, running } => {
                if !running.swap(true, Ordering::AcqRel) {
                    let pending = self.pending.clone();
                    let results = self.results.clone();
                    let running = running.clone();
                    let run_handle = handle.clone();
                    handle.spawn(async move {
                        loop {
                            let pending_blocking = pending.clone();
                            let results_blocking = results.clone();
                            let _ = run_handle
                                .spawn_blocking(move || {
                                    run_pending_git_job(&pending_blocking, &results_blocking);
                                })
                                .await;
                            if pending.lock_or_recover().is_some() {
                                continue;
                            }
                            running.store(false, Ordering::Release);
                            if pending.lock_or_recover().is_some()
                                && !running.swap(true, Ordering::AcqRel)
                            {
                                continue;
                            }
                            return;
                        }
                    });
                }
            }
        }
    }

    pub fn tick(&mut self) -> bool {
        let mut changed = false;
        let completed = self.results.lock_or_recover().take();
        if let Some(done) = completed {
            if self.view.scope.as_ref() != Some(&done.scope)
                || self.view.generation != done.generation
            {
                return false;
            }
            changed = true;
            self.view.loading = false;
            self.active = None;
            self.view.setup.busy = None;
            let setup_scoped = matches!(
                &done.action,
                GitAction::Probe
                    | GitAction::Init(_)
                    | GitAction::Mutate(_)
                    | GitAction::FirstCommit { .. }
            );
            let topology = matches!(&done.action, GitAction::Graph(query) if query.topology);
            let graph = matches!(&done.action, GitAction::Graph(_));
            let timeline = matches!(&done.action, GitAction::Timeline(_));
            if let Err(error) = self.accept(done) {
                if topology {
                    self.view.topology_error = Some(error);
                } else if graph {
                    self.view.graph_error = Some(error);
                } else if timeline {
                    self.view.timeline_error = Some(error);
                } else if setup_scoped {
                    self.view.setup.refusal = Some(error);
                } else {
                    self.view.error = Some(error);
                }
            }
        }
        changed
    }

    fn accept(&mut self, done: Completed) -> Result<(), String> {
        let scope = done.scope.clone();
        // FirstCommit's job is its stage half; the commit is the same action.
        let follow_up = match &done.action {
            GitAction::FirstCommit { message, .. } => {
                Some(GitAction::Mutate(GitMutation::Commit {
                    message: message.clone(),
                }))
            }
            _ => None,
        };
        let request_kind = done.action.request_kind();
        match (done.action, done.result) {
            (GitAction::Probe, Outcome::Probe(probe)) => {
                let probe = match probe {
                    Ok(probe) => probe,
                    Err(error) if should_silence_bg_error(request_kind, &error) => return Ok(()),
                    Err(error) => return Err(error.to_string()),
                };
                self.apply_probe(probe)?;
            }
            (GitAction::Init(_), Outcome::Snapshot(completion)) => {
                self.accept_snapshot(&scope, completion)?;
                self.view.presence = GitPresence::Repository;
                self.view.setup.initialized = true;
                self.view.setup.dismissed_worktree = false;
                self.view.setup.dismissed_remote = false;
                // Identity and the default branch are probe facts; the created
                // repository's configuration decides the next card.
                self.submit(GitIntent {
                    scope,
                    generation: self.view.generation,
                    action: GitAction::Probe,
                });
            }
            (GitAction::Observe, Outcome::Snapshot(completion)) => {
                if matches!(&completion.observation, Err(error) if should_silence_bg_error(request_kind, error))
                {
                    return Ok(());
                }
                self.accept_snapshot(&scope, completion)?;
            }
            (GitAction::Log(page), Outcome::Snapshot(completion)) => {
                if matches!(&completion.observation, Err(error) if should_silence_bg_error(request_kind, error))
                {
                    return Ok(());
                }
                self.accept_log(&scope, page, completion)?;
            }
            (
                GitAction::Mutate(_) | GitAction::FirstCommit { .. },
                Outcome::Snapshot(completion),
            ) => {
                self.accept_mutation(&scope, completion)?;
                self.submit(GitIntent {
                    scope,
                    generation: self.view.generation,
                    action: follow_up.unwrap_or(GitAction::Probe),
                });
            }
            (GitAction::Graph(query), Outcome::Graph(observation)) if query.topology => {
                let page = match observation {
                    Ok(page) => page,
                    Err(error) if should_silence_bg_error(request_kind, &error) => return Ok(()),
                    Err(error) => return Err(error.to_string()),
                };
                self.validate_observation(&scope, &page)?;
                let topology = page
                    .value
                    .topology
                    .ok_or_else(|| "Missing Git branch topology".to_owned())?;
                let repository = page.repository.clone();
                self.view.topology = Some(Arc::new(GitObservation {
                    service: page.service,
                    workspace: page.workspace,
                    repository: page.repository,
                    revision: page.revision,
                    observed_at: page.observed_at,
                    value: topology,
                }));
                self.record_warm(&repository);
            }
            (GitAction::Graph(query), Outcome::Graph(observation)) => {
                let page = match observation {
                    Ok(page) => page,
                    Err(error) if should_silence_bg_error(request_kind, &error) => return Ok(()),
                    Err(error) => return Err(error.to_string()),
                };
                self.accept_graph(&scope, &query, page)?;
            }
            (GitAction::Timeline(query), Outcome::Graph(observation)) => {
                let mut page = match observation {
                    Ok(page) => page,
                    Err(error) if should_silence_bg_error(request_kind, &error) => return Ok(()),
                    Err(error) => return Err(error.to_string()),
                };
                self.validate_observation(&scope, &page)?;
                if let Some(previous) = &self.view.timeline
                    && (previous.service != page.service || previous.repository != page.repository)
                {
                    return Err("Stale or foreign Git timeline refused".into());
                }
                if query.cursor.is_some() {
                    let previous = self
                        .view
                        .timeline
                        .as_ref()
                        .ok_or_else(|| "Git timeline state missing".to_owned())?;
                    if previous.revision > page.revision {
                        return Err("Stale Git timeline page refused".into());
                    }
                    let mut commits = previous.value.commits.clone();
                    let mut seen: std::collections::HashSet<String> =
                        commits.iter().map(|commit| commit.oid.clone()).collect();
                    for commit in page.value.commits.drain(..) {
                        if seen.insert(commit.oid.clone()) {
                            commits.push(commit);
                        }
                    }
                    page.value.commits = commits;
                }
                self.view.timeline_branch = query.filter.branch.clone();
                self.view.timeline_error = None;
                self.view.timeline = Some(Arc::new(page));
            }
            (GitAction::Changes(target), Outcome::Changes(observation)) => {
                let observation = observation.map_err(|e| e.to_string())?;
                self.validate(&target, &observation)?;
                if observation.value.commit != target.commit
                    || observation.value.base != target.comparison_base()
                    || !valid_parents(&observation.value)
                {
                    return Err("Foreign commit comparison refused".into());
                }
                self.view.changes = Some(Arc::new(observation.value));
            }
            (GitAction::Diff(target, file, ignore), Outcome::Diff(observation)) => {
                let observation = observation.map_err(|e| e.to_string())?;
                self.validate(&target, &observation)?;
                if observation.value.oid != target.commit.oid
                    || observation.value.file != file
                    || observation.value.base != target.comparison_base()
                {
                    return Err("Foreign commit file comparison refused".into());
                }
                let diff = Arc::new(observation.value);
                self.view.diff = Some(diff.clone());
                self.view.diff_ignores_whitespace = ignore;
                const DIFF_CACHE_ENTRIES: usize = 8;
                if self.diff_cache.len() == DIFF_CACHE_ENTRIES {
                    self.diff_cache.pop_front();
                }
                self.diff_cache.push_back((target, file, ignore, diff));
            }
            (GitAction::WorktreeDiff(request), Outcome::WorktreeDiff(observation)) => {
                let observation = observation.map_err(|e| e.to_string())?;
                self.validate_observation(&scope, &observation)?;
                let value = observation.value;
                if value.workspace != request.workspace
                    || value.repository != request.repository
                    || value.path != request.path
                    || value.side != request.side
                    || value.status_version != request.status_version
                    || value.ignore_whitespace != request.ignore_whitespace
                {
                    return Err("Foreign worktree comparison refused".into());
                }
                self.view.worktree_diff = self
                    .view
                    .displayed_status()
                    .is_some_and(|status| status.version() == request.status_version)
                    .then(|| Arc::new(value));
            }
            _ => return Err("Unexpected Git read result refused".into()),
        }
        Ok(())
    }

    /// Adopt one observation as the current repository snapshot, keeping the
    /// authority rules that already guarded history reads.
    fn accept_snapshot(
        &mut self,
        scope: &GitScope,
        completion: GitCompletion,
    ) -> Result<(), String> {
        let GitCompletion {
            mutation: None,
            observation,
        } = completion
        else {
            return Err("Unexpected Git mutation receipt refused".into());
        };
        self.apply_observation(scope, observation.map_err(|e| e.to_string())?)?;
        self.reconcile_comparison();
        Ok(())
    }

    /// A mutation is proven by its receipt; the follow-up observation is an
    /// independent result and a failed refresh must not hide a completed write.
    fn accept_mutation(
        &mut self,
        scope: &GitScope,
        completion: GitCompletion,
    ) -> Result<(), String> {
        let GitCompletion {
            mutation,
            observation,
        } = completion;
        let receipt = mutation
            .ok_or_else(|| "Git mutation receipt missing".to_owned())?
            .map_err(|error| error.to_string())?;
        if receipt.workspace != scope.workspace
            || receipt.service.backend != scope.workspace.backend
            || self.workspace_root.as_ref() != Some(&receipt.repository.workspace_root)
        {
            return Err("Foreign Git mutation authority refused".into());
        }
        if let Ok(observation) = observation {
            self.apply_observation(scope, observation)?;
        }
        Ok(())
    }

    fn accept_graph(
        &mut self,
        scope: &GitScope,
        query: &GitGraphQuery,
        mut page: GitObservation<GitGraphPage>,
    ) -> Result<(), String> {
        self.validate_observation(scope, &page)?;
        if let Some(previous) = &self.view.graph {
            if previous.service != page.service || previous.repository != page.repository {
                return Err("Stale or foreign Git graph refused".into());
            }
            if previous.revision > page.revision && !self.warm_restored {
                return Err("Stale or foreign Git graph refused".into());
            }
            if query.cursor.is_some() {
                let mut commits = previous.value.commits.clone();
                commits.append(&mut page.value.commits);
                // Preserve the viewport at the tail while bounding retained history.
                if commits.len() > LOG_WINDOW_MAX {
                    commits.drain(..commits.len() - LOG_WINDOW_MAX);
                }
                page.value.commits = commits;
            }
        }
        self.view.graph_filter = Some(query.filter.clone());
        let repository = page.repository.clone();
        self.view.graph = Some(Arc::new(page));
        self.warm_restored = false;
        if query.filter == GitGraphFilter::default() && query.cursor.is_none() {
            self.record_warm(&repository);
        }
        Ok(())
    }

    fn validate_observation<T>(
        &self,
        scope: &GitScope,
        observation: &GitObservation<T>,
    ) -> Result<(), String> {
        if observation.workspace != scope.workspace
            || observation.service.backend != scope.workspace.backend
            || self.workspace_root.as_ref() != Some(&observation.repository.workspace_root)
        {
            return Err("Foreign Git workspace authority refused".into());
        }
        // Authority first: revisions from another Git incarnation are incomparable.
        if let Some(previous) = &self.view.snapshot {
            if previous.service != observation.service
                || previous.repository != observation.repository
            {
                return Err("Git repository or service changed; select the workspace again".into());
            }
            if observation.revision < previous.revision {
                return Err("Stale Git observation refused".into());
            }
        }
        Ok(())
    }

    fn apply_observation(
        &mut self,
        scope: &GitScope,
        observation: GitObservation<GitSnapshot>,
    ) -> Result<(), String> {
        self.validate_observation(scope, &observation)?;
        self.install_observation(observation);
        Ok(())
    }

    fn install_observation(&mut self, observation: GitObservation<GitSnapshot>) {
        self.view.log_offset = 0;
        self.view.log_has_older = observation.value.log.len() >= LOG_PAGE;
        self.view.snapshot = Some(Arc::new(observation));
    }

    /// The controller service that produced the accepted facts. A workspace
    /// lane service and a Git controller service are different identities;
    /// once observations exist, target authority names the controller that
    /// actually produced them.
    fn observed_controller_service(&self) -> Option<&ServiceId> {
        self.view
            .snapshot
            .as_ref()
            .map(|snapshot| &snapshot.service)
            .or_else(|| self.view.graph.as_ref().map(|page| &page.service))
            .or_else(|| self.view.topology.as_ref().map(|page| &page.service))
            .or_else(|| self.view.timeline.as_ref().map(|page| &page.service))
    }

    fn service_matches_target(&self, service: &ServiceId) -> bool {
        match self.observed_controller_service() {
            Some(observed) => observed == service,
            None => self.service_id.as_ref() == Some(service),
        }
    }

    fn reconcile_comparison(&mut self) {
        let Some(target) = self.view.target.as_ref() else {
            return;
        };
        let authority = self.service_matches_target(&target.service)
            && self
                .view
                .scope
                .as_ref()
                .is_some_and(|scope| scope.workspace == target.workspace)
            && self.workspace_root.as_ref() == Some(&target.repository.workspace_root)
            && self
                .view
                .observed_repository()
                .is_none_or(|repository| repository == &target.repository);
        if !authority {
            self.view.target = None;
            self.view.changes = None;
            self.view.diff = None;
        }
    }

    /// A selection restored from the pane state may no longer sit in the
    /// bounded history window, but it is still immutable within the same
    /// service and repository. The backend read validates the commit itself.
    fn admits_restored_target(&self, target: &GitCommitTarget) -> bool {
        let Some(scope) = self.view.scope.as_ref() else {
            return false;
        };
        if scope.workspace != target.workspace {
            return false;
        }
        if !self.service_matches_target(&target.service) {
            return false;
        }
        if self.workspace_root.as_ref() != Some(&target.repository.workspace_root) {
            return false;
        }
        self.view
            .observed_repository()
            .is_none_or(|repository| repository == &target.repository)
    }

    fn accept_log(
        &mut self,
        scope: &GitScope,
        page: GitLogPage,
        completion: GitCompletion,
    ) -> Result<(), String> {
        let GitCompletion {
            mutation: None,
            observation,
        } = completion
        else {
            return Err("Unexpected Git mutation receipt refused".into());
        };
        let mut incoming = observation.map_err(|e| e.to_string())?;
        self.validate_observation(scope, &incoming)?;
        match page {
            GitLogPage::Latest(count) => {
                self.view.log_offset = 0;
                self.view.log_has_older = incoming.value.log.len() >= count;
                self.view.snapshot = Some(Arc::new(incoming));
                self.reconcile_comparison();
            }
            GitLogPage::Older { skip, count } => {
                let Some(previous) = self.view.snapshot.as_ref() else {
                    self.install_observation(incoming);
                    return Ok(());
                };
                if previous.value.status.head.oid != incoming.value.status.head.oid {
                    self.submit(GitIntent {
                        scope: scope.clone(),
                        generation: self.view.generation,
                        action: GitAction::Log(GitLogPage::Latest(LOG_PAGE)),
                    });
                    return Ok(());
                }
                if skip != self.view.log_offset + previous.value.log.len() {
                    return Ok(());
                }
                let page_full = incoming.value.log.len() >= count;
                // A legacy backend or mock that ignores `skip` resends from 0:
                // widen `Latest(skip + count)` once when more commits remain.
                if skip > 0 && incoming.value.log.first() == previous.value.log.first() {
                    if incoming.value.log.len() > previous.value.log.len() {
                        self.view.log_offset = 0;
                        self.view.log_has_older = incoming.value.log.len() >= skip + count;
                        self.view.snapshot = Some(Arc::new(incoming));
                    } else if incoming.value.log.len() >= count && skip + count <= 5000 {
                        self.submit(GitIntent {
                            scope: scope.clone(),
                            generation: self.view.generation,
                            action: GitAction::Log(GitLogPage::Latest(skip + count)),
                        });
                    } else {
                        self.view.log_offset = 0;
                        self.view.log_has_older = false;
                        self.view.snapshot = Some(Arc::new(incoming));
                    }
                    return Ok(());
                }
                let mut combined = previous.value.log.clone();
                let mut seen: std::collections::HashSet<String> =
                    combined.iter().map(|c| c.oid.clone()).collect();
                for commit in incoming.value.log {
                    if seen.insert(commit.oid.clone()) {
                        combined.push(commit);
                    }
                }
                while combined.len() > LOG_WINDOW_MAX {
                    let drop_count = LOG_PAGE.min(combined.len().saturating_sub(LOG_WINDOW_MAX));
                    if drop_count == 0 {
                        break;
                    }
                    combined.drain(..drop_count);
                    self.view.log_offset += drop_count;
                }
                self.view.log_has_older = page_full;
                incoming.value.log = combined;
                self.view.snapshot = Some(Arc::new(incoming));
            }
            GitLogPage::Newer { skip, count } => {
                let Some(previous) = self.view.snapshot.as_ref() else {
                    self.install_observation(incoming);
                    return Ok(());
                };
                if previous.value.status.head.oid != incoming.value.status.head.oid {
                    self.submit(GitIntent {
                        scope: scope.clone(),
                        generation: self.view.generation,
                        action: GitAction::Log(GitLogPage::Latest(LOG_PAGE)),
                    });
                    return Ok(());
                }
                if skip >= self.view.log_offset {
                    return Ok(());
                }
                let _ = count;
                let existing: std::collections::HashSet<String> =
                    previous.value.log.iter().map(|c| c.oid.clone()).collect();
                let mut combined: Vec<GitCommit> = incoming
                    .value
                    .log
                    .into_iter()
                    .filter(|c| !existing.contains(&c.oid))
                    .collect();
                combined.extend(previous.value.log.iter().cloned());
                self.view.log_offset = skip;
                if combined.len() > LOG_WINDOW_MAX {
                    combined.truncate(LOG_WINDOW_MAX);
                    self.view.log_has_older = true;
                }
                incoming.value.log = combined;
                self.view.snapshot = Some(Arc::new(incoming));
            }
        }
        Ok(())
    }

    /// Presence, tool and configuration facts. A root without a repository is
    /// an ordinary answer, so this also lowers presence when a repository
    /// disappears instead of keeping a stale one.
    fn apply_probe(&mut self, probe: GitProbe) -> Result<(), String> {
        let root = self.root_path()?;
        let presence = match (&probe.tool, &probe.state) {
            (GitTool::Missing, _) => GitPresence::ToolMissing,
            (
                GitTool::TooOld {
                    version,
                    requirement,
                },
                _,
            ) => GitPresence::ToolTooOld {
                version: version.clone(),
                requirement: requirement.clone(),
            },
            (GitTool::Available { .. }, Some(GitRepositoryState::Repository(_))) => {
                GitPresence::Repository
            }
            (
                _,
                Some(GitRepositoryState::Unusable {
                    root: reported,
                    reason,
                }),
            ) => {
                if reported != &root {
                    return Err("Foreign Git workspace root refused".into());
                }
                GitPresence::Unusable(*reason)
            }
            (_, Some(GitRepositoryState::Absent { root: reported })) => {
                if reported != &root {
                    return Err("Foreign Git workspace root refused".into());
                }
                GitPresence::Absent
            }
            (GitTool::Available { .. }, None) => GitPresence::Failed,
        };
        self.view
            .setup
            .adopt(&probe.default_branch, probe.identity.as_ref());
        if self.view.presence != presence {
            // Status observed under another presence is not comparable.
            self.view.overview = None;
        }
        self.view.presence = presence;
        self.view.diagnostic = None;
        self.view.probe = Some(Arc::new(probe));
        Ok(())
    }

    fn root_path(&self) -> Result<std::path::PathBuf, String> {
        self.workspace_root
            .clone()
            .ok_or_else(|| "Git setup without a bound workspace".to_owned())
    }

    fn validate<T>(
        &self,
        target: &GitCommitTarget,
        observation: &GitObservation<T>,
    ) -> Result<(), String> {
        if observation.workspace != target.workspace
            || observation.service != target.service
            || observation.repository != target.repository
        {
            return Err("Foreign Git repository authority refused".into());
        }
        if self
            .view
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| observation.revision < snapshot.revision)
        {
            return Err("Stale Git read refused".into());
        }
        Ok(())
    }
}

fn should_silence_bg_error(
    kind: octarium_ui_surface::plugin::RequestKind,
    error: &BackendError,
) -> bool {
    kind == octarium_ui_surface::plugin::RequestKind::BackgroundRead
        && (octarium_ui_surface::plugin::is_link_failure_code(error.code)
            || octarium_ui_surface::plugin::is_link_failure_text(&error.detail))
}

fn run_pending_git_job(pending: &Mutex<Option<Job>>, results: &Mutex<Option<Completed>>) {
    let Some(job) = pending.lock_or_recover().take() else {
        return;
    };
    if job.cancel.is_cancelled() {
        return;
    }
    let result = Outcome::from_result(&job.action, job.work.run());
    if !job.cancel.is_cancelled() {
        *results.lock_or_recover() = Some(Completed {
            scope: job.scope,
            generation: job.generation,
            action: job.action,
            result,
        });
    }
}

impl Drop for GitReader {
    fn drop(&mut self) {
        self.withdraw();
    }
}
