//! Projection owner for the push-only directory source. No filesystem IO here.
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use octarium_domain::{settings::file_tree::FileTreePreferences, workspace::WorkspaceFileId};
use octarium_sync::PoisonExt;
use octarium_ui_core::store::{ClientStore, Patch, Selector};
use tokio::{runtime::Handle, sync::Notify};

use super::{
    FileBrowser, FilesAction, FilesIntent, FilesScope, FilesTreeModel, FilesTreePath, FilesView,
    TreeProjectionKey, WakeTarget, apply_intent, combine_errors,
};
use crate::DirectoryReplica;

type SaveDisclosure =
    Box<dyn Fn(&[WorkspaceFileId], &[WorkspaceFileId]) -> Result<(), String> + Send>;

/// Initial disclosure is presentation state, not directory contents or authority.
pub struct Disclosure {
    pub expanded: Vec<WorkspaceFileId>,
    pub save: SaveDisclosure,
}

impl Disclosure {
    pub fn stored(scope: &FilesScope, store: Option<ClientStore>, request: Arc<AtomicU64>) -> Self {
        let workspace = scope.workspace.clone();
        let record = store
            .as_ref()
            .map(|store| store.read(&Selector::layout(workspace.clone())).value)
            .unwrap_or_default();
        let captured_request = scope.request;
        Self {
            expanded: record.layout.expanded_directories,
            save: Box::new(move |before, after| {
                if request.load(Ordering::Acquire) != captured_request {
                    return Err("File observation changed".into());
                }
                let store = store
                    .as_ref()
                    .ok_or("Workspace presentation store unavailable")?;
                let opened = after
                    .iter()
                    .filter(|path| before.binary_search(path).is_err())
                    .cloned()
                    .collect();
                let closed = before
                    .iter()
                    .filter(|path| after.binary_search(path).is_err())
                    .cloned()
                    .collect();
                store
                    .submit(Patch::Disclosure {
                        workspace: workspace.clone(),
                        epoch: record.epoch,
                        opened,
                        closed,
                    })
                    .map(|_| ())
                    .map_err(|error| error.to_string())
            }),
        }
    }
}
impl FileBrowser {
    pub fn subscribe(
        scope: FilesScope,
        root: String,
        open: impl Fn() -> Result<Box<dyn DirectoryReplica>, String> + Send + 'static,
        request: Arc<AtomicU64>,
        preferences: FileTreePreferences,
        disclosure: Disclosure,
        published: impl Fn() + Send + 'static,
    ) -> Result<Self, String> {
        let (commands, receiver) = mpsc::sync_channel::<FilesIntent>(16);
        let latest = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let preferences = Arc::new(Mutex::new(preferences));
        let (actor_scope, actor_latest, actor_stop, actor_request, actor_preferences) = (
            scope.clone(),
            latest.clone(),
            stop.clone(),
            request.clone(),
            preferences.clone(),
        );
        let run_step =
            move |model: &mut FilesTreeModel,
                  replica: &mut Option<Box<dyn DirectoryReplica>>,
                  stream_error: &mut Option<String>,
                  interest: &mut Vec<(PathBuf, u64)>,
                  intent_error: &mut Option<String>,
                  ignored_reads: &mut VecDeque<_>,
                  retry_failures: &mut u32,
                  retry_at: &mut Option<Instant>,
                  open: &dyn Fn() -> Result<Box<dyn DirectoryReplica>, String>,
                  make_wake: &dyn Fn() -> Arc<dyn Fn() + Send + Sync>| {
                let current = !actor_stop.load(Ordering::Acquire)
                    && actor_request.load(Ordering::Acquire) == actor_scope.request;
                if !current {
                    return false;
                }
                model.set_preferences(*actor_preferences.lock_or_recover());
                let mut reopen_due = retry_at.is_some_and(|at| Instant::now() >= at);
                while let Ok(intent) = receiver.try_recv() {
                    if intent.scope != actor_scope {
                        continue;
                    }
                    let refresh_root = matches!(intent.action, FilesAction::Refresh)
                        && intent.key == TreeProjectionKey::Node(FilesTreePath::Root);
                    if replica.is_none() && refresh_root {
                        reopen_due = true;
                    }
                    if refresh_root {
                        *intent_error = model.refresh_replica_root().err().map(|e| e.to_string());
                        continue;
                    }
                    let before = model.expanded_paths();
                    *intent_error = apply_intent(model, &actor_scope, intent, ignored_reads);
                    let after = model.expanded_paths();
                    if intent_error.is_none()
                        && !actor_stop.load(Ordering::Acquire)
                        && actor_request.load(Ordering::Acquire) == actor_scope.request
                        && before != after
                    {
                        *intent_error = (disclosure.save)(&before, &after).err();
                    }
                    ignored_reads.clear(); // The pending generations define stream interest.
                }
                if replica.is_none() && reopen_due {
                    match open().map(|mut source| {
                        source.set_wake(make_wake());
                        source
                    }) {
                        Ok(source) => {
                            *replica = Some(source);
                            *stream_error = None;
                            interest.clear();
                            if model.replica_interest().is_empty() {
                                let _ = model.begin_root_load();
                            }
                            *retry_failures = 0;
                            *retry_at = None;
                        }
                        Err(error) => {
                            let delay = Duration::from_millis(
                                (250u64 << (*retry_failures).min(4)).min(4_000),
                            );
                            *retry_failures = retry_failures.saturating_add(1);
                            *retry_at = Some(Instant::now() + delay);
                            if !octarium_ui_surface::plugin::is_link_failure_text(&error)
                                && *retry_failures >= 3
                            {
                                *stream_error = Some(error);
                            }
                        }
                    }
                }
                if let Some(source) = replica.as_mut() {
                    match source.take_updates() {
                        Ok(updates) => {
                            for update in updates {
                                model.adopt_directory(update);
                            }
                            let next = model.replica_interest();
                            if *interest != next {
                                source.set_interest(next.clone());
                                *interest = next;
                            }
                        }
                        Err(error) => {
                            let delay = Duration::from_millis(
                                (250u64 << (*retry_failures).min(4)).min(4_000),
                            );
                            *retry_failures = retry_failures.saturating_add(1);
                            *retry_at = Some(Instant::now() + delay);
                            if !octarium_ui_surface::plugin::is_link_failure_text(&error)
                                && *retry_failures >= 3
                            {
                                *stream_error = Some(error);
                            } else {
                                *stream_error = None;
                            }
                            *replica = None;
                            interest.clear();
                        }
                    }
                }
                if !actor_stop.load(Ordering::Acquire)
                    && actor_request.load(Ordering::Acquire) == actor_scope.request
                {
                    *actor_latest.lock_or_recover() = Some(FilesView {
                        scope: Some(actor_scope.clone()),
                        tree: model.projection(),
                        error: combine_errors(intent_error.clone(), stream_error),
                        loading: replica.as_ref().and_then(|_| model.replica_loading()),
                        preferences: model.preferences(),
                        ..FilesView::default()
                    });
                    published();
                    true
                } else {
                    false
                }
            };

        let init_scope = scope.clone();
        let init_expanded = disclosure.expanded;
        if let Ok(handle) = Handle::try_current() {
            let notify = Arc::new(Notify::new());
            let task_notify = notify.clone();
            handle.spawn(async move {
                let mut model =
                    FilesTreeModel::new(init_scope.workspace.workspace, root, init_expanded);
                let make_wake = {
                    let notify = task_notify.clone();
                    move || -> Arc<dyn Fn() + Send + Sync> {
                        let notify = notify.clone();
                        Arc::new(move || notify.notify_one())
                    }
                };
                let (mut replica, mut stream_error, mut retry_failures, mut retry_at) = match open()
                {
                    Ok(mut replica) => {
                        replica.set_wake(make_wake());
                        (Some(replica), None, 0u32, None)
                    }
                    Err(_error) => (
                        None,
                        None,
                        1u32,
                        Some(Instant::now() + Duration::from_millis(250)),
                    ),
                };
                let mut interest = Vec::new();
                let mut intent_error = None;
                let mut ignored_reads = VecDeque::new();
                let _ = model.begin_root_load();
                while run_step(
                    &mut model,
                    &mut replica,
                    &mut stream_error,
                    &mut interest,
                    &mut intent_error,
                    &mut ignored_reads,
                    &mut retry_failures,
                    &mut retry_at,
                    &open,
                    &make_wake,
                ) {
                    match retry_at {
                        Some(at) if replica.is_none() => {
                            let deadline = tokio::time::Instant::from_std(at);
                            tokio::select! {
                                _ = task_notify.notified() => {}
                                _ = tokio::time::sleep_until(deadline) => {}
                            }
                        }
                        _ => task_notify.notified().await,
                    }
                }
                model.teardown();
            });
            return Ok(Self {
                scope,
                commands,
                latest,
                stop,
                request,
                preferences,
                worker: WakeTarget::Async(notify),
            });
        }

        let worker = thread::Builder::new()
            .name("octarium-files-projection".into())
            .spawn(move || {
                let mut model =
                    FilesTreeModel::new(init_scope.workspace.workspace, root, init_expanded);
                let wake = thread::current();
                let make_wake = move || -> Arc<dyn Fn() + Send + Sync> {
                    let wake = wake.clone();
                    Arc::new(move || wake.unpark())
                };
                let (mut replica, mut stream_error, mut retry_failures, mut retry_at) = match open()
                {
                    Ok(mut replica) => {
                        replica.set_wake(make_wake());
                        (Some(replica), None, 0u32, None)
                    }
                    Err(_error) => (
                        None,
                        None,
                        1u32,
                        Some(Instant::now() + Duration::from_millis(250)),
                    ),
                };
                let mut interest = Vec::new();
                let mut intent_error = None;
                let mut ignored_reads = VecDeque::new();
                let _ = model.begin_root_load();
                while run_step(
                    &mut model,
                    &mut replica,
                    &mut stream_error,
                    &mut interest,
                    &mut intent_error,
                    &mut ignored_reads,
                    &mut retry_failures,
                    &mut retry_at,
                    &open,
                    &make_wake,
                ) {
                    match retry_at {
                        Some(at) if replica.is_none() => {
                            let wait = at.saturating_duration_since(Instant::now());
                            if !wait.is_zero() {
                                thread::park_timeout(wait);
                            }
                        }
                        _ => thread::park(),
                    }
                }
                model.teardown();
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            scope,
            commands,
            latest,
            stop,
            request,
            preferences,
            worker: WakeTarget::Thread(worker.thread().clone()),
        })
    }
}
