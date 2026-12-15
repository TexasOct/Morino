//! Native structural invalidations. The worker owns all registration I/O;
//! consumers only drain a bounded, coalesced in-memory mailbox.
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, Weak},
    thread,
    time::{Duration, Instant},
};

use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher, event::ModifyKind};
use octarium_sync::PoisonExt;

use super::WorkspaceService;

const MAX_DIRS: usize = 256;
const DEBOUNCE: Duration = Duration::from_millis(80);
#[derive(Default)]
struct State {
    stopped: bool,
    exited: bool,
    pending: bool,
    all: bool,
    paths: BTreeSet<PathBuf>,
    metadata: BTreeSet<PathBuf>,
    metadata_all: bool,
    replaced: BTreeSet<PathBuf>,
    error: Option<String>,
    ready: Option<StructureChanges>,
    desired: BTreeSet<PathBuf>,
    scope_pending: bool,
    entry_metadata: bool,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
    subscribers: Vec<Weak<(Mutex<State>, Condvar)>>,
}
type Shared = Arc<(Mutex<State>, Condvar)>;
/// A coalesced invalidation. `is_full` requests reconciliation of cached branches;
/// otherwise only the listed directories are affected.
#[derive(Default)]
pub struct StructureChanges {
    directories: BTreeSet<PathBuf>,
    all: bool,
    failure: Option<String>,
}
impl StructureChanges {
    pub fn directories(&self) -> impl Iterator<Item = &Path> {
        self.directories.iter().map(PathBuf::as_path)
    }
    pub fn is_full(&self) -> bool {
        self.all
    }
    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }
}
/// Shares native registration for the same pinned absolute root. Only live
/// subscriptions own the root worker; the pool holds no workspace authority.
#[derive(Default)]
pub struct StructureWatchPool(Mutex<HashMap<PathBuf, Weak<RootWatch>>>);

impl StructureWatchPool {
    pub fn subscribe(
        &self,
        service: WorkspaceService,
        entry_metadata: bool,
    ) -> Result<StructureWatch, String> {
        let mut roots = self.0.lock_or_recover();
        roots.retain(|_, weak| weak.strong_count() != 0);
        let root = roots.get(service.root()).and_then(Weak::upgrade);
        let root = match root {
            Some(root)
                if !root.shared.0.lock_or_recover().exited
                    && root.service.same_watch_root(&service) =>
            {
                root
            }
            _ => {
                let path = service.root().to_path_buf();
                let root = RootWatch::start(service)?;
                roots.insert(path, Arc::downgrade(&root));
                root
            }
        };
        Ok(StructureWatch::subscribe(root, entry_metadata))
    }
}

struct RootWatch {
    service: WorkspaceService,
    shared: Shared,
}
impl RootWatch {
    fn start(service: WorkspaceService) -> Result<Arc<Self>, String> {
        let shared: Shared = Arc::default();
        let worker = shared.clone();
        let worker_service = service.clone();
        thread::Builder::new()
            .name("files-structure-watch".into())
            .spawn(move || run(worker_service, worker))
            .map_err(|error| error.to_string())?;
        Ok(Arc::new(Self { service, shared }))
    }
}
impl Drop for RootWatch {
    fn drop(&mut self) {
        stop(&self.shared);
    }
}

/// One subscription's interest, metadata policy and drainable mailbox.
pub struct StructureWatch {
    shared: Shared,
    root: Arc<RootWatch>,
}
impl StructureWatch {
    pub fn new(service: WorkspaceService) -> Result<Self, String> {
        Ok(Self::subscribe(RootWatch::start(service)?, false))
    }

    pub fn with_entry_metadata(service: WorkspaceService) -> Result<Self, String> {
        Ok(Self::subscribe(RootWatch::start(service)?, true))
    }

    fn subscribe(root: Arc<RootWatch>, entry_metadata: bool) -> Self {
        let shared: Shared = Arc::new((
            Mutex::new(State {
                desired: BTreeSet::from([PathBuf::new()]),
                entry_metadata,
                scope_pending: true,
                ..Default::default()
            }),
            Condvar::new(),
        ));
        {
            let mut state = root.shared.0.lock_or_recover();
            if state.exited {
                publish(
                    &shared,
                    BTreeSet::new(),
                    true,
                    Some("File monitoring stopped; switch workspace to retry".into()),
                );
            } else {
                state.subscribers.push(Arc::downgrade(&shared));
                state.scope_pending = true;
                root.shared.1.notify_one();
            }
        }
        Self { shared, root }
    }

    fn notify_scope(&self) {
        self.root.shared.0.lock_or_recover().scope_pending = true;
        self.root.shared.1.notify_one();
    }
    /// Memory-only scope replacement. Registration and its reconciliation barrier
    /// run on the worker; collapsed subtrees never need directory registrations.
    pub fn set_directories(&mut self, directories: Vec<PathBuf>) {
        let mut desired: BTreeSet<_> = directories.into_iter().collect();
        desired.insert(PathBuf::new());
        let mut state = self.shared.0.lock_or_recover();
        if !state.stopped && state.desired != desired {
            state.desired = desired;
            state.scope_pending = true;
            drop(state);
            self.notify_scope();
        }
    }
    /// Install a coalesced consumer wake. A result published before installation
    /// remains ready and wakes the new consumer without a polling timer.
    pub fn set_wake(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        let ready = {
            let mut state = self.shared.0.lock_or_recover();
            if state.stopped {
                return;
            }
            state.wake = Some(wake.clone());
            state.ready.is_some()
        };
        if ready {
            wake();
        }
    }
    /// Memory-only. No event list grows beyond MAX_DIRS, even for a stalled UI.
    pub fn take_changes(&mut self) -> Option<StructureChanges> {
        self.shared.0.lock_or_recover().ready.take()
    }
}
impl Drop for StructureWatch {
    fn drop(&mut self) {
        stop(&self.shared);
        self.notify_scope();
    }
}
fn stop(shared: &Shared) {
    let mut state = shared.0.lock_or_recover();
    state.stopped = true;
    state.wake = None;
    shared.1.notify_one();
}
fn signal(shared: &Shared, root: &Path, event: notify::Result<Event>) {
    let mut state = shared.0.lock_or_recover();
    if state.stopped {
        return;
    }
    match event {
        Err(error) => state.error = Some(error.to_string().chars().take(512).collect()),
        Ok(event) => {
            // Files replicas also expose size/mtime. Keep those invalidations
            // separate so a shared source does not wake structure-only callers.
            if !event.need_rescan()
                && matches!(
                    event.kind,
                    EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Metadata(_))
                )
            {
                for path in event.paths {
                    if let Ok(relative) = path.strip_prefix(root) {
                        state
                            .metadata
                            .insert(relative.parent().unwrap_or(Path::new("")).to_path_buf());
                    }
                }
                if state.metadata.len() > MAX_DIRS {
                    state.metadata_all = true;
                    state.metadata.clear();
                }
                state.pending = true;
                shared.1.notify_one();
                return;
            }
            if !event.need_rescan()
                && !matches!(
                    event.kind,
                    EventKind::Create(_)
                        | EventKind::Remove(_)
                        | EventKind::Modify(ModifyKind::Name(_) | ModifyKind::Any)
                        | EventKind::Any
                        | EventKind::Other
                )
            {
                return;
            }
            if event.need_rescan() || event.paths.is_empty() {
                state.all = true;
            }
            let replaced = matches!(
                event.kind,
                EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_))
            );
            for path in event.paths {
                if path == root {
                    state.all = true;
                }
                if let Ok(relative) = path.strip_prefix(root)
                    && !state.all
                {
                    state
                        .paths
                        .insert(relative.parent().unwrap_or(Path::new("")).to_path_buf());
                    if replaced {
                        state.replaced.insert(relative.to_path_buf());
                    }
                }
            }
            if state.paths.len() + state.replaced.len() > MAX_DIRS {
                state.all = true;
            }
        }
    }
    if state.all {
        state.paths.clear();
        state.replaced.clear();
    }
    state.pending = true;
    shared.1.notify_one();
}
fn stopped(shared: &Shared) -> bool {
    shared.0.lock_or_recover().stopped
}
fn native_recursive() -> bool {
    matches!(
        RecommendedWatcher::kind(),
        notify::WatcherKind::Fsevent | notify::WatcherKind::ReadDirectoryChangesWatcher
    )
}
// Native recursive backends need one root. Other platforms register only the
// requested expanded directories, never enumerate descendants. Contained aliases
// are registered by canonical target, with the listing policy retaining authority.
fn register_scope(
    service: &WorkspaceService,
    native: &mut RecommendedWatcher,
    watched: &mut BTreeSet<PathBuf>,
    desired: &BTreeSet<PathBuf>,
    shared: &Shared,
    recursive: bool,
) -> Result<BTreeSet<PathBuf>, String> {
    let mut targets = BTreeSet::new();
    let root_only = BTreeSet::from([PathBuf::new()]);
    for relative in if recursive { &root_only } else { desired } {
        if stopped(shared) {
            return Ok(BTreeSet::new());
        }
        if watched.contains(relative) {
            targets.insert(relative.clone());
            continue;
        }
        match service.list_dir(relative) {
            Ok(_) => {}
            Err(super::WorkspaceError::Missing | super::WorkspaceError::Denied)
                if !relative.as_os_str().is_empty() =>
            {
                continue;
            }
            Err(error) => return Err(format!("{error:?}")),
        }
        let target = match service.root().join(relative).canonicalize() {
            Ok(target) => target,
            Err(error)
                if !relative.as_os_str().is_empty()
                    && error.kind() == std::io::ErrorKind::NotFound =>
            {
                continue;
            }
            Err(error) => return Err(error.to_string()),
        };
        let target = target
            .strip_prefix(service.root())
            .map_err(|_| "watch target escaped project")?;
        targets.insert(target.to_path_buf());
    }
    let removed: Vec<_> = watched.difference(&targets).cloned().collect();
    for relative in removed {
        let _ = native.unwatch(&service.root().join(&relative));
        watched.remove(&relative);
    }
    let added: BTreeSet<_> = targets.difference(watched).cloned().collect();
    for relative in &added {
        if stopped(shared) {
            return Ok(BTreeSet::new());
        }
        if let Err(error) = native.watch(
            &service.root().join(relative),
            if recursive {
                RecursiveMode::Recursive
            } else {
                RecursiveMode::NonRecursive
            },
        ) {
            if !relative.as_os_str().is_empty() && registration_missing(&error) {
                continue;
            }
            return Err(error.to_string());
        }
        // A post-registration read plus a published invalidation closes the
        // listing/registration race, even if the UI's first read already ran.
        match service.list_dir(relative) {
            Ok(_) => {
                watched.insert(relative.clone());
            }
            Err(super::WorkspaceError::Missing | super::WorkspaceError::Denied)
                if !relative.as_os_str().is_empty() =>
            {
                let _ = native.unwatch(&service.root().join(relative));
            }
            Err(error) => return Err(format!("{error:?}")),
        }
    }
    Ok(added)
}
fn registration_missing(error: &notify::Error) -> bool {
    matches!(error.kind, notify::ErrorKind::PathNotFound)
        || matches!(&error.kind, notify::ErrorKind::Io(error) if error.kind() == std::io::ErrorKind::NotFound)
}
fn publish(shared: &Shared, dirs: BTreeSet<PathBuf>, all: bool, failure: Option<String>) {
    let mut state = shared.0.lock_or_recover();
    if state.stopped {
        return;
    }
    let was_ready = state.ready.is_some();
    let ready = state.ready.get_or_insert_with(StructureChanges::default);
    ready.directories.extend(dirs);
    ready.all |= all || ready.directories.len() > MAX_DIRS;
    if ready.all {
        ready.directories.clear();
    }
    ready.failure = failure;
    let wake = (!was_ready).then(|| state.wake.clone()).flatten();
    drop(state);
    if let Some(wake) = wake {
        wake();
    }
}
struct WorkerExit(Shared);
impl Drop for WorkerExit {
    fn drop(&mut self) {
        self.0.0.lock_or_recover().exited = true;
    }
}
fn subscribers(state: &mut State) -> Vec<Shared> {
    let mut live = Vec::new();
    state.subscribers.retain(|slot| {
        if let Some(slot) = slot.upgrade() {
            live.push(slot);
            true
        } else {
            false
        }
    });
    live
}

fn run(service: WorkspaceService, shared: Shared) {
    let _exit = WorkerExit(shared.clone());
    // At most three recovery registrations; never fall back to periodic tree scans.
    for attempt in 0..=3 {
        if stopped(&shared) {
            return;
        }
        let callback = shared.clone();
        let root = service.root().to_path_buf();
        let mut watched = BTreeSet::<PathBuf>::new();
        let result = (|| {
            if matches!(
                RecommendedWatcher::kind(),
                notify::WatcherKind::PollWatcher | notify::WatcherKind::NullWatcher
            ) {
                return Err("native file monitoring unsupported".into());
            }
            let mut native =
                notify::recommended_watcher(move |event| signal(&callback, &root, event))
                    .map_err(|error| error.to_string())?;
            // Register the union before issuing each subscriber's reconciliation.
            let mut initial = true;
            loop {
                let mut state = shared.0.lock_or_recover();
                while !initial && !state.pending && !state.scope_pending && !state.stopped {
                    state = shared.1.wait(state).unwrap();
                }
                if state.stopped {
                    return Ok(());
                }
                // Scope changes are admission work, not event bursts. Register
                // promptly so the next listing has a reconciliation barrier.
                let deadline = Instant::now()
                    + if initial || state.scope_pending {
                        Duration::ZERO
                    } else {
                        DEBOUNCE
                    };
                while !state.stopped && Instant::now() < deadline {
                    state = shared
                        .1
                        .wait_timeout(state, deadline.saturating_duration_since(Instant::now()))
                        .unwrap()
                        .0;
                }
                if state.stopped {
                    return Ok(());
                }
                let mut dirs = std::mem::take(&mut state.paths);
                let metadata = std::mem::take(&mut state.metadata);
                let metadata_all = std::mem::take(&mut state.metadata_all);
                let replaced = std::mem::take(&mut state.replaced);
                let all = std::mem::take(&mut state.all);
                state.pending = false;
                let error = state.error.take();
                let scope_changed = std::mem::take(&mut state.scope_pending);
                let subscribers = subscribers(&mut state);
                drop(state);
                let subscriptions: Vec<_> = subscribers
                    .iter()
                    .filter_map(|subscriber| {
                        let mut state = subscriber.0.lock_or_recover();
                        (!state.stopped).then(|| {
                            (
                                subscriber,
                                state.desired.clone(),
                                std::mem::take(&mut state.scope_pending),
                            )
                        })
                    })
                    .collect();
                if let Some(error) = error {
                    return Err(error);
                }
                if all {
                    // Overflow/rescan is a recovery barrier, not a permanent
                    // watcher failure and must not spend the error retry budget.
                    for path in std::mem::take(&mut watched) {
                        let _ = native.unwatch(&service.root().join(path));
                    }
                } else if !native_recursive() {
                    // A same-name directory may now be a different inode. Revoke
                    // old registrations and invalidate every previously cached descendant.
                    let retired: Vec<_> = watched
                        .iter()
                        .filter(|path| replaced.iter().any(|old| path.starts_with(old)))
                        .cloned()
                        .collect();
                    for path in retired {
                        let _ = native.unwatch(&service.root().join(&path));
                        watched.remove(&path);
                        dirs.insert(path);
                    }
                }
                if initial || all || scope_changed || (!native_recursive() && !dirs.is_empty()) {
                    let desired = subscriptions
                        .iter()
                        .flat_map(|(_, desired, _)| desired.iter().cloned())
                        .collect();
                    let added = register_scope(
                        &service,
                        &mut native,
                        &mut watched,
                        &desired,
                        &shared,
                        native_recursive(),
                    )?;
                    dirs.extend(added);
                }
                for (subscriber, desired, changed) in subscriptions {
                    let metadata_enabled = subscriber.0.lock_or_recover().entry_metadata;
                    let full = initial || all || changed || (metadata_enabled && metadata_all);
                    let mut invalidated = dirs.clone();
                    if metadata_enabled {
                        invalidated.extend(metadata.iter().cloned());
                    }
                    // Only replaced subtrees need descendant refreshes. Keep
                    // canonical paths for subscribers with lexical aliases.
                    invalidated.extend(
                        desired
                            .into_iter()
                            .filter(|path| replaced.iter().any(|old| path.starts_with(old))),
                    );
                    if full || !invalidated.is_empty() {
                        publish(subscriber, invalidated, full, None);
                    }
                }
                initial = false;
            }
        })();
        match result {
            Ok(()) => return,
            Err(error) => {
                let failure = format!(
                    "File monitoring unavailable: {}{}",
                    error.chars().take(512).collect::<String>(),
                    if attempt < 3 {
                        "; retrying"
                    } else {
                        "; switch workspace to retry"
                    }
                );
                let live = {
                    let mut state = shared.0.lock_or_recover();
                    state.exited = attempt == 3;
                    subscribers(&mut state)
                };
                for subscriber in live {
                    publish(&subscriber, BTreeSet::new(), true, Some(failure.clone()));
                }
                if attempt < 3 {
                    let state = shared.0.lock_or_recover();
                    if state.stopped {
                        return;
                    }
                    let _ = shared
                        .1
                        .wait_timeout(state, Duration::from_millis(250 * (1 << attempt)))
                        .unwrap();
                }
            }
        }
    }
}
#[cfg(test)]
mod tests {
    mod scoped {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use super::*;

        #[test]
        fn nonrecursive_scope_never_enumerates_or_registers_collapsed_descendants() {
            let dir = tempfile::tempdir().unwrap();
            for ix in 0..100 {
                std::fs::create_dir_all(dir.path().join(format!("dependencies/{ix}/deep")))
                    .unwrap();
            }
            std::fs::create_dir_all(dir.path().join("src/nested")).unwrap();
            let service = WorkspaceService::new(dir.path()).unwrap();
            let shared: Shared = Arc::new((Mutex::new(State::default()), Condvar::new()));
            let mut native = notify::recommended_watcher(|_| {}).unwrap();
            let mut watched = BTreeSet::new();
            let desired = BTreeSet::from([PathBuf::new(), "src".into()]);
            let added = register_scope(
                &service,
                &mut native,
                &mut watched,
                &desired,
                &shared,
                false,
            )
            .unwrap();
            assert_eq!(
                watched, desired,
                "not the hundreds of collapsed dependency directories"
            );
            assert_eq!(added, desired);
            let added = register_scope(
                &service,
                &mut native,
                &mut watched,
                &BTreeSet::from([PathBuf::new()]),
                &shared,
                false,
            )
            .unwrap();
            assert!(added.is_empty());
            assert_eq!(watched, BTreeSet::from([PathBuf::new()]));
        }

        #[cfg(unix)]
        #[test]
        fn contained_alias_interest_registers_its_real_target_once() {
            let dir = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(dir.path().join("real/nested")).unwrap();
            std::os::unix::fs::symlink("real", dir.path().join("alias")).unwrap();
            let service = WorkspaceService::new(dir.path()).unwrap();
            let shared: Shared = Arc::new((Mutex::new(State::default()), Condvar::new()));
            let mut native = notify::recommended_watcher(|_| {}).unwrap();
            let mut watched = BTreeSet::new();
            register_scope(
                &service,
                &mut native,
                &mut watched,
                &BTreeSet::from([PathBuf::new(), "alias".into(), "real".into()]),
                &shared,
                false,
            )
            .unwrap();
            assert_eq!(watched, BTreeSet::from([PathBuf::new(), "real".into()]));
        }

        #[test]
        fn ordinary_file_replacement_does_not_invalidate_unrelated_expanded_branches() {
            let dir = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(dir.path().join("src/deep")).unwrap();
            std::fs::create_dir_all(dir.path().join("unrelated")).unwrap();
            let file = dir.path().join("src/deep/old.txt");
            std::fs::write(&file, "old").unwrap();
            let mut watch =
                StructureWatch::new(WorkspaceService::new(dir.path()).unwrap()).unwrap();
            watch.set_directories(vec!["src".into(), "src/deep".into(), "unrelated".into()]);
            wait(&mut watch, |changes| changes.is_full());
            // Drain the optional scope-registration barrier before the operation.
            let until = Instant::now() + Duration::from_millis(150);
            while Instant::now() < until {
                watch.take_changes();
                thread::yield_now();
            }
            std::fs::rename(file, dir.path().join("src/deep/renamed.txt")).unwrap();
            let changes = wait(&mut watch, |changes| {
                changes
                    .directories()
                    .any(|path| path == Path::new("src/deep"))
            });
            assert!(
                !changes.is_full(),
                "a file rename must not refresh the entire cached tree"
            );
            assert!(
                !changes
                    .directories()
                    .any(|path| path == Path::new("unrelated"))
            );
        }

        #[test]
        fn publication_wake_is_coalesced_and_registration_cannot_lose_ready_mail() {
            let shared: Shared = Arc::new((Mutex::new(State::default()), Condvar::new()));
            let dir = tempfile::tempdir().unwrap();
            let mut watch = StructureWatch {
                shared: shared.clone(),
                root: Arc::new(RootWatch {
                    service: WorkspaceService::new(dir.path()).unwrap(),
                    shared: Arc::default(),
                }),
            };
            let calls = Arc::new(AtomicUsize::new(0));
            publish(&shared, BTreeSet::new(), true, None);
            let count = calls.clone();
            watch.set_wake(Arc::new(move || {
                count.fetch_add(1, Ordering::SeqCst);
            }));
            assert_eq!(
                calls.load(Ordering::SeqCst),
                1,
                "publish before registration is not lost"
            );
            for _ in 0..100 {
                publish(&shared, BTreeSet::from(["src".into()]), false, None);
            }
            assert_eq!(
                calls.load(Ordering::SeqCst),
                1,
                "one wake for one pending mailbox"
            );
            assert!(watch.take_changes().unwrap().is_full());
            publish(&shared, BTreeSet::from(["src".into()]), false, None);
            assert_eq!(calls.load(Ordering::SeqCst), 2);
            drop(watch);
            publish(&shared, BTreeSet::new(), true, None);
            assert_eq!(
                calls.load(Ordering::SeqCst),
                2,
                "Drop revokes later publication"
            );
        }
    }

    use std::time::Instant;

    use super::*;
    fn wait(
        watch: &mut StructureWatch,
        predicate: impl Fn(&StructureChanges) -> bool,
    ) -> StructureChanges {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(changes) = watch.take_changes()
                && predicate(&changes)
            {
                return changes;
            }
            assert!(
                Instant::now() < deadline,
                "native structure event not delivered"
            );
            thread::yield_now();
        }
    }
    #[test]
    fn actual_create_delete_rename_and_deep_directory_events() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src/deep")).unwrap();
        let service = WorkspaceService::new(dir.path()).unwrap();
        let mut watch = StructureWatch::new(service).unwrap();
        watch.set_directories(vec!["src".into(), "src/deep".into()]);
        let initial = wait(&mut watch, |changes| changes.is_full());
        assert_eq!(initial.failure(), None);
        for action in 0..3 {
            let a = dir.path().join("src/deep/a.txt");
            let b = dir.path().join("src/deep/b.txt");
            match action {
                0 => std::fs::write(&a, "new").unwrap(),
                1 => std::fs::rename(a, &b).unwrap(),
                _ => std::fs::remove_file(b).unwrap(),
            }
            wait(&mut watch, |changes| {
                changes.is_full()
                    || changes
                        .directories()
                        .any(|path| path == Path::new("src/deep"))
            });
        }
        std::fs::create_dir_all(dir.path().join("new/very/deep")).unwrap();
        wait(&mut watch, |changes| {
            changes.is_full() || changes.directories().any(|path| path == Path::new(""))
        });
        watch.set_directories(vec![
            "new".into(),
            "new/very".into(),
            "new/very/deep".into(),
        ]);
        wait(&mut watch, |_| true);
        std::fs::write(dir.path().join("new/very/deep/child"), "new").unwrap();
        wait(&mut watch, |changes| {
            changes.is_full()
                || changes
                    .directories()
                    .any(|path| path == Path::new("new/very/deep"))
        });
        std::fs::rename(dir.path().join("new"), dir.path().join("renamed")).unwrap();
        wait(&mut watch, |changes| {
            changes.is_full() || changes.directories().any(|path| path == Path::new(""))
        });
        watch.set_directories(vec![
            "renamed".into(),
            "renamed/very".into(),
            "renamed/very/deep".into(),
        ]);
        wait(&mut watch, |_| true);
        std::fs::write(dir.path().join("renamed/very/deep/next"), "new").unwrap();
        wait(&mut watch, |changes| {
            changes.is_full()
                || changes
                    .directories()
                    .any(|path| path == Path::new("renamed/very/deep"))
        });
        std::fs::remove_dir_all(dir.path().join("renamed")).unwrap();
        wait(&mut watch, |changes| {
            changes.is_full() || changes.directories().any(|path| path == Path::new(""))
        });
        let shared = watch.shared.clone();
        drop(watch);
        assert!(stopped(&shared));
    }
    #[test]
    fn bursts_are_bounded_access_is_ignored_and_drop_revokes_callbacks() {
        let shared: Shared = Arc::new((Mutex::new(State::default()), Condvar::new()));
        signal(
            &shared,
            Path::new("/root"),
            Ok(Event::new(EventKind::Access(
                notify::event::AccessKind::Any,
            ))),
        );
        assert!(!shared.0.lock().unwrap().pending);
        for ix in 0..10_000 {
            signal(
                &shared,
                Path::new("/root"),
                Ok(
                    Event::new(EventKind::Create(notify::event::CreateKind::File))
                        .add_path(format!("/root/{ix}/child").into()),
                ),
            );
        }
        let state = shared.0.lock().unwrap();
        assert!(state.all);
        assert!(state.paths.is_empty());
        drop(state);
        stop(&shared);
        signal(
            &shared,
            Path::new("/root"),
            Err(notify::Error::generic("late")),
        );
        assert!(shared.0.lock().unwrap().error.is_none());
    }
    #[test]
    fn missing_root_has_bounded_recovery_and_visible_diagnosis() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let service = WorkspaceService::new(&root).unwrap();
        std::fs::remove_dir(&root).unwrap();
        let mut watch = StructureWatch::new(service).unwrap();
        let changes = wait(&mut watch, |changes| {
            changes
                .failure()
                .is_some_and(|error| error.contains("switch workspace"))
        });
        assert!(changes.failure().unwrap().len() < 700);
    }
    #[cfg(unix)]
    #[test]
    fn recursive_registration_does_not_follow_symlinks_outside_the_root() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("escape")).unwrap();
        let service = WorkspaceService::new(dir.path()).unwrap();
        let shared: Shared = Arc::new((Mutex::new(State::default()), Condvar::new()));
        let mut native = notify::recommended_watcher(|_| {}).unwrap();
        let mut watched = BTreeSet::new();
        register_scope(
            &service,
            &mut native,
            &mut watched,
            &BTreeSet::from([PathBuf::new(), PathBuf::from("escape")]),
            &shared,
            false,
        )
        .unwrap();
        assert_eq!(watched, BTreeSet::from([PathBuf::new()]));
    }

    #[test]
    fn drop_eventually_stops_native_worker_without_a_ui_join() {
        let dir = tempfile::tempdir().unwrap();
        let service = WorkspaceService::new(dir.path()).unwrap();
        let mut watch = StructureWatch::new(service).unwrap();
        wait(&mut watch, |changes| changes.is_full());
        let shared = watch.root.shared.clone();
        drop(watch);
        let deadline = Instant::now() + Duration::from_secs(3);
        while !shared.0.lock().unwrap().exited {
            assert!(Instant::now() < deadline, "native watcher worker leaked");
            thread::yield_now();
        }
    }

    #[test]
    fn same_root_subscribers_receive_independent_mail_and_release_the_last_watch() {
        let dir = tempfile::tempdir().unwrap();
        let another = tempfile::tempdir().unwrap();
        let pool = StructureWatchPool::default();
        let mut first = pool
            .subscribe(WorkspaceService::new(dir.path()).unwrap(), false)
            .unwrap();
        let mut second = pool
            .subscribe(WorkspaceService::new(dir.path()).unwrap(), true)
            .unwrap();
        let unrelated = pool
            .subscribe(WorkspaceService::new(another.path()).unwrap(), false)
            .unwrap();
        assert!(Arc::ptr_eq(&first.root, &second.root));
        assert!(!Arc::ptr_eq(&first.root, &unrelated.root));
        wait(&mut first, |changes| changes.is_full());
        wait(&mut second, |changes| changes.is_full());

        let sees_root = |changes: &StructureChanges| {
            changes.is_full() || changes.directories().any(|path| path == Path::new(""))
        };
        std::fs::write(dir.path().join("shared.txt"), "new").unwrap();
        wait(&mut first, sees_root);
        wait(&mut second, sees_root);

        let root = Arc::downgrade(&first.root);
        drop(first);
        assert!(root.upgrade().is_some());
        std::fs::write(dir.path().join("remaining.txt"), "new").unwrap();
        wait(&mut second, sees_root);
        drop(second);
        assert!(root.upgrade().is_none());
    }

    #[test]
    fn root_replacement_is_diagnosed_instead_of_reading_the_new_inode() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let service = WorkspaceService::new(&root).unwrap();
        let mut watch = StructureWatch::new(service.clone()).unwrap();
        wait(&mut watch, |changes| changes.is_full());
        std::fs::rename(&root, dir.path().join("old-root")).unwrap();
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("replacement"), "denied").unwrap();
        assert!(service.list_dir("").is_err());
        wait(&mut watch, |changes| changes.failure().is_some());
    }
}
