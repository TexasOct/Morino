//! Shared invalidation and single-flight status reads for an exact workspace root.
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use octarium_api::{
    BackendId, WorkspaceKey,
    git::{GitRepository, GitRepositoryState},
    observe::resources::GitOverview,
};
use octarium_git::{GitCancellation, GitController, GitOptions};
use octarium_sync::PoisonExt;
use octarium_wire::error::{WireBackendError, WireErrorCode};
use tokio::sync::watch;

const MAX_SOURCES: usize = 64;
const MAX_OBSERVERS: usize = 256;
const MIN_REFRESH_INTERVAL: Duration = Duration::from_millis(100);
/// A root without a repository still re-probes periodically: a repository can
/// appear through a parent path the non-recursive watcher never sees.
const ABSENT_RECHECK: Duration = Duration::from_secs(15);

type Identity = (u64, u64);
#[derive(PartialEq, Eq, Hash)]
struct Key(BackendId, PathBuf, Identity);

#[derive(Default)]
pub(crate) struct Pool {
    sources: Mutex<HashMap<Key, Weak<Source>>>,
    holds: Mutex<HashMap<WorkspaceKey, usize>>,
}

pub(crate) struct Hold<'a> {
    pool: &'a Pool,
    workspace: WorkspaceKey,
}

impl Drop for Hold<'_> {
    fn drop(&mut self) {
        let mut holds = self.pool.holds.lock_or_recover();
        let count = holds.get_mut(&self.workspace).expect("registered Git hold");
        *count -= 1;
        if *count == 0 {
            holds.remove(&self.workspace);
        }
    }
}

impl Pool {
    pub(crate) fn hold(&self, workspace: &WorkspaceKey) -> Result<Hold<'_>, WireBackendError> {
        let mut holds = self.holds.lock_or_recover();
        if holds.values().sum::<usize>() >= MAX_OBSERVERS {
            return Err(WireBackendError::new(
                WireErrorCode::Backpressure,
                "Git observer limit reached",
            ));
        }
        *holds.entry(workspace.clone()).or_default() += 1;
        Ok(Hold {
            pool: self,
            workspace: workspace.clone(),
        })
    }

    pub(crate) fn has_holds(&self, workspace: &WorkspaceKey) -> bool {
        self.holds.lock_or_recover().contains_key(workspace)
    }

    pub(crate) fn subscribe(
        &self,
        workspace: &WorkspaceKey,
        root: &Path,
    ) -> Result<Arc<Source>, WireBackendError> {
        let root = root
            .canonicalize()
            .map_err(|_| unavailable("Git workspace root is unavailable"))?;
        let identity = directory_identity(&root)?;
        let key = Key(workspace.backend.clone(), root.clone(), identity);
        let mut sources = self.sources.lock_or_recover();
        sources.retain(|_, source| source.strong_count() != 0);
        if let Some(source) = sources.get(&key).and_then(Weak::upgrade) {
            return Ok(source);
        }
        if sources.len() >= MAX_SOURCES {
            return Err(WireBackendError::new(
                WireErrorCode::Backpressure,
                "Git observation limit reached",
            ));
        }
        let source = Arc::new(Source {
            workspace: workspace.clone(),
            root,
            identity,
            watch: Mutex::new(None),
            changed: watch::Sender::new(()),
        });
        sources.insert(key, Arc::downgrade(&source));
        Ok(source)
    }

    /// Drop cached presence for one root after a repository-creating mutation.
    /// Live subscribers keep their own replica until their next sample, so they
    /// are woken here instead of being served the stale absence value.
    pub(crate) fn invalidate(&self, root: &Path) {
        let Ok(root) = root.canonicalize() else {
            return;
        };
        let mut sources = self.sources.lock_or_recover();
        let mut dropped = Vec::new();
        sources.retain(|key, source| {
            if key.1 != root {
                return true;
            }
            if let Some(source) = source.upgrade() {
                dropped.push(source);
            }
            false
        });
        drop(sources);
        for source in dropped {
            source.invalidate_presence();
        }
    }
}

pub(crate) struct Source {
    // The controller scopes status by this canonical root. Its workspace key
    // never leaves the producer; each observer supplies its own wire identity.
    workspace: WorkspaceKey,
    root: PathBuf,
    identity: Identity,
    watch: Mutex<Option<Result<Active, WireBackendError>>>,
    changed: watch::Sender<()>,
}

struct Signals {
    dirty: AtomicBool,
    failed: AtomicBool,
}

/// One shared observation source: a bound repository, or a root that has none.
/// Absence is cached as a value so subscribers render guidance instead of
/// retrying a failure, and it still re-probes on native changes so an external
/// `git init` becomes visible without a new subscription.
enum Active {
    Repository(Box<Repository>),
    Absent(Box<Absent>),
}

struct Repository {
    _watcher: RecommendedWatcher,
    signals: Arc<Signals>,
    controller: GitController,
    latest: Option<Arc<GitOverview>>,
    next_refresh: Instant,
}

struct Absent {
    _watcher: RecommendedWatcher,
    signals: Arc<Signals>,
    latest: Arc<GitOverview>,
    next_probe: Instant,
}

impl Active {
    /// Absolute time the producer should sample again. A dirty signal is due
    /// now; otherwise an absent root re-probes on its own deadline.
    fn next_deadline(&self) -> Instant {
        match self {
            Self::Repository(state) => {
                if state.signals.dirty.load(Ordering::Acquire) {
                    Instant::now()
                } else {
                    state.next_refresh
                }
            }
            Self::Absent(state) => state.next_probe,
        }
    }
}

/// What a probe found, already shaped as the value subscribers receive.
enum Presence {
    Repository(Box<GitController>),
    Absent(Box<GitOverview>),
}

impl Source {
    pub(crate) fn changes(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }

    #[cfg(test)]
    fn sample(&self) -> Result<Option<Arc<GitOverview>>, WireBackendError> {
        self.sample_with_deadline().map(|(value, _)| value)
    }

    pub(crate) fn sample_with_deadline(
        &self,
    ) -> Result<(Option<Arc<GitOverview>>, Option<Instant>), WireBackendError> {
        // No I/O under the pool lock. A busy source has exactly one producer
        // doing work; the other subscribers just keep their current replica.
        let Ok(mut state) = self.watch.try_lock() else {
            return Ok((None, Some(Instant::now() + MIN_REFRESH_INTERVAL)));
        };
        if state.is_none() {
            *state = Some(self.start());
        }
        let mut retire = None;
        let result = {
            let source = state.as_mut().expect("started observation source");
            match source {
                Ok(active) => match self.refresh(active) {
                    Ok(value) => Ok((value, Some(active.next_deadline()))),
                    Err(error) => {
                        retire = Some(error.clone());
                        Err(error)
                    }
                },
                Err(error) => Err(error.clone()),
            }
        };
        if let Some(error) = retire {
            // Retire the failed source for every subscriber. Don't leave the
            // preceding overview live on the other side of a failed read.
            *state = Some(Err(error));
            self.changed.send_modify(|()| {});
        }
        result
    }

    fn refresh(&self, active: &mut Active) -> Result<Option<Arc<GitOverview>>, WireBackendError> {
        match active {
            Active::Repository(state) => self.refresh_repository(state),
            Active::Absent(state) => {
                let promoted = self.probe_absent(state)?;
                if let Some(repository) = promoted {
                    let value = repository.latest.clone();
                    *active = Active::Repository(Box::new(repository));
                    return Ok(value);
                }
                Ok(Some(state.latest.clone()))
            }
        }
    }

    fn refresh_repository(
        &self,
        state: &mut Repository,
    ) -> Result<Option<Arc<GitOverview>>, WireBackendError> {
        if state.signals.failed.load(Ordering::Acquire) {
            return Err(unavailable("Git native observation failed"));
        }
        if Instant::now() >= state.next_refresh && state.signals.dirty.swap(false, Ordering::AcqRel)
        {
            if directory_identity(&self.root)? != self.identity {
                return Err(unavailable("Git workspace root changed"));
            }
            let status = state
                .controller
                .status(&GitCancellation::default())
                .map_err(|error| WireBackendError::from(&error))?;
            if state.signals.failed.load(Ordering::Acquire) {
                return Err(unavailable("Git native observation failed"));
            }
            let next = GitOverview::Repository {
                repository: status.repository,
                status: status.value,
            };
            if state.latest.as_deref() != Some(&next) {
                state.latest = Some(Arc::new(next));
                self.changed.send_modify(|()| {});
            }
            state.next_refresh = Instant::now() + MIN_REFRESH_INTERVAL;
        }
        Ok(state.latest.clone())
    }

    /// Re-probe a root without a repository. Returns a repository watch when
    /// the root has meanwhile become one, so the caller can promote in place.
    fn probe_absent(&self, state: &mut Absent) -> Result<Option<Repository>, WireBackendError> {
        if state.signals.failed.load(Ordering::Acquire) {
            return Err(unavailable("Git native observation failed"));
        }
        // The watcher marks dirty on native writes and wakes the producer
        // directly; the deadline covers what the non-recursive watch cannot
        // see, such as a repository appearing through a parent path.
        let dirty = state.signals.dirty.swap(false, Ordering::AcqRel);
        if !dirty && Instant::now() < state.next_probe {
            return Ok(None);
        }
        if directory_identity(&self.root)? != self.identity {
            return Err(unavailable("Git workspace root changed"));
        }
        match self.presence()? {
            Presence::Repository(controller) => Ok(Some(self.watch_repository(*controller)?)),
            Presence::Absent(value) => {
                if Some(state.latest.as_ref()) != Some(value.as_ref()) {
                    state.latest = Arc::from(value);
                    self.changed.send_modify(|()| {});
                }
                state.next_probe = Instant::now() + ABSENT_RECHECK;
                Ok(None)
            }
        }
    }

    /// Repository presence without a controller lifetime: absence, an unusable
    /// repository and a missing tool are all successful answers.
    fn presence(&self) -> Result<Presence, WireBackendError> {
        let options = GitOptions {
            timeout: Duration::from_secs(4),
            ..GitOptions::default()
        };
        let cancel = GitCancellation::default();
        let probe = GitController::probe(&self.root, options.clone(), &cancel)
            .map_err(|error| WireBackendError::from(&error))?;
        match probe.state {
            Some(GitRepositoryState::Repository(_)) => {
                let controller =
                    GitController::open(self.workspace.clone(), &self.root, options, &cancel)
                        .map_err(|error| WireBackendError::from(&error))?;
                Ok(Presence::Repository(Box::new(controller)))
            }
            Some(GitRepositoryState::Absent { root }) => {
                Ok(Presence::Absent(Box::new(GitOverview::Absent { root })))
            }
            Some(GitRepositoryState::Unusable { root, reason }) => {
                Ok(Presence::Absent(Box::new(GitOverview::Unusable {
                    root,
                    reason,
                })))
            }
            None => Ok(Presence::Absent(Box::new(GitOverview::Unavailable {
                tool: probe.tool,
            }))),
        }
    }

    fn start(&self) -> Result<Active, WireBackendError> {
        if directory_identity(&self.root)? != self.identity {
            return Err(unavailable("Git workspace root changed"));
        }
        match self.presence()? {
            Presence::Repository(controller) => Ok(Active::Repository(Box::new(
                self.watch_repository(*controller)?,
            ))),
            Presence::Absent(latest) => Ok(Active::Absent(Box::new(self.watch_absent(*latest)?))),
        }
    }

    /// Make the next sample re-probe presence instead of replaying a cached
    /// absence. A source that cannot be locked is already producing a sample.
    fn invalidate_presence(&self) {
        if let Ok(mut state) = self.watch.try_lock()
            && let Some(Ok(Active::Absent(absent))) = state.as_mut()
        {
            absent.next_probe = Instant::now();
            absent.signals.dirty.store(true, Ordering::Release);
        }
        self.changed.send_modify(|()| {});
    }

    fn signals(&self) -> Arc<Signals> {
        Arc::new(Signals {
            dirty: AtomicBool::new(true),
            failed: AtomicBool::new(false),
        })
    }

    /// Watch the exact repository directories a status read can observe.
    fn watch_repository(&self, controller: GitController) -> Result<Repository, WireBackendError> {
        let repository = controller.repository().clone();
        let watched = [
            &repository.worktree_root,
            &repository.git_directory,
            &repository.common_directory,
        ];
        let identities = watched.map(|path| directory_identity(path));
        let signals = self.signals();
        let notify = signals.clone();
        let changed = self.changed.clone();
        let binding = repository.clone();
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| match event {
                Ok(event)
                    if !matches!(event.kind, EventKind::Access(_))
                        && (event.paths.is_empty()
                            || event.paths.iter().any(|path| relevant(&binding, path))) =>
                {
                    if !notify.dirty.swap(true, Ordering::AcqRel) {
                        changed.send_modify(|()| {});
                    }
                }
                Ok(_) => {}
                Err(_) => {
                    notify.failed.store(true, Ordering::Release);
                    changed.send_modify(|()| {});
                }
            })
            .map_err(|_| unavailable("Git native observation could not start"))?;
        for (index, path) in watched.iter().enumerate() {
            // Recursive parents already cover nested gitdirs. External gitdirs
            // and external common directories still get native registrations.
            if watched.iter().enumerate().any(|(other, parent)| {
                index != other && path.starts_with(parent) && (*path != *parent || other < index)
            }) {
                continue;
            }
            watcher
                .watch(path, RecursiveMode::Recursive)
                .map_err(|_| unavailable("Git native observation could not register the source"))?;
        }
        for (path, before) in watched.into_iter().zip(identities) {
            if directory_identity(path)? != before? {
                return Err(unavailable(
                    "Git repository changed while installing observation",
                ));
            }
        }
        Ok(Repository {
            _watcher: watcher,
            signals,
            controller,
            latest: None,
            next_refresh: Instant::now(),
        })
    }

    /// Watch only the root's own entries: creating `.git` is the event that
    /// matters, and a recursive watch of an unmanaged tree would be noise.
    fn watch_absent(&self, latest: GitOverview) -> Result<Absent, WireBackendError> {
        let signals = self.signals();
        let notify = signals.clone();
        let changed = self.changed.clone();
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| match event {
                Ok(event) if !matches!(event.kind, EventKind::Access(_)) => {
                    if !notify.dirty.swap(true, Ordering::AcqRel) {
                        changed.send_modify(|()| {});
                    }
                }
                Ok(_) => {}
                Err(_) => {
                    notify.failed.store(true, Ordering::Release);
                    changed.send_modify(|()| {});
                }
            })
            .map_err(|_| unavailable("Git native observation could not start"))?;
        watcher
            .watch(&self.root, RecursiveMode::NonRecursive)
            .map_err(|_| unavailable("Git native observation could not register the root"))?;
        Ok(Absent {
            _watcher: watcher,
            signals,
            latest: Arc::new(latest),
            next_probe: Instant::now() + MIN_REFRESH_INTERVAL,
        })
    }
}

fn relevant(repo: &GitRepository, path: &Path) -> bool {
    if let Ok(relative) = path.strip_prefix(&repo.git_directory) {
        // Locks and object writes don't commit a status change. The resulting
        // ref/index/worktree changes are delivered separately by the watcher.
        return !["objects", "logs", "worktrees"]
            .iter()
            .any(|dir| relative.starts_with(dir));
    }
    if let Ok(relative) = path.strip_prefix(&repo.common_directory) {
        return !["objects", "logs", "worktrees"]
            .iter()
            .any(|dir| relative.starts_with(dir));
    }
    // Status is filtered after Git computes it. Changes outside the workspace
    // can affect a cross-boundary rename or an ancestor ignore rule.
    path.starts_with(&repo.worktree_root) || repo.worktree_root.starts_with(path)
}

fn directory_identity(path: &Path) -> Result<Identity, WireBackendError> {
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|_| unavailable("Git observation directory is unavailable"))?;
    if !metadata.is_dir() {
        return Err(unavailable("Git observation path is not a directory"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok((metadata.dev(), metadata.ino()))
    }
    #[cfg(not(unix))]
    Err(unavailable(
        "Git observation lacks directory identity on this platform",
    ))
}

fn unavailable(detail: &str) -> WireBackendError {
    WireBackendError::new(WireErrorCode::Unsupported, detail)
}

#[cfg(all(test, unix))]
mod tests;
