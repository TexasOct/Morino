//! Read-only directory actor. The connection worker never waits for file IO.
//!
//! The actor projects an acquired directory replica. Its interest and tree disclosure
//! are distinct from an editor content subscription.

use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::SyncSender,
    },
    thread,
};

mod directory_stream;
mod replica;
pub mod workspace;
pub use directory_stream::DirectoryUpdate;
pub use directory_stream::{DirectoryEntry as WorkspaceNode, DirectoryFailure as WorkspaceError};
pub use directory_stream::{
    DirectoryLane, open as open_directory_stream, supports_directory_patches,
};
use octarium_api::WorkspaceKey;
use octarium_domain::settings::file_tree::{FileTreePreferenceChange, FileTreePreferences};
use octarium_sync::PoisonExt;
pub use replica::Disclosure;

#[cfg(test)]
use crate::DirectoryWatch;
use crate::{
    FilesTreeModel, FilesTreePath, TreeLoadRequest, TreeProjectionItem, TreeProjectionKey,
};

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize)]
pub struct FilesScope {
    pub workspace: WorkspaceKey,
    pub request: u64,
    pub incarnation: u64,
}
#[derive(Clone, Default, PartialEq, Eq)]
pub struct FilesView {
    pub scope: Option<FilesScope>,
    pub tree: Option<TreeProjectionItem>,
    /// Display-only copy while waiting for the authoritative root.
    pub cached_tree: Option<Arc<TreeProjectionItem>>,
    /// Exact host observation, never reconstructed from a display label.
    pub workspace_root: Option<std::path::PathBuf>,
    pub error: Option<String>,
    /// Independent client preference hydration/save diagnostic. Tree progress
    /// cannot acknowledge it, and it never replaces an actor/admission error.
    pub preferences_error: Option<String>,
    pub loading: Option<FilesTreePath>,
    pub can_create_directory: bool,
    pub preferences: FileTreePreferences,
}
#[derive(Clone, serde::Serialize)]
pub enum FilesAction {
    Expand,
    Collapse,
    Refresh,
    SetPreferences(FileTreePreferenceChange),
}
#[derive(Clone, serde::Serialize)]
pub struct FilesIntent {
    pub scope: FilesScope,
    pub key: TreeProjectionKey,
    pub action: FilesAction,
}

pub(crate) enum WakeTarget {
    Async(Arc<tokio::sync::Notify>),
    Thread(thread::Thread),
}

impl WakeTarget {
    pub(crate) fn wake(&self) {
        match self {
            Self::Async(notify) => notify.notify_one(),
            Self::Thread(thread) => thread.unpark(),
        }
    }
}

pub struct FileBrowser {
    scope: FilesScope,
    commands: SyncSender<FilesIntent>,
    latest: Arc<Mutex<Option<FilesView>>>,
    stop: Arc<AtomicBool>,
    request: Arc<AtomicU64>,
    preferences: Arc<Mutex<FileTreePreferences>>,
    worker: WakeTarget,
}
impl FileBrowser {
    #[cfg(test)]
    pub(crate) fn spawn(
        scope: FilesScope,
        root: String,
        request: Arc<AtomicU64>,
        list: impl Fn(&FilesTreePath) -> Result<Vec<WorkspaceNode>, WorkspaceError> + Send + 'static,
    ) -> Result<Self, String> {
        Self::spawn_with_watch(
            scope,
            root,
            request,
            list,
            Ok(None),
            FileTreePreferences::default(),
        )
    }
    #[cfg(test)]
    fn spawn_with_watch(
        scope: FilesScope,
        root: String,
        request: Arc<AtomicU64>,
        list: impl Fn(&FilesTreePath) -> Result<Vec<WorkspaceNode>, WorkspaceError> + Send + 'static,
        watch: Result<Option<Box<dyn DirectoryWatch>>, String>,
        preferences: FileTreePreferences,
    ) -> Result<Self, String> {
        use std::sync::mpsc;
        let (commands, receiver) = mpsc::sync_channel(16);
        let latest = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let actor_scope = scope.clone();
        let actor_latest = latest.clone();
        let actor_stop = stop.clone();
        let actor_request = request.clone();
        let preferences = Arc::new(Mutex::new(preferences));
        let actor_preferences = preferences.clone();
        let worker = thread::Builder::new()
            .name("octarium-nsh-files".into())
            .spawn(move || {
                let (mut watch, mut watch_error) = match watch {
                    Ok(watch) => (watch, None),
                    Err(error) => (None, Some(error)),
                };
                if let Some(watch) = watch.as_mut() {
                    let worker = thread::current();
                    // One unpark token coalesces wakes, including already-ready
                    // mail. No UI polling or unbounded watch-event queue.
                    watch.set_wake(Arc::new(move || worker.unpark()));
                }
                let mut model =
                    FilesTreeModel::new(actor_scope.workspace.workspace.clone(), root, []);
                model.set_preferences(*actor_preferences.lock_or_recover());
                let mut pending =
                    VecDeque::from([model.begin_root_load().expect("new active tree")]);
                let current = || {
                    !actor_stop.load(Ordering::Acquire)
                        && actor_request.load(Ordering::Acquire) == actor_scope.request
                };
                let publish_state =
                    |model: &FilesTreeModel, error, loading, watch_error: &Option<String>| {
                        if current() {
                            *actor_latest.lock_or_recover() = Some(FilesView {
                                scope: Some(actor_scope.clone()),
                                tree: model.projection(),
                                cached_tree: None,
                                workspace_root: None,
                                error: combine_errors(error, watch_error),
                                preferences_error: None,
                                can_create_directory: false,
                                loading,
                                preferences: model.preferences(),
                            });
                        }
                    };
                // A separate list lane keeps disclosure and watch processing live
                // during filesystem I/O. Only one request is dispatched at a time.
                let (reads, jobs) = mpsc::channel::<TreeLoadRequest>();
                let (results, completed) = mpsc::channel();
                let actor = thread::current();
                if let Err(error) = thread::Builder::new()
                    .name("octarium-files-list".into())
                    .spawn(move || {
                        while let Ok(load) = jobs.recv() {
                            let result = list(&load.path);
                            if results.send((load, result)).is_err() {
                                break;
                            }
                            actor.unpark();
                        }
                    })
                {
                    publish_state(&model, Some(error.to_string()), None, &watch_error);
                    return;
                }
                let mut in_flight: Option<TreeLoadRequest> = None;
                let mut intent_error = None;
                while current() {
                    model.set_preferences(*actor_preferences.lock_or_recover());
                    // Apply queued disclosure and original watch invalidations
                    // before starting a read and again before adopting it.
                    while let Ok(intent) = receiver.try_recv() {
                        intent_error = apply_intent(&mut model, &actor_scope, intent, &mut pending);
                    }
                    invalidate_watch(&mut model, &mut watch, &mut pending, &mut watch_error);
                    if let Ok((load, result)) = completed.try_recv() {
                        in_flight = None;
                        match result {
                            Ok(nodes) => match model.apply_loaded(&load, nodes) {
                                Ok(followups) => enqueue(&mut pending, followups),
                                Err(error) => {
                                    model.apply_error(
                                        &load,
                                        WorkspaceError::Unreadable(error.to_string()),
                                    );
                                }
                            },
                            Err(error) => {
                                model.apply_error(&load, error);
                            }
                        }
                        if let Some(watch) = watch.as_mut() {
                            watch.set_directories(model.watch_directories());
                        }
                    }
                    pending.retain(|load| model.request_is_current(load));
                    let loading = in_flight
                        .iter()
                        .chain(pending.iter())
                        .find(|load| model.request_is_current(load))
                        .map(|load| load.path.clone());
                    if let Some(load) = pending.pop_front_if(|_| in_flight.is_none()) {
                        // Publish loading before the I/O worker can begin.
                        publish_state(&model, intent_error.clone(), loading, &watch_error);
                        if reads.send(load.clone()).is_err() {
                            publish_state(
                                &model,
                                Some("Files listing worker stopped".into()),
                                None,
                                &watch_error,
                            );
                            break;
                        }
                        in_flight = Some(load);
                    } else {
                        publish_state(&model, intent_error.clone(), loading, &watch_error);
                    }
                    // Commands, reads, watch publication and Drop wake this actor.
                    thread::park();
                }
                model.teardown();
            })
            .map_err(|e| e.to_string())?;
        let worker = worker.thread().clone();
        Ok(Self {
            scope,
            commands,
            latest,
            stop,
            request,
            preferences,
            worker: WakeTarget::Thread(worker),
        })
    }
    /// The exact workspace observation this browser serves.
    pub fn scope(&self) -> FilesScope {
        self.scope.clone()
    }

    pub fn submit(&self, intent: FilesIntent) -> Result<(), String> {
        if self.stop.load(Ordering::Acquire)
            || self.request.load(Ordering::Acquire) != self.scope.request
            || intent.scope != self.scope
        {
            return Err("Files observation changed; use the current browser".into());
        }
        if let FilesAction::SetPreferences(change) = intent.action {
            if intent.key != TreeProjectionKey::Node(FilesTreePath::Root) {
                return Err("File-tree preferences require the captured root".into());
            }
            change.apply(&mut self.preferences.lock_or_recover());
            self.worker.wake();
            return Ok(());
        }
        self.commands
            .try_send(intent)
            .map_err(|e| format!("Files command not admitted; try again: {e}"))?;
        self.worker.wake();
        Ok(())
    }
    /// Coalesced presentation state, separate from the bounded disclosure queue.
    /// The client passes the latest choice admitted by its sole preference owner.
    /// No filesystem effect or durability acknowledgment is implied.
    pub fn set_preferences(
        &self,
        scope: &FilesScope,
        preferences: FileTreePreferences,
    ) -> Result<(), String> {
        if self.stop.load(Ordering::Acquire)
            || self.request.load(Ordering::Acquire) != self.scope.request
            || scope != &self.scope
        {
            return Err("Files observation changed; use the current browser".into());
        }
        *self.preferences.lock_or_recover() = preferences;
        self.worker.wake();
        Ok(())
    }

    pub fn revalidate(&self) {
        let _ = self.submit(FilesIntent {
            scope: self.scope.clone(),
            key: TreeProjectionKey::Node(FilesTreePath::Root),
            action: FilesAction::Refresh,
        });
    }

    /// A non-consuming snapshot for the UI publisher: the browser keeps its own
    /// `take` semantics (a projection survives until someone consumes it).
    pub fn latest(&self) -> Option<FilesView> {
        if self.request.load(Ordering::Acquire) != self.scope.request {
            return None;
        }
        self.latest.lock().ok()?.clone()
    }

    pub fn take(&self) -> Option<FilesView> {
        if self.request.load(Ordering::Acquire) != self.scope.request {
            return None;
        }
        self.latest.try_lock().ok()?.take()
    }
}
impl Drop for FileBrowser {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.worker.wake();
    }
}
fn combine_errors(error: Option<String>, watch_error: &Option<String>) -> Option<String> {
    match (error, watch_error) {
        (Some(error), Some(watch_error)) => Some(format!("{watch_error}\n{error}")),
        (Some(error), None) => Some(error),
        (None, watch_error) => watch_error.clone(),
    }
}
#[cfg(test)]
fn invalidate_watch(
    model: &mut FilesTreeModel,
    watch: &mut Option<Box<dyn DirectoryWatch>>,
    pending: &mut VecDeque<TreeLoadRequest>,
    error: &mut Option<String>,
) {
    let Some(watch) = watch.as_mut() else {
        return;
    };
    if let Some(changes) = watch.poll() {
        if let Some(failure) = changes.failure {
            // Keep the original failure across reads/manual refresh. An
            // unchanged directory result is not proof that watching recovered.
            *error = Some(failure);
        }
        enqueue(pending, model.invalidate(&changes.directories, changes.all));
    }
    watch.set_directories(model.watch_directories());
}
fn enqueue(pending: &mut VecDeque<TreeLoadRequest>, loads: Vec<TreeLoadRequest>) {
    for load in loads {
        pending.retain(|previous| previous.path != load.path);
        pending.push_back(load);
    }
}
fn apply_intent(
    model: &mut FilesTreeModel,
    scope: &FilesScope,
    intent: FilesIntent,
    pending: &mut VecDeque<TreeLoadRequest>,
) -> Option<String> {
    if &intent.scope != scope {
        return None;
    }
    let TreeProjectionKey::Node(path) = intent.key else {
        return Some("Not a directory control".into());
    };
    let result = match intent.action {
        FilesAction::SetPreferences(change) => {
            if path != FilesTreePath::Root {
                return Some("File-tree preferences require the captured root".into());
            }
            let mut preferences = model.preferences();
            change.apply(&mut preferences);
            model.set_preferences(preferences);
            Ok(Vec::new())
        }
        FilesAction::Expand => model.expand(&path),
        FilesAction::Collapse => model.collapse(&path).map(|()| Vec::new()),
        FilesAction::Refresh => {
            if path == FilesTreePath::Root {
                model.refresh_root()
            } else {
                model.refresh(&path).map(|load| vec![load])
            }
        }
    };
    match result {
        Ok(loads) => {
            enqueue(pending, loads);
            None
        }
        Err(error) => Some(error.to_string()),
    }
}

#[cfg(test)]
mod tests;
