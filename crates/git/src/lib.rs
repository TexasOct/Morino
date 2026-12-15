//! Headless Git controller over installed Git, shared by the local backend
//! and its clients' host adapters. Calls are blocking: execute on a host
//! background worker, never in GPUI render/update. A controller is bound to one
//! canonical workspace directory and serializes operations with Busy admission
//! (no unbounded internal queue). It does not register workspaces.
mod diff;
mod graph;
mod mutation;
mod parse;
mod process;
mod topology;

use std::{
    path::{Path, PathBuf},
    sync::{Mutex, TryLockError},
    time::SystemTime,
};

use octarium_api::{
    error::{BackendError, ErrorCode},
    git::{
        GitBranch, GitIdentity, GitInitRequest, GitMutation, GitMutationReceipt, GitObservation,
        GitProbe, GitRemote, GitRepository, GitRepositoryState, GitSnapshot, GitStatus, GitTool,
        GitUnusable, GitWorktree,
    },
    identity::{ResourceKey, ServiceId, WorkspaceKey, allocate_service_id},
};
use process::Operation;
pub use process::{GitCancellation, GitOptions};

pub struct GitController {
    service: ServiceId,
    workspace: WorkspaceKey,
    repository: GitRepository,
    options: GitOptions,
    revision: Mutex<u64>,
    binding_identity: [(u64, u64); 3],
}

impl GitController {
    /// `root` comes from the host's registered project/workspace, not cwd.
    /// A subdirectory binding scopes changed paths but not refs/worktrees.
    pub fn open(
        workspace: WorkspaceKey,
        root: impl AsRef<Path>,
        options: GitOptions,
        cancel: &GitCancellation,
    ) -> Result<Self, BackendError> {
        if options.output_limit == 0 || options.timeout.is_zero() {
            return Err(process::invalid("Git limits must be positive"));
        }
        let root = canonical_directory(root.as_ref())?;
        let op = Operation::new(&options, cancel);
        let capability = op.run(&root, &process::arguments(&["--version"]), &[])?;
        if capability.code != Some(0) {
            return Err(BackendError::new(
                ErrorCode::Unsupported,
                format!(
                    "installed Git lacks required no-lazy-fetch support: {}",
                    String::from_utf8_lossy(&capability.stderr)
                ),
            ));
        }
        let repository = discover(&op, &root)?;
        // Validate the actual required NUL formats, not a version-string guess.
        read_status(&op, &repository)?;
        read_worktrees(&op, &repository)?;
        let binding_identity = binding_identity(&repository)?;
        let service = allocate_service_id(workspace.backend.clone())?;
        Ok(Self {
            service,
            workspace,
            repository,
            options,
            revision: Mutex::new(0),
            binding_identity,
        })
    }

    pub fn service(&self) -> &ServiceId {
        &self.service
    }
    pub fn workspace(&self) -> &WorkspaceKey {
        &self.workspace
    }
    pub fn repository(&self) -> &GitRepository {
        &self.repository
    }

    /// Read repository and installed-tool facts without opening a controller.
    /// A root without `.git` is `GitRepositoryState::Absent`, never an error:
    /// a host can then offer to create one. Blocking: run it on a background
    /// worker. The probe performs no writes and allocates no service identity.
    pub fn probe(
        root: impl AsRef<Path>,
        options: GitOptions,
        cancel: &GitCancellation,
    ) -> Result<GitProbe, BackendError> {
        if options.output_limit == 0 || options.timeout.is_zero() {
            return Err(process::invalid("Git limits must be positive"));
        }
        let root = canonical_directory(root.as_ref())?;
        let op = Operation::new(&options, cancel);
        let tool = probe_tool(&op, &root)?;
        if !matches!(tool, GitTool::Available { .. }) {
            // Without a usable tool no repository fact can be read.
            return Ok(GitProbe {
                tool,
                state: None,
                identity: None,
                default_branch: DEFAULT_BRANCH.to_owned(),
            });
        }
        let state = match discover(&op, &root) {
            Ok(repository) => Some(GitRepositoryState::Repository(repository)),
            Err(error) if error.code == ErrorCode::NotFound => Some(classify_absence(&op, &root)?),
            Err(error) => return Err(error),
        };
        Ok(GitProbe {
            tool,
            state,
            identity: read_identity(&op, &root)?,
            default_branch: read_config(&op, &root, "init.defaultBranch")?
                .unwrap_or_else(|| DEFAULT_BRANCH.to_owned()),
        })
    }

    /// Create a repository at the workspace root and open its controller.
    /// Refuses instead of writing over an existing `.git` entry or a root that
    /// already belongs to another worktree: a nested repository is never a
    /// sensible onboarding result. Identity is written to repository-local
    /// configuration only when that scope does not define one.
    pub fn init(
        workspace: WorkspaceKey,
        root: impl AsRef<Path>,
        request: GitInitRequest,
        options: GitOptions,
        cancel: &GitCancellation,
    ) -> Result<Self, BackendError> {
        if options.output_limit == 0 || options.timeout.is_zero() {
            return Err(process::invalid("Git limits must be positive"));
        }
        let root = canonical_directory(root.as_ref())?;
        let op = Operation::new(&options, cancel);
        if !matches!(probe_tool(&op, &root)?, GitTool::Available { .. }) {
            return Err(BackendError::new(
                ErrorCode::Unsupported,
                "installed Git cannot create a repository",
            ));
        }
        let branch = request.initial_branch;
        validate_ref(&op, &root, &branch)?;
        let inside = op.run(
            &root,
            &process::arguments(&["rev-parse", "--is-inside-work-tree"]),
            &[],
        )?;
        if inside.code == Some(0) && process::text(&inside.stdout)?.trim_end() == "true" {
            return Err(BackendError::new(
                ErrorCode::Conflict,
                "workspace already belongs to a Git worktree",
            ));
        }
        if std::fs::symlink_metadata(root.join(".git")).is_ok() {
            return Err(BackendError::new(
                ErrorCode::Conflict,
                "workspace already has a .git entry",
            ));
        }
        op.run(
            &root,
            &process::arguments(&["init", "-q", "-b", &branch]),
            &[],
        )?
        .success()?;
        if let Some(identity) = request.identity {
            write_identity(&op, &root, &identity)?;
        }
        Self::open(workspace, root, options, cancel)
    }

    pub fn observe(
        &self,
        cancel: &GitCancellation,
    ) -> Result<GitObservation<GitSnapshot>, BackendError> {
        self.observe_log(cancel, DEFAULT_LOG)
    }

    /// Like [`Self::observe`], reading the newest `log` commits of history.
    /// The count is clamped, so a peer cannot ask for an unbounded read.
    pub fn observe_log(
        &self,
        cancel: &GitCancellation,
        log: usize,
    ) -> Result<GitObservation<GitSnapshot>, BackendError> {
        self.observe_log_range(cancel, 0, log)
    }

    /// Reads `log` commits of history starting after `skip` commits from HEAD.
    /// The per-request count is clamped, so a peer cannot ask for an unbounded read.
    pub fn observe_log_range(
        &self,
        cancel: &GitCancellation,
        skip: usize,
        log: usize,
    ) -> Result<GitObservation<GitSnapshot>, BackendError> {
        let count = log.clamp(1, MAX_LOG).to_string();
        let skip_arg = (skip > 0).then(|| format!("--skip={skip}"));
        self.observe_with(cancel, |op| {
            let status = read_status(op, &self.repository)?;
            let log = if let Some(oid) = &status.head.oid {
                let mut args = vec!["log", "-n", &count];
                if let Some(skip_arg) = &skip_arg {
                    args.push(skip_arg);
                }
                args.extend([
                    "-z",
                    "--no-decorate",
                    "--no-show-signature",
                    "--no-notes",
                    "--no-color",
                    "--encoding=UTF-8",
                    "--topo-order",
                    "--format=%H%x00%P%x00%ct%x00%an%x00%s",
                    oid,
                    "--",
                ]);
                parse::log(&op.read(&self.repository.worktree_root, &args)?)?
            } else {
                Vec::new()
            };
            Ok(GitSnapshot {
                status,
                log,
                branches: read_branches(op, &self.repository)?,
                worktrees: read_worktrees(op, &self.repository)?,
                remotes: read_remotes(op, &self.repository)?,
            })
        })
    }

    pub fn status(
        &self,
        cancel: &GitCancellation,
    ) -> Result<GitObservation<GitStatus>, BackendError> {
        self.observe_with(cancel, |op| read_status(op, &self.repository))
    }

    pub fn branches(
        &self,
        cancel: &GitCancellation,
    ) -> Result<GitObservation<Vec<GitBranch>>, BackendError> {
        self.observe_with(cancel, |op| read_branches(op, &self.repository))
    }

    pub fn worktrees(
        &self,
        cancel: &GitCancellation,
    ) -> Result<GitObservation<Vec<GitWorktree>>, BackendError> {
        self.observe_with(cancel, |op| read_worktrees(op, &self.repository))
    }

    pub fn remotes(
        &self,
        cancel: &GitCancellation,
    ) -> Result<GitObservation<Vec<GitRemote>>, BackendError> {
        self.observe_with(cancel, |op| read_remotes(op, &self.repository))
    }

    /// Inspect one listed, existing worktree. The originating WorkspaceKey
    /// remains attached; this grants no Files access or workspace registration.
    /// Submit individual calls on the host worker for independent errors/cancel.
    pub fn worktree_status(
        &self,
        path: &Path,
        cancel: &GitCancellation,
    ) -> Result<GitObservation<GitStatus>, BackendError> {
        let observation = self.observe_with(cancel, |op| {
            let tree = self.listed_worktree(op, path)?;
            let repository = discover(op, &canonical_directory(&tree.path)?)?;
            if repository.common_directory != self.repository.common_directory {
                return Err(BackendError::new(
                    ErrorCode::ChangedDuringOperation,
                    "worktree repository changed",
                ));
            }
            Ok((repository.clone(), read_status(op, &repository)?))
        })?;
        let (repository, value) = observation.value;
        Ok(GitObservation {
            service: observation.service,
            workspace: observation.workspace,
            repository,
            revision: observation.revision,
            observed_at: observation.observed_at,
            value,
        })
    }

    /// No automatic retry: a cancelled/timed-out mutation may have taken effect.
    /// Refresh before deciding what to do next. No force variants are offered.
    pub fn mutate(
        &self,
        mutation: GitMutation,
        cancel: &GitCancellation,
    ) -> Result<GitMutationReceipt, BackendError> {
        self.with_operation(cancel, |op, revision| {
            self.apply_mutation(op, mutation)?;
            Ok(GitMutationReceipt {
                service: self.service.clone(),
                workspace: self.workspace.clone(),
                repository: self.repository.clone(),
                revision,
                created_worktree: None,
            })
        })
    }

    fn observe_with<T>(
        &self,
        cancel: &GitCancellation,
        read: impl FnOnce(&Operation<'_>) -> Result<T, BackendError>,
    ) -> Result<GitObservation<T>, BackendError> {
        self.with_operation(cancel, |op, revision| {
            let value = read(op)?;
            op.check()?;
            // External Git can still change between commands; this is a
            // timestamped observation, never an atomic filesystem snapshot.
            self.validate_binding(op)?;
            Ok(GitObservation {
                service: self.service.clone(),
                workspace: self.workspace.clone(),
                repository: self.repository.clone(),
                revision,
                observed_at: SystemTime::now(),
                value,
            })
        })
    }

    fn with_operation<T>(
        &self,
        cancel: &GitCancellation,
        run: impl FnOnce(&Operation<'_>, u64) -> Result<T, BackendError>,
    ) -> Result<T, BackendError> {
        let result = (|| {
            let mut revision = self.revision.try_lock().map_err(|error| match error {
                TryLockError::WouldBlock => {
                    BackendError::new(ErrorCode::Busy, "Git controller is busy")
                }
                TryLockError::Poisoned(_) => {
                    BackendError::new(ErrorCode::WorkerFailed, "Git controller state poisoned")
                }
            })?;
            let op = Operation::new(&self.options, cancel);
            op.check()?;
            self.validate_binding(&op)?;
            // Advance before effects, even if a mutation is interrupted. A later
            // result cannot reuse the earlier revision after uncertain effects.
            *revision = revision.checked_add(1).ok_or_else(|| {
                BackendError::new(ErrorCode::WorkerFailed, "Git revision exhausted")
            })?;
            run(&op, *revision)
        })();
        result.map_err(|mut error| {
            error.resource = Some(Box::new(ResourceKey::Workspace(self.workspace.clone())));
            error
        })
    }

    fn validate_binding(&self, op: &Operation<'_>) -> Result<(), BackendError> {
        let root = canonical_directory(&self.repository.workspace_root)?;
        if root != self.repository.workspace_root
            || binding_identity(&self.repository)? != self.binding_identity
            || discover(op, &root)? != self.repository
        {
            return Err(BackendError::new(
                ErrorCode::ChangedDuringOperation,
                "Git workspace/repository binding changed; reopen the controller",
            ));
        }
        Ok(())
    }

    fn listed_worktree(
        &self,
        op: &Operation<'_>,
        path: &Path,
    ) -> Result<GitWorktree, BackendError> {
        if !path.is_absolute() {
            return Err(process::invalid("worktree path must be absolute"));
        }
        let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        read_worktrees(op, &self.repository)?
            .into_iter()
            .find(|tree| {
                std::fs::canonicalize(&tree.path).unwrap_or_else(|_| tree.path.clone()) == target
            })
            .ok_or_else(|| {
                BackendError::new(
                    ErrorCode::NotFound,
                    "path is not a worktree of this repository",
                )
            })
    }
}

fn binding_identity(repository: &GitRepository) -> Result<[(u64, u64); 3], BackendError> {
    let mut result = [(0, 0); 3];
    for (slot, path) in result.iter_mut().zip([
        &repository.workspace_root,
        &repository.git_directory,
        &repository.common_directory,
    ]) {
        let metadata = std::fs::metadata(path).map_err(|error| {
            BackendError::new(ErrorCode::ChangedDuringOperation, error.to_string())
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            *slot = (metadata.dev(), metadata.ino());
        }
        #[cfg(not(unix))]
        {
            let _ = (slot, metadata);
        }
    }
    Ok(result)
}

fn canonical_directory(path: &Path) -> Result<PathBuf, BackendError> {
    let root = std::fs::canonicalize(path)
        .map_err(|error| BackendError::new(ErrorCode::NotFound, error.to_string()))?;
    if !root.is_dir() {
        return Err(process::invalid("Git workspace root must be a directory"));
    }
    Ok(root)
}

fn discover(op: &Operation<'_>, root: &Path) -> Result<GitRepository, BackendError> {
    let output = op.run(
        root,
        &process::arguments(&["rev-parse", "--path-format=absolute", "--show-toplevel"]),
        &[],
    )?;
    if output.code != Some(0) {
        return Err(BackendError::new(
            ErrorCode::NotFound,
            format!(
                "no supported Git worktree at workspace root: {}",
                String::from_utf8_lossy(&output.stderr)
            ),
        ));
    }
    let worktree_root = canonical_directory(&parse::line_path(&output.stdout)?)?;
    if !root.starts_with(&worktree_root) {
        return Err(process::invalid(
            "workspace is outside discovered Git worktree",
        ));
    }
    let git_directory = canonical_directory(&parse::line_path(
        &op.read(root, &["rev-parse", "--absolute-git-dir"])?,
    )?)?;
    let common_directory = canonical_directory(&parse::line_path(&op.read(
        root,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?)?)?;
    Ok(GitRepository {
        common_directory,
        git_directory,
        worktree_root,
        workspace_root: root.to_path_buf(),
    })
}

fn read_status(op: &Operation<'_>, repository: &GitRepository) -> Result<GitStatus, BackendError> {
    let mut status = parse::status(&op.read(
        &repository.worktree_root,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ],
    )?)?;
    attach_lines(op, repository, &mut status)?;
    let scope = repository
        .workspace_root
        .strip_prefix(&repository.worktree_root)
        .map_err(|_| process::invalid("invalid Git scope"))?;
    if !scope.as_os_str().is_empty() {
        status.paths.retain(|entry| {
            let inside = |path: &octarium_api::git::GitPath| {
                process::native_path(path.as_bytes()).is_ok_and(|path| path.starts_with(scope))
            };
            inside(&entry.path) || entry.original_path.as_ref().is_some_and(inside)
        });
    }
    Ok(status)
}

/// Commits a plain observation reads, and the most any observation may read.
pub const DEFAULT_LOG: usize = 100;
pub const MAX_LOG: usize = 5000;

/// Line counts are a presentation aid: a failed count leaves the path
/// unmeasured instead of failing the whole status.
fn attach_lines(
    op: &Operation<'_>,
    repository: &GitRepository,
    status: &mut GitStatus,
) -> Result<(), BackendError> {
    let numstat = |cached: bool| {
        let mut args = vec!["diff", "--numstat", "-z", "--no-ext-diff", "--no-textconv"];
        if cached {
            args.push("--cached");
        }
        op.read(&repository.worktree_root, &args)
            .ok()
            .and_then(|bytes| parse::numstat(&bytes).ok())
            .unwrap_or_default()
    };
    let (worktree, index) = (numstat(false), numstat(true));
    for entry in &mut status.paths {
        let key = entry.path.as_bytes();
        entry.index_lines = index.get(key).copied();
        entry.worktree_lines = worktree.get(key).copied();
        if entry.worktree == octarium_api::git::GitChange::Untracked {
            entry.worktree_lines = untracked_lines(&repository.worktree_root, key);
        }
    }
    Ok(())
}

/// Every line of a new text file is an addition. Large or binary files stay
/// unmeasured.
fn untracked_lines(root: &Path, name: &[u8]) -> Option<octarium_api::git::GitLineStats> {
    const LIMIT: u64 = 1024 * 1024;
    let path = root.join(process::native_path(name).ok()?);
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > LIMIT {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    if bytes.contains(&0) {
        return None;
    }
    let newlines = bytes.iter().filter(|byte| **byte == b'\n').count() as u64;
    let tail = u64::from(bytes.last().is_some_and(|byte| *byte != b'\n'));
    Some(octarium_api::git::GitLineStats {
        added: newlines + tail,
        removed: 0,
    })
}

fn read_branches(
    op: &Operation<'_>,
    repository: &GitRepository,
) -> Result<Vec<GitBranch>, BackendError> {
    parse::branches(&op.read(
        &repository.worktree_root,
        &[
            "for-each-ref",
            "--format=%(refname)%00%(objectname)%00%(HEAD)%00%(upstream)%00%(symref)",
            "refs/heads/",
            "refs/remotes/",
        ],
    )?)
}

fn read_worktrees(
    op: &Operation<'_>,
    repository: &GitRepository,
) -> Result<Vec<GitWorktree>, BackendError> {
    parse::worktrees(&op.read(
        &repository.worktree_root,
        &["worktree", "list", "--porcelain", "-z"],
    )?)
}

fn read_remotes(
    op: &Operation<'_>,
    repository: &GitRepository,
) -> Result<Vec<GitRemote>, BackendError> {
    let output = op.run(
        &repository.worktree_root,
        &process::arguments(&["config", "--null", "--get-regexp", "^remote\\."]),
        &[],
    )?;
    if output.code == Some(1) && output.stdout.is_empty() && output.stderr.is_empty() {
        return Ok(Vec::new());
    }
    parse::remotes(&output.success()?)
}

/// Used when configuration does not name a preferred initial branch.
const DEFAULT_BRANCH: &str = "main";
/// Every command runs with `--no-lazy-fetch`; a tool that rejects it cannot be
/// used safely. Version is advisory copy for the host, not the capability test.
const MINIMUM_GIT: &str = "Git 2.45 or newer";

fn probe_tool(op: &Operation<'_>, root: &Path) -> Result<GitTool, BackendError> {
    // Ask the version without the prelude: an outdated tool rejects the
    // prelude, and its version is exactly what the host needs to explain.
    let version = match op.run_unprefixed(root, &["--version"], &[]) {
        Ok(output) => output,
        // A missing executable is an environment state, not a Git failure.
        Err(error) if error.code == ErrorCode::NotFound => return Ok(GitTool::Missing),
        Err(error) => return Err(error),
    };
    if version.code != Some(0) {
        return Err(BackendError::new(
            ErrorCode::Unsupported,
            "installed Git cannot report its version",
        ));
    }
    let version = parse_version(process::text(&version.stdout)?);
    // Global options are only validated before a subcommand starts, so this
    // exercises the same flag every controller command already depends on.
    let capability = op.run(
        root,
        &process::arguments(&["--no-lazy-fetch", "--version"]),
        &[],
    )?;
    if capability.code == Some(0) {
        return Ok(GitTool::Available { version });
    }
    Ok(GitTool::TooOld {
        version,
        requirement: MINIMUM_GIT.to_owned(),
    })
}

fn parse_version(stdout: &str) -> String {
    stdout
        .split_whitespace()
        .last()
        .unwrap_or("unknown")
        .to_owned()
}

/// Distinguish a workspace that has no repository from one whose repository
/// entry exists but cannot be used. The two need different host guidance and
/// only the first may be initialized.
fn classify_absence(op: &Operation<'_>, root: &Path) -> Result<GitRepositoryState, BackendError> {
    let bare = op.run(
        root,
        &process::arguments(&["rev-parse", "--is-bare-repository"]),
        &[],
    )?;
    if bare.code == Some(0) && process::text(&bare.stdout)?.trim_end() == "true" {
        return Ok(GitRepositoryState::Unusable {
            root: root.to_path_buf(),
            reason: GitUnusable::BareRepository,
        });
    }
    // `discover` already failed, so a `.git` entry that exists here is one Git
    // refuses to resolve. Creating another repository over it would hide the
    // damage instead of reporting it.
    if std::fs::symlink_metadata(root.join(".git")).is_ok() {
        return Ok(GitRepositoryState::Unusable {
            root: root.to_path_buf(),
            reason: GitUnusable::Metadata,
        });
    }
    Ok(GitRepositoryState::Absent {
        root: root.to_path_buf(),
    })
}

fn read_config(op: &Operation<'_>, root: &Path, key: &str) -> Result<Option<String>, BackendError> {
    let output = op.run(root, &process::arguments(&["config", "--get", key]), &[])?;
    if output.code != Some(0) {
        // Exit 1 means "unset"; any other refusal leaves the value unknown to
        // a probe, and the onboarding step re-checks before writing.
        return Ok(None);
    }
    let value = process::text(&output.stdout)?
        .trim_end_matches(['\n', '\r'])
        .to_owned();
    Ok((!value.is_empty()).then_some(value))
}

fn read_identity(op: &Operation<'_>, root: &Path) -> Result<Option<GitIdentity>, BackendError> {
    let name = read_config(op, root, "user.name")?;
    let email = read_config(op, root, "user.email")?;
    Ok(match (name, email) {
        (Some(name), Some(email)) => Some(GitIdentity { name, email }),
        _ => None,
    })
}

fn validate_ref(op: &Operation<'_>, root: &Path, branch: &str) -> Result<(), BackendError> {
    if branch.is_empty() || branch.starts_with('-') || branch.contains('\0') {
        return Err(process::invalid("invalid initial branch name"));
    }
    let output = op.run(
        root,
        &process::arguments(&["check-ref-format", &format!("refs/heads/{branch}")]),
        &[],
    )?;
    if output.code != Some(0) {
        return Err(process::invalid("invalid initial branch name"));
    }
    Ok(())
}

/// Write repository-local identity only into unset local keys. A value that is
/// already configured, locally or globally, is left exactly as it is.
pub(crate) fn write_identity(
    op: &Operation<'_>,
    root: &Path,
    identity: &GitIdentity,
) -> Result<(), BackendError> {
    for (key, value) in [
        ("user.name", &identity.name),
        ("user.email", &identity.email),
    ] {
        if value.trim().is_empty() || value.contains('\0') || value.contains(['\n', '\r']) {
            return Err(process::invalid(
                "repository identity must be non-empty single-line text",
            ));
        }
        let local = op.run(
            root,
            &process::arguments(&["config", "--local", "--get", key]),
            &[],
        )?;
        if local.code == Some(0) && !local.stdout.is_empty() {
            return Err(BackendError::new(
                ErrorCode::Conflict,
                "repository identity is already configured",
            ));
        }
    }
    for (key, value) in [
        ("user.name", &identity.name),
        ("user.email", &identity.email),
    ] {
        op.run(
            root,
            &process::arguments(&["config", "--local", key, value]),
            &[],
        )?
        .success()?;
    }
    Ok(())
}

/// A remote is a name plus an opaque destination. Validate what must be
/// unambiguous locally; reachability is not this controller's business.
pub(crate) fn validate_remote(name: &str, url: &str, limit: usize) -> Result<(), BackendError> {
    let bad_name = name.is_empty()
        || name.starts_with('-')
        || name == "."
        || name == ".."
        || name.contains(['\0', ' ', '\t', '\n', '/', '\r']);
    if bad_name {
        return Err(process::invalid("invalid remote name"));
    }
    let bad_url = url.is_empty()
        || url.starts_with('-')
        || url.contains('\0')
        || url.contains(['\n', '\r'])
        || url.len() > limit;
    if bad_url {
        return Err(process::invalid("invalid remote URL"));
    }
    Ok(())
}
