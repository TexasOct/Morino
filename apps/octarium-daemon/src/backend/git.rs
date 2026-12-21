//! Daemon-owned installed Git controllers and bounded, origin-scoped jobs.
//! Reserving a job does not execute it. Cancellation names that exact reservation;
//! neither a disconnected observer nor a failed follow-up read replays a mutation.
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use octarium_api::{BackendError, ErrorCode, ServiceId, WorkspaceKey};
use octarium_git::{GitCancellation, GitController, GitOptions};
use octarium_sync::PoisonExt;
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    error::{WireBackendError, WireErrorCode},
    git::{
        MAX_GIT_SUMMARY_WORKSPACES, OPERATION_GIT_BEGIN, OPERATION_GIT_CANCEL, OPERATION_GIT_RUN,
        OPERATION_GIT_SUMMARIES, WireGitBegin, WireGitJob, WireGitMutationReceipt,
        WireGitObservation, WireGitOperation, WireGitRequest, WireGitResult, WireGitSnapshot,
        WireGitSummariesReply, WireGitSummariesRequest, WireGitSummaryEntry,
    },
    ids::{WirePath, WireWorkspaceKey},
};

pub(super) mod managed_worktree;
pub(crate) mod overview;

const MAX_JOBS: usize = 256;
const MAX_ORIGIN_JOBS: usize = 16;
const MAX_CONTROLLERS: usize = 64;
const RESERVATION_TTL: Duration = Duration::from_secs(60);

type Controller = Arc<Mutex<Option<GitController>>>;
struct Binding {
    service: ServiceId,
    root: PathBuf,
    controller: Controller,
}
struct Job {
    origin: u64,
    workspace: WorkspaceKey,
    root: PathBuf,
    controller: Controller,
    cancel: GitCancellation,
    started: bool,
    created: Instant,
}
#[derive(Default)]
struct State {
    stopping: bool,
    next: u64,
    controllers: HashMap<WorkspaceKey, Binding>,
    jobs: HashMap<u64, Job>,
}
#[derive(Default)]
pub struct GitService {
    state: Mutex<State>,
    pub(crate) overviews: overview::Pool,
}

impl GitService {
    pub fn begin(
        &self,
        origin: u64,
        workspace: WorkspaceKey,
        service: ServiceId,
        root: PathBuf,
    ) -> Result<u64, WireBackendError> {
        let mut state = self.state.lock_or_recover();
        if state.stopping {
            return Err(WireBackendError::new(
                WireErrorCode::Stopping,
                "daemon Git service is stopping",
            ));
        }
        state
            .jobs
            .retain(|_, job| job.started || job.created.elapsed() < RESERVATION_TTL);
        if state.jobs.len() >= MAX_JOBS
            || state
                .jobs
                .values()
                .filter(|job| job.origin == origin)
                .count()
                >= MAX_ORIGIN_JOBS
        {
            return Err(WireBackendError::new(
                WireErrorCode::Busy,
                "daemon Git job capacity reached",
            ));
        }
        if !state.controllers.contains_key(&workspace) && state.controllers.len() >= MAX_CONTROLLERS
        {
            return Err(WireBackendError::new(
                WireErrorCode::Busy,
                "daemon Git controller capacity reached",
            ));
        }
        let binding = state
            .controllers
            .entry(workspace.clone())
            .or_insert_with(|| Binding {
                service: service.clone(),
                root: root.clone(),
                controller: Arc::new(Mutex::new(None)),
            });
        if binding.service != service {
            *binding = Binding {
                service,
                root: root.clone(),
                controller: Arc::new(Mutex::new(None)),
            };
        }
        if binding.root != root {
            return Err(WireBackendError::new(
                WireErrorCode::StaleService,
                "Git workspace root changed; reacquire the workspace",
            ));
        }
        let controller = binding.controller.clone();
        state.next = state.next.checked_add(1).ok_or_else(|| {
            WireBackendError::new(WireErrorCode::Closed, "Git job identity exhausted")
        })?;
        let id = state.next;
        state.jobs.insert(
            id,
            Job {
                origin,
                workspace,
                root,
                controller,
                cancel: GitCancellation::default(),
                started: false,
                created: Instant::now(),
            },
        );
        Ok(id)
    }
    pub fn cancel(&self, origin: u64, id: u64) -> Result<bool, WireBackendError> {
        let state = self.state.lock_or_recover();
        let Some(job) = state.jobs.get(&id) else {
            return Ok(false);
        };
        if job.origin != origin {
            return Err(WireBackendError::new(
                WireErrorCode::Denied,
                "Git job belongs to another connection",
            ));
        }
        job.cancel.cancel();
        Ok(true)
    }
    pub fn begin_shutdown(&self) {
        let mut state = self.state.lock_or_recover();
        state.stopping = true;
        for job in state.jobs.values() {
            job.cancel.cancel();
        }
    }
    pub fn retire(&self, workspace: &WorkspaceKey) {
        let mut state = self.state.lock_or_recover();
        state.controllers.remove(workspace);
        for job in state
            .jobs
            .values()
            .filter(|job| &job.workspace == workspace)
        {
            job.cancel.cancel();
        }
    }
    /// Retire one workspace without interrupting unrelated repositories. A
    /// cancellation flag is not physical completion: wait for each running
    /// job's completion guard to remove it before admitting deletion.
    pub fn drain_workspace(
        &self,
        workspace: &WorkspaceKey,
        deadline: std::time::Instant,
    ) -> Result<(), WireBackendError> {
        self.retire(workspace);
        loop {
            let running = {
                let mut state = self.state.lock_or_recover();
                state
                    .jobs
                    .retain(|_, job| &job.workspace != workspace || job.started);
                state.jobs.values().any(|job| &job.workspace == workspace)
            };
            if !running && !self.overviews.has_holds(workspace) {
                return Ok(());
            }
            if std::time::Instant::now() >= deadline {
                return Err(WireBackendError::new(
                    WireErrorCode::DeadlineExceeded,
                    "workspace Git reads or observations have not physically settled",
                ));
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }
    pub fn release_origin(&self, origin: u64) {
        // Already running operations own their completion and deadline. Only
        // unstarted reservations disappear when their allocating lane closes.
        self.state
            .lock_or_recover()
            .jobs
            .retain(|_, job| job.origin != origin || job.started);
    }
    pub fn run(
        &self,
        daemon: &super::state::DaemonState,
        origin: u64,
        id: u64,
        operation: WireGitOperation,
    ) -> Result<WireGitResult, WireBackendError> {
        let (workspace, root, controller, cancel) = {
            let mut state = self.state.lock_or_recover();
            let job = state.jobs.get_mut(&id).ok_or_else(|| {
                WireBackendError::new(
                    WireErrorCode::NotFound,
                    "Git job reservation expired or completed",
                )
            })?;
            if job.origin != origin {
                return Err(WireBackendError::new(
                    WireErrorCode::Denied,
                    "Git job belongs to another connection",
                ));
            }
            if job.started {
                return Err(WireBackendError::new(
                    WireErrorCode::Busy,
                    "Git job already started; do not replay it",
                ));
            }
            if job.created.elapsed() >= RESERVATION_TTL {
                return Err(WireBackendError::new(
                    WireErrorCode::DeadlineExceeded,
                    "Git reservation expired before execution",
                ));
            }
            job.started = true;
            (
                job.workspace.clone(),
                job.root.clone(),
                job.controller.clone(),
                job.cancel.clone(),
            )
        };
        let _completion = Completion { service: self, id };
        // A reservation is not a reusable authority after its workspace lease
        // is released or the daemon retires/recomposes that workspace.
        let handle = daemon.handle(origin, &workspace)?;
        {
            let state = self.state.lock_or_recover();
            let binding = state
                .controllers
                .get(&workspace)
                .expect("reserved Git controller");
            if binding.service != handle.identity()
                || !Arc::ptr_eq(&binding.controller, &controller)
            {
                return Err(WireBackendError::new(
                    WireErrorCode::StaleService,
                    "Git workspace service was replaced",
                ));
            }
        }
        let mut controller = controller
            .try_lock()
            .map_err(|_| WireBackendError::new(WireErrorCode::Busy, "Git controller is busy"))?;
        // Presence facts and repository creation never wait for a controller
        // that cannot exist yet: a root without `.git` is a valid answer.
        match &operation {
            WireGitOperation::Probe => {
                let probe = GitController::probe(&root, options(), &cancel)
                    .map_err(|error| WireBackendError::from(&error))?;
                return Ok(WireGitResult::Probe {
                    probe: (&probe).try_into()?,
                });
            }
            WireGitOperation::Init { request } => {
                let opened = GitController::init(
                    workspace,
                    &root,
                    request.clone().try_into()?,
                    options(),
                    &cancel,
                )
                .map_err(|error| WireBackendError::from(&error))?;
                *controller = Some(opened);
                // A cached absence must not outlive the repository that now
                // exists; live subscribers are woken by the pool.
                self.overviews.invalidate(&root);
                let opened = controller.as_ref().expect("initialized Git controller");
                return Ok(WireGitResult::Initialized {
                    observation: opened
                        .observe(&cancel)
                        .map_err(|error| WireBackendError::from(&error))
                        .and_then(|value| WireGitObservation::try_from(&value))?,
                });
            }
            _ => {}
        }
        if controller.is_none() {
            *controller = Some(
                GitController::open(workspace.clone(), &root, options(), &cancel)
                    .map_err(|e| WireBackendError::from(&e))?,
            );
        }
        let controller = controller.as_ref().expect("opened Git controller");
        match operation {
            WireGitOperation::Observe { log, skip } => Ok(WireGitResult::Snapshot {
                mutation: None,
                observation: observation(match (skip.unwrap_or(0) as usize, log) {
                    (0, Some(log)) => controller.observe_log(&cancel, log as usize),
                    (0, None) => controller.observe(&cancel),
                    (skip, log) => controller.observe_log_range(
                        &cancel,
                        skip,
                        log.map_or(octarium_git::DEFAULT_LOG, |n| n as usize),
                    ),
                }),
            }),
            WireGitOperation::Mutate { mutation } => {
                let mutation = mutation
                    .try_into()
                    .and_then(|mutation| {
                        if matches!(
                            &mutation,
                            octarium_api::git::GitMutation::AddManagedWorktree { .. }
                                | octarium_api::git::GitMutation::AddWorktree { .. }
                        ) {
                            daemon
                                .member_registry()
                                .require_active_workspace_project(&workspace.workspace, &root)
                                .map_err(|error| WireBackendError::from(&error))?;
                        }
                        let (mutation, path) =
                            managed_worktree::resolve(daemon, controller, mutation)?;
                        let mut receipt = controller
                            .mutate(mutation, &cancel)
                            .map_err(|e| WireBackendError::from(&e))?;
                        receipt.created_worktree = path;
                        Ok(receipt)
                    })
                    .and_then(|receipt| WireGitMutationReceipt::try_from(&receipt));
                // A failed refresh must not erase the independent mutation receipt.
                Ok(WireGitResult::Snapshot {
                    mutation: Some(mutation),
                    observation: observation(controller.observe(&cancel)),
                })
            }
            WireGitOperation::Graph { query } => {
                let observation = controller
                    .graph(&query.try_into()?, &cancel)
                    .map_err(|e| WireBackendError::from(&e))?;
                Ok(WireGitResult::Graph {
                    observation: (&observation).try_into()?,
                })
            }
            WireGitOperation::CommitChanges { target } => {
                let target = target.try_into()?;
                Ok(WireGitResult::CommitChanges {
                    observation: controller
                        .commit_changes(&target, &cancel)
                        .map_err(|e| WireBackendError::from(&e))
                        .and_then(|v| WireGitObservation::try_from(&v))?,
                })
            }
            // Resolved above, before any controller is required. Refuse rather
            // than panic if a future caller moves that early return.
            WireGitOperation::Probe | WireGitOperation::Init { .. } => Err(WireBackendError::new(
                WireErrorCode::Unsupported,
                "presence operations do not dispatch to a controller",
            )),
            WireGitOperation::CommitDiff {
                target,
                file,
                ignore_whitespace,
            } => {
                let (target, file) = (target.try_into()?, file.try_into()?);
                Ok(WireGitResult::CommitDiff {
                    observation: controller
                        .commit_diff_with_options(&target, &file, ignore_whitespace, &cancel)
                        .map_err(|e| WireBackendError::from(&e))
                        .and_then(|v| WireGitObservation::try_from(&v))?,
                })
            }
            WireGitOperation::WorktreeDiff { request } => {
                let request = request.try_into()?;
                Ok(WireGitResult::WorktreeDiff {
                    observation: controller
                        .worktree_diff(&request, &cancel)
                        .map_err(|e| WireBackendError::from(&e))
                        .and_then(|v| WireGitObservation::try_from(&v))?,
                })
            }
        }
    }
}
/// Opening, probing, mutation and refresh are separate bounded calls. Their
/// combined ceiling must remain below the client's 30 s request deadline,
/// including initial controller discovery.
pub(super) fn options() -> GitOptions {
    GitOptions {
        timeout: Duration::from_secs(8),
        ..GitOptions::default()
    }
}

fn observation(
    value: Result<octarium_api::git::GitObservation<octarium_api::git::GitSnapshot>, BackendError>,
) -> Result<WireGitObservation<WireGitSnapshot>, WireBackendError> {
    value
        .map_err(|e| WireBackendError::from(&e))
        .and_then(|v| WireGitObservation::try_from(&v))
}
struct Completion<'a> {
    service: &'a GitService,
    id: u64,
}
impl Drop for Completion<'_> {
    fn drop(&mut self) {
        self.service.state.lock_or_recover().jobs.remove(&self.id);
    }
}

pub fn answer(
    state: &super::state::DaemonState,
    origin: u64,
    request: &octarium_protocol::OperationRequest,
) -> octarium_protocol::Outcome {
    let result = (|| -> Result<serde_json::Value, WireBackendError> {
        // Cancellation remains an out-of-band memory flag during deletion.
        let _admission = if request.name.as_str() == OPERATION_GIT_CANCEL {
            None
        } else {
            Some(state.workspace_operation()?)
        };
        match request.name.as_str() {
            OPERATION_GIT_SUMMARIES => {
                let body: WireGitSummariesRequest =
                    serde_json::from_value(request.arguments.clone())
                        .map_err(|e| WireBackendError::invalid(e.to_string()))?;
                schema(body.schema)?;
                if body.workspaces.len() > MAX_GIT_SUMMARY_WORKSPACES {
                    return Err(WireBackendError::invalid(
                        "too many workspaces requested for Git summaries",
                    ));
                }
                let reply = git_summaries(state, &body)?;
                serde_json::to_value(reply).map_err(|e| WireBackendError::invalid(e.to_string()))
            }
            OPERATION_GIT_BEGIN => {
                let body: WireGitBegin = serde_json::from_value(request.arguments.clone())
                    .map_err(|e| WireBackendError::invalid(e.to_string()))?;
                schema(body.schema)?;
                let workspace = body.workspace.to_api()?;
                let handle = state.handle(origin, &workspace)?;
                let registry = state.registry_snapshot()?.to_api()?;
                let definition = registry
                    .workspaces
                    .iter()
                    .find(|v| v.id == workspace.workspace)
                    .ok_or_else(|| {
                        WireBackendError::new(
                            WireErrorCode::NotFound,
                            "Git workspace is no longer registered",
                        )
                    })?;
                let id = state.git.begin(
                    origin,
                    workspace,
                    handle.identity(),
                    definition.root().to_path_buf(),
                )?;
                serde_json::to_value(WireGitJob {
                    schema: WIRE_SCHEMA_VERSION,
                    graph: true,
                    topology: true,
                    diff_whitespace: true,
                    worktree_diff: true,
                    graph_filters: true,
                    job: id,
                })
                .map_err(|e| WireBackendError::invalid(e.to_string()))
            }
            OPERATION_GIT_CANCEL => {
                let body: WireGitJob = serde_json::from_value(request.arguments.clone())
                    .map_err(|e| WireBackendError::invalid(e.to_string()))?;
                schema(body.schema)?;
                Ok(serde_json::Value::Bool(state.git.cancel(origin, body.job)?))
            }
            OPERATION_GIT_RUN => {
                let body: WireGitRequest = serde_json::from_value(request.arguments.clone())
                    .map_err(|e| WireBackendError::invalid(e.to_string()))?;
                schema(body.schema)?;
                serde_json::to_value(state.git.run(state, origin, body.job, body.operation)?)
                    .map_err(|e| WireBackendError::invalid(e.to_string()))
            }
            _ => Err(WireBackendError::from(&BackendError::new(
                ErrorCode::Unsupported,
                "unknown Git operation",
            ))),
        }
    })();
    match result {
        Ok(v) => crate::ipc::outcome::completed(&v),
        Err(e) => crate::ipc::outcome::failed(e),
    }
}
fn schema(value: u32) -> Result<(), WireBackendError> {
    if octarium_wire::schema_is_supported(value) {
        Ok(())
    } else {
        Err(WireBackendError::invalid("Git schema mismatch"))
    }
}

fn git_summaries(
    state: &super::state::DaemonState,
    request: &WireGitSummariesRequest,
) -> Result<WireGitSummariesReply, WireBackendError> {
    let deadline = Instant::now() + Duration::from_millis(500);
    let registry = loop {
        match state.registry_snapshot().and_then(|s| s.to_api()) {
            Ok(snapshot) => break snapshot,
            Err(error)
                if matches!(error.code, WireErrorCode::Busy) && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => return Err(error),
        }
    };
    let backend = state.info().backend_id.as_str();
    let requested: std::collections::HashSet<octarium_domain::workspace::WorkspaceId> = request
        .workspaces
        .iter()
        .filter_map(|wire| wire.to_api().ok())
        .filter(|key| key.backend.as_str() == backend)
        .map(|key| key.workspace)
        .collect();
    let filter_by_request = !request.workspaces.is_empty();
    let mut cache: HashMap<PathBuf, Option<(Option<String>, PathBuf, bool)>> = HashMap::new();
    let mut summaries = Vec::new();
    for workspace in registry.workspaces {
        if filter_by_request && !requested.contains(&workspace.id) {
            continue;
        }
        if summaries.len() >= MAX_GIT_SUMMARY_WORKSPACES {
            break;
        }
        let root = workspace.root().to_path_buf();
        if !root.is_dir() {
            continue;
        }
        let probed = cache
            .entry(root.clone())
            .or_insert_with(|| probe_summary(&root));
        if let Some((branch, worktree, linked_worktree)) = probed {
            let key = WorkspaceKey {
                backend: octarium_api::BackendId::parse(backend.to_owned())
                    .map_err(WireBackendError::invalid)?,
                workspace: workspace.id,
            };
            summaries.push(WireGitSummaryEntry {
                workspace: WireWorkspaceKey::from(&key),
                root: WirePath::from_path(&root)?,
                branch: branch.clone(),
                worktree: WirePath::from_path(worktree)?,
                linked_worktree: *linked_worktree,
            });
        }
    }
    Ok(WireGitSummariesReply {
        schema: WIRE_SCHEMA_VERSION,
        summaries,
    })
}

fn probe_summary(path: &std::path::Path) -> Option<(Option<String>, PathBuf, bool)> {
    let rev = run_bounded_git(
        path,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-dir",
            "--git-common-dir",
        ],
    )?;
    let mut lines = rev.lines();
    let worktree = PathBuf::from(lines.next()?.trim());
    let git_dir = PathBuf::from(lines.next()?.trim());
    let common_dir = PathBuf::from(lines.next()?.trim());
    let branch = run_bounded_git(path, &["symbolic-ref", "--quiet", "--short", "HEAD"])
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    Some((branch, worktree, git_dir != common_dir))
}

fn run_bounded_git(path: &std::path::Path, args: &[&str]) -> Option<String> {
    use std::io::Read as _;
    use std::process::{Command, Stdio};
    let mut child = Command::new("git")
        .arg("-C")
        .arg(path)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let mut stdout = String::new();
                child.stdout.take()?.read_to_string(&mut stdout).ok()?;
                return Some(stdout);
            }
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

#[cfg(test)]
mod tests;
